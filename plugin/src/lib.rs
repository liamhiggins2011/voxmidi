//! VoxMIDI as a VST3 / CLAP plugin. Put it on a track, feed it your voice (the track's own
//! audio or a sidechain), and it sends MIDI notes, drum hits, pitch bend and CCs out of the
//! plugin, plus its own practice synth as audio. Settings and trained sounds are saved in
//! the DAW project.

use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[path = "../../src/dsp.rs"]
#[allow(dead_code)]
pub mod dsp;
#[path = "../../src/synth.rs"]
#[allow(dead_code)]
pub mod synth;
mod editor;
pub mod quantize;

use dsp::{Analyzer, Out, Settings, Viz, HOP};
use synth::{Syn, Synth};

#[derive(Enum, PartialEq, Eq, Clone, Copy, Debug)]
pub enum Source {
    #[name = "Auto"]
    Auto,
    #[name = "Track input"]
    Main,
    #[name = "Sidechain"]
    Sidechain,
}

#[derive(Enum, PartialEq, Eq, Clone, Copy, Debug)]
pub enum Grid {
    #[name = "Off"]
    Off,
    #[name = "1/8"]
    Eighth,
    #[name = "1/16"]
    Sixteenth,
    #[name = "1/32"]
    ThirtySecond,
}

impl Grid {
    pub fn beats(self) -> Option<f64> {
        match self {
            Grid::Off => None,
            Grid::Eighth => Some(0.5),
            Grid::Sixteenth => Some(0.25),
            Grid::ThirtySecond => Some(0.125),
        }
    }
}

#[derive(Params)]
pub struct VoxParams {
    #[persist = "editor-state"]
    pub editor_state: Arc<EguiState>,
    /// Everything VoxMIDI knows (key, modes, channels, trained sounds), saved in the project.
    #[persist = "voxmidi-settings"]
    pub settings: Arc<Mutex<Settings>>,

    #[id = "source"]
    pub source: EnumParam<Source>,
    #[id = "synth"]
    pub synth: BoolParam,
    #[id = "vol"]
    pub volume: FloatParam,
    #[id = "thru"]
    pub thru: BoolParam,
    #[id = "quant"]
    pub quantize: EnumParam<Grid>,
}

impl Default for VoxParams {
    fn default() -> Self {
        let mut s = Settings::default();
        s.monitor = true;
        VoxParams {
            editor_state: EguiState::from_size(editor::WIDTH, editor::HEIGHT),
            settings: Arc::new(Mutex::new(s)),
            source: EnumParam::new("Listen to", Source::Auto),
            synth: BoolParam::new("Built-in synth", true),
            volume: FloatParam::new("Synth volume", 0.6, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_unit(" ")
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage()),
            thru: BoolParam::new("Pass voice through", false),
            quantize: EnumParam::new("Quantize drums", Grid::Off),
        }
    }
}

/// Things the editor asks the audio thread to do.
pub enum Cmd {
    Train(usize, usize),
    StopTrain,
    Clear(usize),
    ClearAll,
    CaptureVowel(usize),
    ClearVowel(usize),
    Panic,
    Test,
}

/// What the editor shows, written by the audio thread when it can get the lock.
#[derive(Default)]
pub struct Live {
    pub level_db: f32,
    pub note: Option<i32>,
    pub midi_f: f32,
    pub conf: f32,
    pub last_hit: Option<(usize, f64)>,
    pub now: f64,
    pub training: Option<(usize, usize)>,
    pub vowel_capture: Option<usize>,
    pub vowel: [f32; 3],
    pub sent: u64,
    pub sr: f32,
    pub tempo: Option<f64>,
    pub playing: bool,
    pub using_sidechain: bool,
    pub has_sidechain: bool,
    pub cmds: Vec<Cmd>,
}

pub struct VoxMidi {
    params: Arc<VoxParams>,
    live: Arc<Mutex<Live>>,
    /// bumped by the editor whenever it changes the settings
    gen: Arc<AtomicU64>,
    seen_gen: u64,

    rt: Settings,
    an: Analyzer,
    viz: Viz,
    synth: Synth,
    sr: f32,
    hop: Vec<f32>,
    mono: Vec<f32>,
    outs: Vec<Out>,
    events: Vec<NoteEvent<()>>,
    syn_msgs: Vec<(usize, Syn)>,
    training: Option<(usize, usize)>,
    examples_dirty: bool,
    sent: u64,
    /// running sample counter, for scheduled events
    pos: u64,
    pending: Vec<(u64, NoteEvent<()>)>,
    quant: quantize::Quantizer,
}

impl Default for VoxMidi {
    fn default() -> Self {
        VoxMidi {
            params: Arc::new(VoxParams::default()),
            live: Arc::new(Mutex::new(Live::default())),
            gen: Arc::new(AtomicU64::new(1)),
            seen_gen: 0,
            rt: Settings::default(),
            an: Analyzer::new(48000.0),
            viz: Viz::default(),
            synth: Synth::new(48000.0),
            sr: 48000.0,
            hop: Vec::with_capacity(HOP * 2),
            mono: vec![],
            outs: vec![],
            events: Vec::with_capacity(256),
            syn_msgs: Vec::with_capacity(64),
            training: None,
            examples_dirty: false,
            sent: 0,
            pos: 0,
            pending: Vec::with_capacity(64),
            quant: quantize::Quantizer::default(),
        }
    }
}

/// Raw MIDI bytes from the analyzer to a host event.
pub fn to_event(m: &[u8], timing: u32) -> Option<NoteEvent<()>> {
    if m.len() < 3 {
        return None;
    }
    let (st, channel) = (m[0] & 0xF0, m[0] & 0x0F);
    Some(match st {
        0x90 if m[2] > 0 => NoteEvent::NoteOn { timing, voice_id: None, channel, note: m[1], velocity: m[2] as f32 / 127.0 },
        0x90 | 0x80 => NoteEvent::NoteOff { timing, voice_id: None, channel, note: m[1], velocity: 0.0 },
        0xB0 => NoteEvent::MidiCC { timing, channel, cc: m[1], value: m[2] as f32 / 127.0 },
        0xE0 => NoteEvent::MidiPitchBend { timing, channel, value: (((m[2] as u16) << 7) | m[1] as u16) as f32 / 16383.0 },
        _ => return None,
    })
}

fn retime(e: &mut NoteEvent<()>, t: u32) {
    match e {
        NoteEvent::NoteOn { timing, .. } | NoteEvent::NoteOff { timing, .. } | NoteEvent::MidiCC { timing, .. } | NoteEvent::MidiPitchBend { timing, .. } => *timing = t,
        _ => {}
    }
}

fn fix(s: &mut Settings) {
    if s.slots.len() != 8 {
        s.slots = Settings::default().slots;
    }
    if s.vowels.len() != 3 {
        s.vowels = dsp::default_vowels();
    }
    dsp::migrate(s);
}

impl VoxMidi {
    fn sync_settings(&mut self) {
        // audio-owned training data goes to the editor/project copy first
        if self.examples_dirty {
            if let Ok(mut s) = self.params.settings.try_lock() {
                for (dst, src) in s.slots.iter_mut().zip(&self.rt.slots) {
                    dst.examples = src.examples.clone();
                }
                for (dst, src) in s.vowels.iter_mut().zip(&self.rt.vowels) {
                    dst.template = src.template.clone();
                }
                self.examples_dirty = false;
            }
        }
        let g = self.gen.load(Ordering::Acquire);
        if g != self.seen_gen && !self.examples_dirty {
            if let Ok(s) = self.params.settings.try_lock() {
                self.rt = s.clone();
                fix(&mut self.rt);
                self.seen_gen = g;
            }
        }
    }

    fn panic(&mut self) {
        self.outs.clear();
        self.an.all_off(&self.rt, &mut self.outs);
        self.an.flush_drums(&mut self.outs);
        for ch in [self.rt.pitch_ch, self.rt.trig_ch] {
            self.outs.push(Out::Midi(vec![0xB0 | (ch & 15), 123, 0]));
        }
        self.pending.clear();
        self.syn_msgs.push((0, Syn::AllOff));
    }

    fn schedule_test(&mut self) {
        let (pc, tc) = (self.rt.pitch_ch & 15, self.rt.trig_ch & 15);
        let ms = |x: f32| self.pos + (x / 1000.0 * self.sr) as u64;
        let mut t = 0.0;
        for n in [60u8, 64, 67] {
            self.pending.push((ms(t), NoteEvent::NoteOn { timing: 0, voice_id: None, channel: pc, note: n, velocity: 0.8 }));
            self.pending.push((ms(t + 280.0), NoteEvent::NoteOff { timing: 0, voice_id: None, channel: pc, note: n, velocity: 0.0 }));
            t += 320.0;
        }
        for n in [36u8, 38, 42] {
            self.pending.push((ms(t), NoteEvent::NoteOn { timing: 0, voice_id: None, channel: tc, note: n, velocity: 0.85 }));
            self.pending.push((ms(t + 60.0), NoteEvent::NoteOff { timing: 0, voice_id: None, channel: tc, note: n, velocity: 0.0 }));
            t += 260.0;
        }
    }

    fn run_commands(&mut self) {
        let cmds: Vec<Cmd> = match self.live.try_lock() {
            Ok(mut l) => std::mem::take(&mut l.cmds),
            Err(_) => return,
        };
        for c in cmds {
            match c {
                Cmd::Train(i, n) => self.training = Some((i.min(7), n.max(1))),
                Cmd::StopTrain => self.training = None,
                Cmd::Clear(i) => {
                    self.rt.slots[i.min(7)].examples.clear();
                    self.examples_dirty = true;
                }
                Cmd::ClearAll => {
                    self.rt.slots.iter_mut().for_each(|s| s.examples.clear());
                    self.examples_dirty = true;
                }
                Cmd::CaptureVowel(l) => self.an.vowel_capture = Some(l.min(2)),
                Cmd::ClearVowel(l) => {
                    self.rt.vowels[l.min(2)].template.clear();
                    self.examples_dirty = true;
                }
                Cmd::Panic => self.panic(),
                Cmd::Test => self.schedule_test(),
            }
        }
    }
}

impl Plugin for VoxMidi {
    const NAME: &'static str = "VoxMIDI";
    const VENDOR: &'static str = "VoxMIDI";
    const URL: &'static str = "https://github.com/liamhiggins2011/voxmidi";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[new_nonzero_u32(2)],
            names: PortNames { layout: Some("Stereo + sidechain"), main_input: Some("Voice"), main_output: Some("Output"), aux_inputs: &["Voice (sidechain)"], aux_outputs: &[] },
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[new_nonzero_u32(1)],
            names: PortNames { layout: Some("Mono in + sidechain"), main_input: Some("Voice"), main_output: Some("Output"), aux_inputs: &["Voice (sidechain)"], aux_outputs: &[] },
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout { main_input_channels: NonZeroU32::new(2), main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() },
        AudioIOLayout { main_input_channels: NonZeroU32::new(1), main_output_channels: NonZeroU32::new(2), ..AudioIOLayout::const_default() },
        AudioIOLayout { main_input_channels: None, main_output_channels: NonZeroU32::new(2), aux_input_ports: &[new_nonzero_u32(2)], ..AudioIOLayout::const_default() },
    ];

    const MIDI_INPUT: MidiConfig = MidiConfig::None;
    const MIDI_OUTPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        editor::create(self.params.clone(), self.live.clone(), self.gen.clone())
    }

    fn initialize(&mut self, _layout: &AudioIOLayout, config: &BufferConfig, _ctx: &mut impl InitContext<Self>) -> bool {
        self.sr = config.sample_rate;
        self.an = Analyzer::new(self.sr);
        self.synth = Synth::new(self.sr);
        self.mono = vec![0.0; config.max_buffer_size as usize];
        if let Ok(mut s) = self.params.settings.lock() {
            fix(&mut s);
            self.rt = s.clone();
        }
        self.seen_gen = self.gen.load(Ordering::Acquire);
        true
    }

    fn reset(&mut self) {
        self.hop.clear();
        self.pending.clear();
        self.quant = quantize::Quantizer::default();
        self.synth.msg(Syn::AllOff);
    }

    fn process(&mut self, buffer: &mut Buffer, aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        self.sync_settings();
        self.run_commands();
        let n = buffer.samples();
        if self.mono.len() < n {
            self.mono.resize(n, 0.0);
        }

        // ---- pick the voice: sidechain or the track's own audio
        let side = aux.inputs.first_mut();
        let side_loud = side.as_ref().map(|b| b.as_slice_immutable().iter().any(|c| c.iter().any(|x| x.abs() > 1e-5))).unwrap_or(false);
        let has_side = side.is_some();
        let use_side = match self.params.source.value() {
            Source::Sidechain => has_side,
            Source::Main => false,
            Source::Auto => side_loud,
        };
        {
            let src: &[&mut [f32]] = if use_side { side.map(|b| &*b.as_slice()).unwrap_or(&[]) } else { buffer.as_slice() };
            let k = src.len().max(1) as f32;
            for i in 0..n {
                self.mono[i] = src.iter().map(|c| c[i]).sum::<f32>() / k;
            }
        }

        // ---- transport, for drum quantize
        let tr = ctx.transport();
        let tempo = tr.tempo;
        let playing = tr.playing;
        let beat0 = tr.pos_beats();
        let grid = self.params.quantize.value().beats();

        // ---- analysis, one hop at a time
        for i in 0..n {
            self.hop.push(self.mono[i]);
            if self.hop.len() < HOP {
                continue;
            }
            self.an.training = self.training.map(|t| t.0);
            self.an.detail = false;
            let before = self.training.map(|(s, _)| self.rt.slots[s].examples.len());
            let vow_before = self.an.vowel_capture;
            self.an.process(&self.hop, &mut self.rt, &mut self.viz, &mut self.outs);
            self.hop.clear();
            if let (Some((slot, left)), Some(b)) = (self.training, before) {
                if self.rt.slots[slot].examples.len() != b || self.viz.trained.map(|t| t.1 == self.an.clock).unwrap_or(false) {
                    self.training = if left <= 1 { None } else { Some((slot, left - 1)) };
                    self.examples_dirty = true;
                }
            }
            if vow_before.is_some() && self.an.vowel_capture.is_none() {
                self.examples_dirty = true;
            }
            let at = i as u32;
            for o in self.outs.drain(..) {
                match o {
                    Out::Midi(m) => {
                        if let Some(e) = to_event(&m, at) {
                            self.sent += 1;
                            let beat = match (beat0, tempo) {
                                (Some(b), Some(t)) => Some(b + i as f64 / self.sr as f64 * t / 60.0),
                                _ => None,
                            };
                            let delay = self.quant.delay(&e, self.rt.trig_ch & 15, grid, playing, beat, tempo, self.sr);
                            if delay == 0 {
                                self.events.push(e);
                            } else {
                                self.pending.push((self.pos + i as u64 + delay, e));
                            }
                        }
                    }
                    Out::SynthOn(n, v) => self.syn_msgs.push((i, Syn::On(n, v))),
                    Out::SynthOff(n) => self.syn_msgs.push((i, Syn::Off(n))),
                    Out::SynthBend(b) => self.syn_msgs.push((i, Syn::Bend(b))),
                    Out::Drum(k, v) => self.syn_msgs.push((i, Syn::Drum(k, v))),
                }
            }
        }

        // ---- scheduled events (quantized drums, test phrase) that land in this block
        let end = self.pos + n as u64;
        let mut k = 0;
        while k < self.pending.len() {
            if self.pending[k].0 < end {
                let (t, mut e) = self.pending.swap_remove(k);
                retime(&mut e, t.saturating_sub(self.pos) as u32);
                self.sent += 1;
                self.events.push(e);
            } else {
                k += 1;
            }
        }
        self.events.sort_by_key(|e| e.timing());
        for e in self.events.drain(..) {
            ctx.send_event(e);
        }

        // ---- audio out: practice synth (+ the voice if asked)
        let synth_on = self.params.synth.value();
        let vol = self.params.volume.value();
        let thru = self.params.thru.value();
        self.synth.msg(Syn::Vol(if synth_on { vol } else { 0.0 }));
        let mut m = 0;
        for (i, mut frame) in buffer.iter_samples().enumerate() {
            while m < self.syn_msgs.len() && self.syn_msgs[m].0 <= i {
                let msg = std::mem::replace(&mut self.syn_msgs[m].1, Syn::Vol(if synth_on { vol } else { 0.0 }));
                if synth_on || !matches!(msg, Syn::On(..) | Syn::Drum(..)) {
                    self.synth.msg(msg);
                }
                m += 1;
            }
            let y = self.synth.sample();
            let v = if thru { self.mono[i] } else { 0.0 };
            for s in frame.iter_mut() {
                *s = y + v;
            }
        }
        self.syn_msgs.clear();
        self.pos = end;

        // ---- let the editor see what's happening
        if let Ok(mut l) = self.live.try_lock() {
            l.level_db = self.viz.level_db;
            l.note = self.viz.note;
            l.midi_f = self.viz.midi_f;
            l.conf = self.viz.conf;
            l.last_hit = self.viz.last_hit;
            l.now = self.viz.now;
            l.training = self.training;
            l.vowel_capture = self.an.vowel_capture;
            l.vowel = self.viz.vowel;
            l.sent = self.sent;
            l.sr = self.sr;
            l.tempo = tempo;
            l.playing = playing;
            l.using_sidechain = use_side;
            l.has_sidechain = has_side;
        }
        ProcessStatus::KeepAlive
    }
}

impl ClapPlugin for VoxMidi {
    const CLAP_ID: &'static str = "io.github.liamhiggins2011.voxmidi";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Sing or beatbox and get MIDI notes, drum hits and CCs");
    const CLAP_MANUAL_URL: Option<&'static str> = Some("https://github.com/liamhiggins2011/voxmidi#plugin");
    const CLAP_SUPPORT_URL: Option<&'static str> = Some("https://github.com/liamhiggins2011/voxmidi/issues");
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::Instrument, ClapFeature::Synthesizer, ClapFeature::NoteEffect, ClapFeature::Stereo, ClapFeature::Mono];
}

impl Vst3Plugin for VoxMidi {
    const VST3_CLASS_ID: [u8; 16] = *b"VoxMIDIVoice2Mid";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Instrument, Vst3SubCategory::Synth, Vst3SubCategory::Tools];
}

nih_export_clap!(VoxMidi);
nih_export_vst3!(VoxMidi);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_analyzer_midi_to_host_events() {
        match to_event(&[0x90, 60, 127], 5) {
            Some(NoteEvent::NoteOn { timing: 5, channel: 0, note: 60, velocity, .. }) => assert!((velocity - 1.0).abs() < 1e-6),
            _ => panic!("note on"),
        }
        assert!(matches!(to_event(&[0x99, 36, 0], 0), Some(NoteEvent::NoteOff { channel: 9, note: 36, .. })));
        assert!(matches!(to_event(&[0x89, 36, 0], 0), Some(NoteEvent::NoteOff { channel: 9, note: 36, .. })));
        match to_event(&[0xB0, 74, 127], 0) {
            Some(NoteEvent::MidiCC { cc: 74, value, .. }) => assert!((value - 1.0).abs() < 1e-6),
            _ => panic!("cc"),
        }
        match to_event(&[0xE0, 0x00, 0x40], 0) {
            Some(NoteEvent::MidiPitchBend { value, .. }) => assert!((value - 0.5).abs() < 0.001),
            _ => panic!("bend"),
        }
        assert!(to_event(&[0xF8], 0).is_none());
    }
}
