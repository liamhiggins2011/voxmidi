//! Audio in, the analysis thread, the practice synth and MIDI out.

use crate::dsp::{Analyzer, Out, Settings, Viz, HOP};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crate::recorder::{Hear, RecState, Take, MAX_SECONDS};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq)]
pub enum PortChoice {
    Off,
    Virtual,
    Port(String),
}

pub struct Shared {
    pub settings: Settings,
    pub viz: Viz,
    pub training: Option<(usize, usize)>,
    pub vowel_capture: Option<usize>,
    pub port: PortChoice,
    pub midi_status: String,
    pub input_name: String,
    pub input_channels: usize,
    pub output_ok: bool,
    pub midi_sent: u64,
    pub panic: bool,
    pub lab_open: bool,
    pub rec: RecState,
    pub take: Take,
    pub play_pos: f64,
    pub hear: Hear,
    pub stop_play: bool,
}

pub struct Engine {
    pub shared: Arc<Mutex<Shared>>,
    _streams: Vec<cpal::Stream>,
    _capture: Option<InputHandle>,
    syn_tx: Sender<Syn>,
    midi_tx: Sender<Vec<u8>>,
    pass_tx: SyncSender<Vec<f32>>,
    out_sr: f32,
}

enum Syn {
    On(i32, f32),
    Off(i32),
    Bend(f32),
    Drum(usize, f32),
    Vol(f32),
    AllOff,
}

impl Engine {
    pub fn new(settings: Settings, audio: bool) -> Engine {
        let (dev, chsel) = (settings.input_device.clone(), settings.input_channel);
        let shared = Arc::new(Mutex::new(Shared {
            settings,
            viz: Viz::default(),
            training: None,
            vowel_capture: None,
            port: default_port(),
            midi_status: "starting".into(),
            input_name: "no microphone".into(),
            input_channels: 0,
            output_ok: false,
            midi_sent: 0,
            panic: false,
            lab_open: false,
            rec: RecState::Idle,
            take: Take::default(),
            play_pos: 0.0,
            hear: Hear::Both,
            stop_play: false,
        }));
        let mut streams = vec![];
        let mut capture = None;
        let (mic_tx, mic_rx) = channel::<Vec<f32>>();
        let (syn_tx, syn_rx) = channel::<Syn>();
        let (midi_tx, midi_rx) = channel::<Vec<u8>>();
        let (pass_tx, pass_rx) = sync_channel::<Vec<f32>>(64);
        let mut in_sr = 48000.0;
        let mut out_sr = 48000.0;
        if audio {
            if let Some((h, sr, name, chans)) = start_input(mic_tx, dev.as_deref(), chsel) {
                in_sr = sr;
                let mut g = shared.lock().unwrap();
                g.input_name = name;
                g.input_channels = chans;
                drop(g);
                capture = Some(h);
            }
            if let Some((st, sr)) = start_output(syn_rx, pass_rx) {
                out_sr = sr;

                shared.lock().unwrap().output_ok = true;
                streams.push(st);
            }
            let sh = shared.clone();
            std::thread::spawn(move || midi_thread(midi_rx, sh));
            crate::autolink::spawn(shared.clone());
        }
        let sh = shared.clone();
        let (syn2, midi2) = (syn_tx.clone(), midi_tx.clone());
        std::thread::spawn(move || dsp_thread(sh, in_sr, mic_rx, syn_tx, midi_tx));
        Engine { shared, _streams: streams, _capture: capture, syn_tx: syn2, midi_tx: midi2, pass_tx, out_sr }
    }

    /// Send a short phrase (C-E-G, then kick, snare, hat) so you can check the DAW receives MIDI.
    pub fn test_midi(&self) {
        let (pc, tc) = {
            let g = self.shared.lock().unwrap();
            (g.settings.pitch_ch & 15, g.settings.trig_ch & 15)
        };
        let (midi, sh) = (self.midi_tx.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let send = |m: Vec<u8>| {
                sh.lock().unwrap().midi_sent += 1;
                let _ = midi.send(m);
            };
            for n in [60u8, 64, 67] {
                send(vec![0x90 | pc, n, 100]);
                std::thread::sleep(Duration::from_millis(280));
                send(vec![0x80 | pc, n, 0]);
                std::thread::sleep(Duration::from_millis(40));
            }
            for n in [36u8, 38, 42] {
                send(vec![0x90 | tc, n, 110]);
                std::thread::sleep(Duration::from_millis(60));
                send(vec![0x80 | tc, n, 0]);
                std::thread::sleep(Duration::from_millis(200));
            }
            sh.lock().unwrap().midi_status = "test sent: 3 notes on your melody channel, then kick, snare, hat".into();
        });
    }

    pub fn start_recording(&self) {
        let mut g = self.shared.lock().unwrap();
        if g.rec == RecState::Playing {
            return;
        }
        g.take = Take::default();
        g.take.sr = if g.viz.sr > 0.0 { g.viz.sr } else { 48000.0 };
        g.play_pos = 0.0;
        g.rec = RecState::Recording;
    }

    pub fn stop(&self) {
        let mut g = self.shared.lock().unwrap();
        match g.rec {
            RecState::Recording => g.rec = RecState::Idle,
            RecState::Playing => g.stop_play = true,
            RecState::Idle => {}
        }
    }

    /// Play the captured take: the voice through the speakers and/or its notes and drums
    /// through the practice synth and MIDI out.
    pub fn play(&self) {
        let (voice, events, sr, hear, chans) = {
            let mut g = self.shared.lock().unwrap();
            if g.rec != RecState::Idle || g.take.voice.is_empty() {
                return;
            }
            g.rec = RecState::Playing;
            g.stop_play = false;
            g.play_pos = 0.0;
            (g.take.voice.clone(), g.take.events.clone(), g.take.sr, g.hear, [g.settings.pitch_ch, g.settings.trig_ch])
        };
        let (sh, syn, midi, pass, out_sr) = (self.shared.clone(), self.syn_tx.clone(), self.midi_tx.clone(), self.pass_tx.clone(), self.out_sr);
        std::thread::spawn(move || {
            let total = voice.len() as f64 / sr as f64;
            let start = Instant::now();
            let mut ei = 0;
            let mut written = 0usize;
            let step = sr as f64 / out_sr as f64;
            let notes = hear != Hear::Voice;
            let voice_on = hear != Hear::Notes;
            loop {
                let t = start.elapsed().as_secs_f64();
                {
                    let mut g = sh.lock().unwrap();
                    g.play_pos = t.min(total);
                    if g.stop_play || t > total + 0.3 {
                        break;
                    }
                    let monitor = g.settings.monitor;
                    while ei < events.len() && events[ei].0 <= t {
                        if notes {
                            match &events[ei].1 {
                                Out::Midi(m) => {
                                    g.midi_sent += 1;
                                    let _ = midi.send(m.clone());
                                }
                                Out::SynthOn(n, v) if monitor => {
                                    let _ = syn.send(Syn::On(*n, *v));
                                }
                                Out::SynthOff(n) => {
                                    let _ = syn.send(Syn::Off(*n));
                                }
                                Out::SynthBend(b) => {
                                    let _ = syn.send(Syn::Bend(*b));
                                }
                                Out::Drum(k, v) if monitor => {
                                    let _ = syn.send(Syn::Drum(*k, *v));
                                }
                                _ => {}
                            }
                        }
                        ei += 1;
                    }
                }
                if voice_on {
                    let target = ((t + 0.08) * out_sr as f64) as usize;
                    while written < target {
                        let n = (target - written).min(512);
                        let chunk: Vec<f32> = (0..n)
                            .map(|i| {
                                let p = (written + i) as f64 * step;
                                let k = p as usize;
                                let f = (p - k as f64) as f32;
                                let a = voice.get(k).copied().unwrap_or(0.0);
                                let b = voice.get(k + 1).copied().unwrap_or(0.0);
                                a + (b - a) * f
                            })
                            .collect();
                        if pass.try_send(chunk).is_err() {
                            break;
                        }
                        written += n;
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = syn.send(Syn::AllOff);
            for ch in chans {
                let _ = midi.send(vec![0xB0 | ch, 123, 0]);
                let _ = midi.send(vec![0xE0 | ch, 0, 64]);
            }
            let mut g = sh.lock().unwrap();
            g.rec = RecState::Idle;
            g.stop_play = false;
        });
    }
}

fn dsp_thread(sh: Arc<Mutex<Shared>>, sr: f32, mic: Receiver<Vec<f32>>, syn: Sender<Syn>, midi: Sender<Vec<u8>>) {
    let mut an = Analyzer::new(sr);
    let mut hop: Vec<f32> = Vec::with_capacity(HOP * 4);
    let mut outs = vec![];
    let mut monitor;
    loop {
        match mic.recv_timeout(Duration::from_millis(50)) {
            Ok(c) => hop.extend(c),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return,
        }
        while let Ok(c) = mic.try_recv() {
            hop.extend(c);
        }
        // if the computer stalled, skip ahead instead of running late forever
        if hop.len() > HOP * 24 {
            let drop = hop.len() - HOP * 4;
            hop.drain(..drop);
        }
        while hop.len() >= HOP {
            let block: Vec<f32> = hop.drain(..HOP).collect();
            let mut g = sh.lock().unwrap();
            let g = &mut *g;
            if g.rec == RecState::Playing {
                // don't listen to the speakers while a take plays back
                continue;
            }
            if g.panic {
                g.panic = false;
                an.all_off(&g.settings, &mut outs);
                an.flush_drums(&mut outs);
                for ch in [g.settings.pitch_ch, g.settings.trig_ch] {
                    outs.push(Out::Midi(vec![0xB0 | ch, 123, 0]));
                }
            }
            an.training = g.training.map(|t| t.0);
            an.detail = g.lab_open;
            an.vowel_capture = g.vowel_capture;
            let before = g.training.map(|(s, _)| g.settings.slots[s].examples.len());
            an.process(&block, &mut g.settings, &mut g.viz, &mut outs);
            if let (Some((slot, left)), Some(b)) = (g.training, before) {
                if g.settings.slots[slot].examples.len() != b || g.viz.trained.map(|t| t.1 == an.clock).unwrap_or(false) {
                    g.training = if left <= 1 { None } else { Some((slot, left - 1)) };
                }
            }
            g.vowel_capture = an.vowel_capture;
            if g.rec == RecState::Recording {
                let t = g.take.seconds();
                let gain = 10f32.powf(g.settings.gain_db / 20.0);
                let scaled: Vec<f32> = block.iter().map(|x| x * gain).collect();
                g.take.push_audio(&scaled);
                for o in &outs {
                    g.take.events.push((t, o.clone()));
                }
                if g.take.seconds() as f32 >= MAX_SECONDS {
                    g.rec = RecState::Idle;
                }
            }
            monitor = g.settings.monitor;
            let vol = g.settings.monitor_vol;
            for o in outs.drain(..) {
                match o {
                    Out::Midi(m) => {
                        g.midi_sent += 1;
                        let _ = midi.send(m);
                    }
                    Out::SynthOn(n, v) => {
                        if monitor {
                            let _ = syn.send(Syn::On(n, v));
                        }
                    }
                    Out::SynthOff(n) => {
                        let _ = syn.send(Syn::Off(n));
                    }
                    Out::SynthBend(b) => {
                        let _ = syn.send(Syn::Bend(b));
                    }
                    Out::Drum(k, v) => {
                        if monitor {
                            let _ = syn.send(Syn::Drum(k, v));
                        }
                    }
                }
            }
            let _ = syn.send(Syn::Vol(if monitor { vol } else { 0.0 }));
        }
    }
}

/// Input choices as (key stored in settings, label shown). On Linux with PipeWire these are
/// the real sources ("pw:<node>"), each with all its channels; elsewhere, cpal devices.
pub fn list_inputs() -> Vec<(String, String)> {
    let pw = pw_sources();
    if !pw.is_empty() {
        return pw.into_iter().map(|(n, d, _)| (format!("pw:{n}"), d)).collect();
    }
    let host = cpal::default_host();
    let mut v: Vec<(String, String)> = match host.input_devices() {
        Ok(it) => it.filter_map(|d| d.description().ok().map(|x| (x.name().to_string(), x.name().to_string()))).collect(),
        Err(_) => vec![],
    };
    v.dedup();
    v
}

/// PipeWire capture sources (node name, description, channels), monitors left out.
pub fn pw_sources() -> Vec<(String, String, usize)> {
    if !cfg!(target_os = "linux") {
        return vec![];
    }
    let Ok(o) = std::process::Command::new("pactl").args(["--format=json", "list", "sources"]).output() else { return vec![] };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&o.stdout) else { return vec![] };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let name = s.get("name")?.as_str()?.to_string();
                    if name.ends_with(".monitor") {
                        return None;
                    }
                    let desc = s.get("description").and_then(|d| d.as_str()).unwrap_or(&name).to_string();
                    let ch = s.get("channel_map").and_then(|c| c.as_str()).map(|c| c.split(',').count()).unwrap_or(2);
                    Some((name, desc, ch))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub enum InputHandle {
    Cpal(cpal::Stream),
    Pw(PwCapture),
}

const PW_RATE: f32 = 48000.0;

/// A `pw-record` child streaming raw float frames of one PipeWire source.
pub struct PwCapture(std::process::Child);

impl Drop for PwCapture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// (node, description, channels) when `want` names a PipeWire source and pw-record exists.
fn pw_target(want: Option<&str>) -> Option<(String, String, usize)> {
    let node = want?.strip_prefix("pw:")?;
    std::process::Command::new("pw-record").arg("--version").output().ok()?;
    pw_sources().into_iter().find(|(n, _, _)| n == node)
}

fn pw_capture(node: &str, ch: usize, mut on: impl FnMut(&[f32]) + Send + 'static) -> Option<PwCapture> {
    use std::io::Read;
    let mut child = std::process::Command::new("pw-record")
        .args(["--target", node, "--channels", &ch.to_string(), "--format", "f32", "--rate", "48000", "--latency", "256", "--raw", "-"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    std::thread::spawn(move || {
        let frame = 4 * ch;
        let mut buf = vec![0u8; 256 * frame];
        let mut carry: Vec<u8> = vec![];
        loop {
            let n = match out.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            carry.extend_from_slice(&buf[..n]);
            let whole = carry.len() / frame * frame;
            if whole == 0 {
                continue;
            }
            let x: Vec<f32> = carry[..whole].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            carry.drain(..whole);
            on(&x);
        }
    });
    Some(PwCapture(child))
}

/// Open an input: "pw:<node>" targets one PipeWire source with all its channels;
/// anything else is a cpal device name; None is the system default.
fn open_input(want: Option<&str>) -> Option<(cpal::Device, cpal::StreamConfig, cpal::SampleFormat, String)> {
    let host = cpal::default_host();
    if want.map(|w| w.starts_with("pw:")).unwrap_or(false) {
        // pw-record isn't available: fall back to the system default input
        return open_input(None);
    }
    let device = want
        .and_then(|w| host.input_devices().ok()?.find(|d| d.description().map(|x| x.name() == w).unwrap_or(false)))
        .or_else(|| host.default_input_device())?;
    let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "microphone".into());
    let def = device.default_input_config().ok()?;
    let fmt = def.sample_format();
    Some((device, def.into(), fmt, name))
}

/// Pick one channel (1-based) of a frame, or average all of them when `sel` is 0.
fn pick(f: &[f32], sel: usize) -> f32 {
    if sel >= 1 && sel <= f.len() {
        f[sel - 1]
    } else {
        f.iter().sum::<f32>() / f.len().max(1) as f32
    }
}

fn start_input(tx: Sender<Vec<f32>>, want: Option<&str>, sel: usize) -> Option<(InputHandle, f32, String, usize)> {
    if let Some((node, desc, ch)) = pw_target(want) {
        let cap = pw_capture(&node, ch, move |x| {
            let _ = tx.send(x.chunks(ch).map(|f| pick(f, sel)).collect());
        })?;
        return Some((InputHandle::Pw(cap), PW_RATE, desc, ch));
    }
    let (device, config, fmt, name) = open_input(want)?;
    let sr = config.sample_rate as f32;
    let ch = config.channels as usize;
    let err = |e| eprintln!("input: {e}");
    let stream = match fmt {
        cpal::SampleFormat::I16 => device.build_input_stream(
            config,
            move |d: &[i16], _: &cpal::InputCallbackInfo| {
                let _ = tx.send(d.chunks(ch).map(|f| { let v: Vec<f32> = f.iter().map(|&s| s as f32 / 32768.0).collect(); pick(&v, sel) }).collect());
            },
            err,
            None,
        ),
        _ => device.build_input_stream(
            config,
            move |d: &[f32], _: &cpal::InputCallbackInfo| {
                let _ = tx.send(d.chunks(ch).map(|f| pick(f, sel)).collect());
            },
            err,
            None,
        ),
    }
    .ok()?;
    stream.play().ok()?;
    Some((InputHandle::Cpal(stream), sr, name, ch))
}

struct Voice {
    note: i32,
    phase: f32,
    amp: f32,
    target: f32,
    lp: f32,
}

struct Drum {
    kind: usize,
    t: f32,
    vel: f32,
    phase: f32,
    lp: f32,
    rng: u32,
}

struct Synth {
    sr: f32,
    voices: Vec<Voice>,
    drums: Vec<Drum>,
    bend: f32,
    vol: f32,
}

impl Synth {
    fn msg(&mut self, m: Syn) {
        match m {
            Syn::On(n, v) => {
                self.voices.retain(|x| x.note != n || x.target > 0.0);
                if self.voices.len() > 12 {
                    self.voices.remove(0);
                }
                self.voices.push(Voice { note: n, phase: 0.0, amp: 0.0, target: 0.25 + 0.5 * v, lp: 0.0 });
            }
            Syn::Off(n) => {
                for v in self.voices.iter_mut().filter(|v| v.note == n) {
                    v.target = 0.0;
                }
            }
            Syn::Bend(b) => self.bend = b,
            Syn::Drum(k, v) => {
                if self.drums.len() < 16 {
                    self.drums.push(Drum { kind: k, t: 0.0, vel: v.max(0.3), phase: 0.0, lp: 0.0, rng: 0x9e3779b9 ^ (k as u32 * 7919) });
                }
            }
            Syn::Vol(v) => self.vol = v,
            Syn::AllOff => {
                for v in self.voices.iter_mut() {
                    v.target = 0.0;
                }
                self.bend = 0.0;
            }
        }
    }

    fn sample(&mut self) -> f32 {
        let dt = 1.0 / self.sr;
        let mut y = 0.0;
        for v in self.voices.iter_mut() {
            let hz = 440.0 * 2f32.powf((v.note as f32 + self.bend - 69.0) / 12.0);
            v.phase = (v.phase + hz * dt).fract();
            let saw = v.phase * 2.0 - 1.0;
            let sq = if v.phase < 0.5 { 0.6 } else { -0.6 };
            v.lp += (0.6 * saw + 0.4 * sq - v.lp) * 0.18;
            let rate = if v.target > v.amp { 0.004 } else { 0.0015 };
            v.amp += (v.target - v.amp) * rate;
            y += v.lp * v.amp * 0.35;
        }
        self.voices.retain(|v| v.target > 0.0 || v.amp > 0.001);
        for d in self.drums.iter_mut() {
            d.rng ^= d.rng << 13;
            d.rng ^= d.rng >> 17;
            d.rng ^= d.rng << 5;
            let n = d.rng as f32 / u32::MAX as f32 * 2.0 - 1.0;
            let t = d.t;
            let s = match d.kind {
                0 => {
                    let f = 45.0 + 110.0 * (-t * 30.0).exp();
                    d.phase += f * dt;
                    (std::f32::consts::TAU * d.phase).sin() * (-t * 9.0).exp()
                }
                1 => {
                    d.phase += 185.0 * dt;
                    (std::f32::consts::TAU * d.phase).sin() * (-t * 25.0).exp() * 0.5 + n * (-t * 16.0).exp() * 0.5
                }
                2 | 3 | 7 => {
                    d.lp += (n - d.lp) * 0.6;
                    let dec = [0.0, 0.0, 45.0, 7.0, 0.0, 0.0, 0.0, 2.2][d.kind];
                    (n - d.lp) * (-t * dec).exp() * 0.6
                }
                4 => {
                    let burst = (t % 0.011) < 0.004 && t < 0.035;
                    d.lp += (n - d.lp) * 0.4;
                    (n - d.lp * 0.5) * if burst { 0.7 } else { (-t * 18.0).exp() * 0.5 }
                }
                5 => {
                    let f = 95.0 + 60.0 * (-t * 20.0).exp();
                    d.phase += f * dt;
                    (std::f32::consts::TAU * d.phase).sin() * (-t * 8.0).exp() * 0.8
                }
                _ => {
                    d.phase += 820.0 * dt;
                    (std::f32::consts::TAU * d.phase).sin() * (-t * 90.0).exp() + n * (-t * 160.0).exp() * 0.3
                }
            };
            y += s * d.vel * 0.7;
            d.t += dt;
        }
        self.drums.retain(|d| d.t < 2.5);
        (y * self.vol).tanh()
    }
}

fn start_output(rx: Receiver<Syn>, pass: Receiver<Vec<f32>>) -> Option<(cpal::Stream, f32)> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let def = device.default_output_config().ok()?;
    let config: cpal::StreamConfig = def.into();
    let sr = config.sample_rate as f32;
    let ch = config.channels as usize;
    let mut synth = Synth { sr, voices: vec![], drums: vec![], bend: 0.0, vol: 0.6 };
    let mut playback: VecDeque<f32> = VecDeque::new();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                while let Ok(m) = rx.try_recv() {
                    synth.msg(m);
                }
                while let Ok(c) = pass.try_recv() {
                    playback.extend(c);
                }
                for frame in data.chunks_mut(ch) {
                    let s = synth.sample() + playback.pop_front().unwrap_or(0.0);
                    for x in frame {
                        *x = s;
                    }
                }
            },
            |e| eprintln!("output: {e}"),
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some((stream, sr))
}

/// Linux and macOS can create their own "VoxMIDI Out" port that every DAW sees.
/// Windows can't, so pick a loopback cable (loopMIDI, Windows MIDI Services) if one exists.
fn default_port() -> PortChoice {
    if cfg!(unix) {
        return PortChoice::Virtual;
    }
    match find_loopback(&list_ports()) {
        Some(n) => PortChoice::Port(n),
        None => PortChoice::Off,
    }
}

pub fn find_loopback(ports: &[String]) -> Option<String> {
    let looks_loop = |n: &String| {
        let l = n.to_lowercase();
        l.contains("loopmidi") || l.contains("loopback") || l.contains("loopbe") || l.contains("voxmidi")
    };
    ports.iter().find(|n| looks_loop(n)).cloned()
}

pub fn list_ports() -> Vec<String> {
    match midir::MidiOutput::new("VoxMIDI list") {
        Ok(out) => out.ports().iter().filter_map(|p| out.port_name(p).ok()).filter(|n| !(cfg!(unix) && n.contains("VoxMIDI Out"))).collect(),
        Err(_) => vec![],
    }
}

fn open(choice: &PortChoice) -> Result<Option<midir::MidiOutputConnection>, String> {
    match choice {
        PortChoice::Off => Ok(None),
        PortChoice::Virtual => {
            #[cfg(unix)]
            {
                use midir::os::unix::VirtualOutput;
                let out = midir::MidiOutput::new("VoxMIDI").map_err(|e| e.to_string())?;
                out.create_virtual("VoxMIDI Out").map(Some).map_err(|e| e.to_string())
            }
            #[cfg(not(unix))]
            {
                Err("Windows has no virtual MIDI ports: install loopMIDI (or use Windows MIDI Services loopback), then pick its port here".into())
            }
        }
        PortChoice::Port(name) => {
            let out = midir::MidiOutput::new("VoxMIDI").map_err(|e| e.to_string())?;
            let port = out.ports().into_iter().find(|p| out.port_name(p).map(|n| &n == name).unwrap_or(false)).ok_or("port not found")?;
            out.connect(&port, "VoxMIDI Out").map(Some).map_err(|e| e.to_string())
        }
    }
}

fn midi_thread(rx: Receiver<Vec<u8>>, sh: Arc<Mutex<Shared>>) {
    let mut conn: Option<midir::MidiOutputConnection> = None;
    let mut current: Option<PortChoice> = None;
    loop {
        let want = sh.lock().unwrap().port.clone();
        if current.as_ref() != Some(&want) {
            drop(conn.take());
            let status = match open(&want) {
                Ok(Some(c)) => {
                    conn = Some(c);
                    match &want {
                        PortChoice::Virtual => "sending on virtual port \"VoxMIDI Out\"".to_string(),
                        PortChoice::Port(n) => format!("sending to {n}"),
                        PortChoice::Off => String::new(),
                    }
                }
                Ok(None) if cfg!(windows) => "MIDI output off: no loopback port found. Install loopMIDI, make a port, then pick it here".into(),
                Ok(None) => "MIDI output off".into(),
                Err(e) => format!("MIDI error: {e}"),
            };
            sh.lock().unwrap().midi_status = status;
            current = Some(want);
        }
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(m) => {
                if let Some(c) = conn.as_mut() {
                    let _ = c.send(&m);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
    }
}

/// Listens to every channel of one or more inputs at once and keeps each channel's peak,
/// so the app can find which device and input the mic is plugged into.
pub struct ChannelScan {
    pub inputs: Vec<(Option<String>, String, Arc<Mutex<ScanStats>>)>,
    pub started: Instant,
    _streams: Vec<InputHandle>,
}

fn peak_stream(want: Option<&str>) -> Option<(InputHandle, String, Arc<Mutex<ScanStats>>)> {
    if let Some((node, desc, ch)) = pw_target(want) {
        let peaks = Arc::new(Mutex::new(ScanStats::new(ch)));
        let p = peaks.clone();
        let cap = pw_capture(&node, ch, move |x| p.lock().unwrap().push(x))?;
        return Some((InputHandle::Pw(cap), desc, peaks));
    }
    let (device, config, fmt, name) = open_input(want)?;
    let ch = (config.channels as usize).max(1);
    let peaks = Arc::new(Mutex::new(ScanStats::new(ch)));
    let p = peaks.clone();
    let err = |e| eprintln!("scan: {e}");
    let stream = match fmt {
        cpal::SampleFormat::I16 => device.build_input_stream(
            config,
            move |d: &[i16], _: &cpal::InputCallbackInfo| {
                let x: Vec<f32> = d.iter().map(|&s| s as f32 / 32768.0).collect();
                p.lock().unwrap().push(&x);
            },
            err,
            None,
        ),
        _ => device.build_input_stream(
            config,
            move |d: &[f32], _: &cpal::InputCallbackInfo| p.lock().unwrap().push(d),
            err,
            None,
        ),
    };
    let stream = stream.ok()?;
    stream.play().ok()?;
    Some((InputHandle::Cpal(stream), name, peaks))
}

impl ChannelScan {
    /// Scan one input, or every input when `want` is None.
    pub fn start(want: Option<&str>) -> Option<ChannelScan> {
        let keys: Vec<Option<String>> = match want {
            Some(w) => vec![Some(w.to_string())],
            None => {
                let all: Vec<Option<String>> = list_inputs().into_iter().map(|(k, _)| Some(k)).collect();
                if all.is_empty() {
                    vec![None]
                } else {
                    all
                }
            }
        };
        let mut inputs = vec![];
        let mut streams = vec![];
        for k in keys {
            if let Some((st, name, peaks)) = peak_stream(k.as_deref()) {
                inputs.push((k, name, peaks));
                streams.push(st);
            }
        }
        (!inputs.is_empty()).then(|| ChannelScan { inputs, started: Instant::now(), _streams: streams })
    }

    /// The loudest (input key, input name, channel 1-based, dB), if anything was heard.
    pub fn best(&self) -> Option<(Option<String>, String, usize, f32)> {
        let mut best: Option<(Option<String>, String, usize, f32)> = None;
        for (k, name, peaks) in &self.inputs {
            if let Some((c, db)) = peaks.lock().unwrap().best() {
                if best.as_ref().map(|b| db > b.3).unwrap_or(true) {
                    best = Some((k.clone(), name.clone(), c, db));
                }
            }
        }
        best
    }
}

/// Per-channel loudness over ~20 ms blocks. A channel with a voice on it jumps well above
/// its own background level; a noisy but unused input stays flat.
pub struct ScanStats {
    ch: usize,
    acc: Vec<f32>,
    n: usize,
    pub blocks: Vec<Vec<f32>>, // per channel, block levels in dB
}

const SCAN_BLOCK: usize = 1024;

impl ScanStats {
    pub fn new(ch: usize) -> Self {
        ScanStats { ch, acc: vec![0.0; ch], n: 0, blocks: vec![vec![]; ch] }
    }

    pub fn push(&mut self, x: &[f32]) {
        for f in x.chunks_exact(self.ch) {
            for (a, &s) in self.acc.iter_mut().zip(f) {
                *a += s * s;
            }
            self.n += 1;
            if self.n == SCAN_BLOCK {
                for (i, a) in self.acc.iter_mut().enumerate() {
                    self.blocks[i].push(10.0 * (*a / SCAN_BLOCK as f32).max(1e-12).log10());
                    *a = 0.0;
                }
                self.n = 0;
            }
        }
    }

    /// (loud dB, how far it rose above its own floor in dB) per channel.
    pub fn levels(&self) -> Vec<(f32, f32)> {
        self.blocks.iter().map(|b| channel_score(b)).collect()
    }

    pub fn best(&self) -> Option<(usize, f32)> {
        best_channel(&self.levels())
    }
}

pub fn channel_score(blocks: &[f32]) -> (f32, f32) {
    if blocks.is_empty() {
        return (-120.0, 0.0);
    }
    let mut v = blocks.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let floor = v[v.len() / 5]; // quiet moments
    let loud = v[(v.len() * 95 / 100).min(v.len() - 1)]; // ignore one-off clicks
    (loud, loud - floor)
}

/// Best channel (1-based) and its level: it must be audible and clearly rise above its floor.
pub fn best_channel(levels: &[(f32, f32)]) -> Option<(usize, f32)> {
    levels
        .iter()
        .enumerate()
        .filter(|(_, (loud, rise))| *loud > -60.0 && *rise > 12.0)
        .max_by(|a, b| (a.1 .1).total_cmp(&b.1 .1))
        .map(|(i, (loud, _))| (i + 1, *loud))
}

#[cfg(test)]
mod scan_tests {
    #[test]
    fn picks_the_channel_that_rises_not_the_noisiest() {
        // ch1: steady hum at -26 dB; ch2: quiet floor, then a voice at -20 dB
        let hum = vec![-26.0; 100];
        let mut voice = vec![-80.0; 60];
        voice.extend(vec![-20.0; 40]);
        let l = vec![super::channel_score(&hum), super::channel_score(&voice)];
        assert_eq!(super::best_channel(&l).map(|x| x.0), Some(2));
        // nobody sang
        let l = vec![super::channel_score(&hum), super::channel_score(&vec![-80.0; 100])];
        assert_eq!(super::best_channel(&l), None);
    }
}
