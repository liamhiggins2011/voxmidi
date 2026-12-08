//! The listening engine: everything that turns raw microphone samples into
//! musical decisions. Each stage is small and documented so the "DSP Lab"
//! screen can show what it is doing.
//!
//! Signal path (per hop of 256 samples, ~5 ms at 48 kHz):
//!   input gain -> level (RMS) -> noise gate
//!     |-> decimate to ~16 kHz -> YIN pitch -> smoothing -> scale snap -> note on/off + bend
//!     |-> Hann window + FFT -> spectral flux -> adaptive threshold -> onset
//!            -> 4-frame timbre fingerprint -> nearest-neighbour match -> trigger
//!     |-> level + spectral centroid -> expression CCs

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;

pub const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn note_name(n: i32) -> String {
    format!("{}{}", NOTE_NAMES[n.rem_euclid(12) as usize], n.div_euclid(12) - 1)
}

pub const SCALES: [(&str, &[u8]); 9] = [
    ("Major", &[0, 2, 4, 5, 7, 9, 11]),
    ("Natural minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("Harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("Pentatonic major", &[0, 2, 4, 7, 9]),
    ("Pentatonic minor", &[0, 3, 5, 7, 10]),
    ("Blues", &[0, 3, 5, 6, 7, 10]),
    ("Chromatic", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
];

pub fn scale_mask(key: usize, scale: usize) -> [bool; 12] {
    let mut m = [false; 12];
    for &s in SCALES[scale].1 {
        m[(key + s as usize) % 12] = true;
    }
    m
}

pub const CHORDS: [&str; 5] = ["Off", "Triads", "7ths", "Power", "Octaves"];

pub const SOUNDS: [&str; 8] = ["Kick", "Snare", "Closed hat", "Open hat", "Clap", "Tom", "Rim", "Crash"];
pub const GM_NOTES: [u8; 8] = [36, 38, 42, 46, 39, 45, 37, 49];

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Slot {
    pub name: String,
    pub note: u8,
    pub sound: usize,
    pub examples: Vec<Vec<f32>>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct VowelLane {
    pub name: String,
    pub cc: u8,
    pub on: bool,
    pub template: Vec<f32>,
}

pub fn default_vowels() -> Vec<VowelLane> {
    [("Ooh", 20), ("Aah", 21), ("Eee", 22)]
        .iter()
        .map(|(n, c)| VowelLane { name: n.to_string(), cc: *c, on: true, template: vec![] })
        .collect()
}

/// Loudness-independent shape of the band energies, used to recognise vowels.
pub fn band_shape(b: &[f32; BANDS]) -> Vec<f32> {
    let mean = b.iter().sum::<f32>() / BANDS as f32;
    b.iter().map(|x| (x - mean) / 10.0).collect()
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub pitch_on: bool,
    pub triggers_on: bool,
    pub cc_on: bool,
    pub key: usize,
    pub scale: usize,
    pub notes: [bool; 12],
    pub stickiness: f32,
    pub octave: i32,
    pub bend_on: bool,
    pub bend_range: f32,
    pub bend_smart: bool,
    pub vowels: Vec<VowelLane>,
    pub chord: usize,
    pub pitch_ch: u8,
    pub trig_ch: u8,
    pub gate_db: f32,
    pub gain_db: f32,
    pub confidence: f32,
    pub sensitivity: f32,
    pub slots: Vec<Slot>,
    pub env_cc: u8,
    pub bright_cc: u8,
    pub env_cc_on: bool,
    pub bright_cc_on: bool,
    pub cc_smooth: f32,
    pub monitor: bool,
    pub monitor_vol: f32,
    pub input_device: Option<String>,
    pub input_channel: usize,
    pub show_guide: bool,
    pub strict_triggers: bool,
    /// Linux: DAW inputs "VoxMIDI Out" was last wired to (auto-reconnect)
    pub midi_links: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            pitch_on: true,
            triggers_on: true,
            cc_on: true,
            key: 0,
            scale: 0,
            notes: scale_mask(0, 0),
            stickiness: 0.3,
            octave: 0,
            bend_on: false,
            bend_range: 2.0,
            bend_smart: true,
            vowels: default_vowels(),
            chord: 0,
            pitch_ch: 0,
            trig_ch: 9,
            gate_db: -45.0,
            gain_db: 0.0,
            confidence: 0.80,
            sensitivity: 0.5,
            slots: (0..8)
                .map(|i| Slot { name: SOUNDS[i].to_string(), note: GM_NOTES[i], sound: i, examples: vec![] })
                .collect(),
            env_cc: 11,
            bright_cc: 74,
            env_cc_on: true,
            bright_cc_on: true,
            cc_smooth: 0.6,
            monitor: true,
            monitor_vol: 0.6,
            input_device: None,
            input_channel: 1,
            show_guide: true,
            strict_triggers: true,
            midi_links: vec![],
        }
    }
}

pub const PRESETS: [(&str, &str); 4] = [
    ("Bass line", "Low single notes, steady pitch"),
    ("Lead melody", "Your range, with smart pitch bend"),
    ("Beatbox kit", "Drums only, no stray notes"),
    ("Chord pads", "Triads an octave down, vowels move CCs"),
];

/// One-click starting points. Keeps the key, scale, channels, mic and trained sounds.
pub fn apply_preset(s: &mut Settings, which: usize) {
    match which {
        0 => {
            (s.pitch_on, s.triggers_on, s.cc_on) = (true, false, true);
            (s.octave, s.chord, s.stickiness, s.bend_on) = (-2, 0, 0.5, false);
        }
        1 => {
            (s.pitch_on, s.triggers_on, s.cc_on) = (true, false, true);
            (s.octave, s.chord, s.stickiness, s.bend_on, s.bend_smart) = (0, 0, 0.3, true, true);
        }
        2 => {
            (s.pitch_on, s.triggers_on, s.cc_on) = (false, true, false);
        }
        3 => {
            (s.pitch_on, s.triggers_on, s.cc_on) = (true, false, true);
            (s.octave, s.chord, s.stickiness, s.bend_on) = (-1, 1, 0.6, false);
        }
        _ => {}
    }
}

/// Drop trained takes recorded with an older fingerprint layout (they can never match).
pub fn migrate(s: &mut Settings) {
    for sl in s.slots.iter_mut() {
        sl.examples.retain(|e| e.len() == FEAT_LEN);
    }
}

/// Notes for a chord built on `root`, using the enabled scale notes when possible.
pub fn chord_notes(root: i32, mode: usize, mask: &[bool; 12]) -> Vec<i32> {
    match mode {
        1 | 2 => {
            let pcs: Vec<i32> = (0..12).filter(|&i| mask[i as usize]).collect();
            let rpc = root.rem_euclid(12);
            let Some(idx) = pcs.iter().position(|&p| p == rpc) else {
                let mut v = vec![root, root + 4, root + 7];
                if mode == 2 {
                    v.push(root + 10);
                }
                return v;
            };
            if pcs.len() < 5 {
                let mut v = vec![root, root + 4, root + 7];
                if mode == 2 {
                    v.push(root + 10);
                }
                return v;
            }
            let step = |k: usize| -> i32 {
                let j = idx + k;
                let oct = (j / pcs.len()) as i32;
                let pc = pcs[j % pcs.len()];
                let mut d = pc - rpc + oct * 12;
                if d < 0 {
                    d += 12;
                }
                root + d
            };
            let mut v = vec![root, step(2), step(4)];
            if mode == 2 {
                v.push(step(6));
            }
            v
        }
        3 => vec![root, root + 7, root + 12],
        4 => vec![root, root + 12],
        _ => vec![root],
    }
}

// ---------------------------------------------------------------- YIN pitch

/// YIN (de Cheveigné & Kawahara, 2002). Returns (period in samples, confidence 0..1).
/// `out` receives the cumulative-mean-normalised difference curve for display.
pub fn yin(x: &[f32], w: usize, tau_min: usize, tau_max: usize, thresh: f32, out: &mut Vec<f32>) -> Option<(f32, f32)> {
    if x.len() < w + tau_max + 1 || tau_min < 2 {
        return None;
    }
    out.clear();
    out.resize(tau_max + 2, 1.0);
    let mut running = 0.0f32;
    for tau in 1..=tau_max + 1 {
        let mut s = 0.0f32;
        for j in 0..w {
            let d = x[j] - x[j + tau];
            s += d * d;
        }
        running += s;
        out[tau] = if running > 1e-12 { s * tau as f32 / running } else { 1.0 };
    }
    let mut found = None;
    let mut tau = tau_min;
    while tau < tau_max {
        if out[tau] < thresh {
            while tau + 1 < tau_max && out[tau + 1] < out[tau] {
                tau += 1;
            }
            found = Some(tau);
            break;
        }
        tau += 1;
    }
    let tau = match found {
        Some(t) => t,
        None => (tau_min..tau_max).min_by(|&a, &b| out[a].partial_cmp(&out[b]).unwrap())?,
    };
    let (a, b, c) = (out[tau - 1], out[tau], out[tau + 1]);
    let denom = a - 2.0 * b + c;
    let shift = if denom.abs() > 1e-9 { (0.5 * (a - c) / denom).clamp(-1.0, 1.0) } else { 0.0 };
    Some((tau as f32 + shift, (1.0 - b).clamp(0.0, 1.0)))
}

// ---------------------------------------------------------------- spectrum

pub const FFT_N: usize = 1024;
pub const BANDS: usize = 16;
pub const FEAT_FRAMES: usize = 4;
/// 16 band shape + centroid + flatness + how low/mid/high energy changes across the window
pub const FEAT_LEN: usize = BANDS + 2 + 3;

pub struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex<f32>>,
    pub mag: Vec<f32>,
    prev_log: Vec<f32>,
    band_edges: Vec<usize>,
    sr: f32,
}

impl Spectrum {
    pub fn new(sr: f32) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(FFT_N);
        let window = (0..FFT_N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT_N as f32).cos()).collect();
        let bin = |hz: f32| ((hz / sr * FFT_N as f32).round() as usize).clamp(1, FFT_N / 2 - 1);
        let (lo, hi) = (60.0f32, 12000.0f32.min(sr * 0.45));
        let band_edges = (0..=BANDS).map(|i| bin(lo * (hi / lo).powf(i as f32 / BANDS as f32))).collect();
        Spectrum { fft, window, buf: vec![Complex::default(); FFT_N], mag: vec![0.0; FFT_N / 2], prev_log: vec![0.0; FFT_N / 2], band_edges, sr }
    }

    /// Analyse the latest FFT_N samples. Returns (spectral flux, band log-energies, centroid Hz, flatness).
    pub fn analyse(&mut self, x: &[f32]) -> (f32, [f32; BANDS], f32, f32) {
        for i in 0..FFT_N {
            self.buf[i] = Complex::new(x[i] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.buf);
        let mut flux = 0.0;
        let (mut num, mut den) = (0.0f32, 0.0f32);
        let (mut logsum, mut linsum) = (0.0f32, 0.0f32);
        for k in 1..FFT_N / 2 {
            let m = self.buf[k].norm() / (FFT_N as f32 * 0.25);
            self.mag[k] = m;
            let l = (1.0 + 1000.0 * m).ln();
            let d = l - self.prev_log[k];
            if d > 0.0 {
                flux += d;
            }
            self.prev_log[k] = l;
            let f = k as f32 * self.sr / FFT_N as f32;
            num += f * m;
            den += m;
            logsum += (m + 1e-9).ln();
            linsum += m + 1e-9;
        }
        let n = (FFT_N / 2 - 1) as f32;
        let flatness = ((logsum / n).exp() / (linsum / n)).clamp(0.0, 1.0);
        let centroid = if den > 1e-9 { num / den } else { 0.0 };
        let mut bands = [0.0f32; BANDS];
        for b in 0..BANDS {
            let (s, e) = (self.band_edges[b], self.band_edges[b + 1].max(self.band_edges[b] + 1));
            let mut acc = 0.0;
            for k in s..e {
                acc += self.mag[k] * self.mag[k];
            }
            bands[b] = (acc / (e - s) as f32 + 1e-10).log10() * 10.0;
        }
        (flux / 40.0, bands, centroid, flatness)
    }

    pub fn bin_hz(&self, k: usize) -> f32 {
        k as f32 * self.sr / FFT_N as f32
    }
}

/// Turn a few frames of band energies into a loudness-independent fingerprint.
pub fn fingerprint(frames: &[([f32; BANDS], f32, f32)]) -> Vec<f32> {
    let mut avg = [0.0f32; BANDS];
    let (mut cen, mut flat) = (0.0, 0.0);
    for (b, c, f) in frames {
        for i in 0..BANDS {
            avg[i] += b[i] / frames.len() as f32;
        }
        cen += c / frames.len() as f32;
        flat += f / frames.len() as f32;
    }
    let mean = avg.iter().sum::<f32>() / BANDS as f32;
    let mut v: Vec<f32> = avg.iter().map(|a| (a - mean) / 10.0).collect();
    v.push(((cen.max(50.0) / 50.0).log2() - 4.0) * 1.0);
    v.push(flat * 4.0);
    // shape over time: a closed hat dies inside the window, an open hat doesn't;
    // a kick's low end falls away faster than a tom's
    let group = |b: &[f32; BANDS], r: std::ops::Range<usize>| r.clone().map(|i| b[i]).sum::<f32>() / r.len() as f32;
    let (first, last) = (&frames[0].0, &frames[frames.len() - 1].0);
    for r in [0..5, 5..11, 11..BANDS] {
        v.push((group(last, r.clone()) - group(first, r)) / 10.0);
    }
    v
}

/// Per-feature weights learned from the trained takes: features that stay put within each
/// pad but differ between pads count more (a diagonal Fisher ratio, clamped and normalised).
pub fn feature_weights(slots: &[Slot]) -> Vec<f32> {
    let classes: Vec<&Vec<Vec<f32>>> = slots.iter().map(|s| &s.examples).filter(|e| e.iter().filter(|x| x.len() == FEAT_LEN).count() >= 2).collect();
    if classes.len() < 2 {
        return vec![1.0; FEAT_LEN];
    }
    let mut within = vec![0.0f32; FEAT_LEN];
    let mut n_within = 0.0f32;
    let mut means = vec![];
    for ex in &classes {
        let ex: Vec<&Vec<f32>> = ex.iter().filter(|x| x.len() == FEAT_LEN).collect();
        let mut m = vec![0.0f32; FEAT_LEN];
        for x in &ex {
            for d in 0..FEAT_LEN {
                m[d] += x[d] / ex.len() as f32;
            }
        }
        for x in &ex {
            for d in 0..FEAT_LEN {
                within[d] += (x[d] - m[d]).powi(2);
            }
        }
        n_within += (ex.len() - 1) as f32;
        means.push(m);
    }
    let mut grand = vec![0.0f32; FEAT_LEN];
    for m in &means {
        for d in 0..FEAT_LEN {
            grand[d] += m[d] / means.len() as f32;
        }
    }
    let mut w: Vec<f32> = (0..FEAT_LEN)
        .map(|d| {
            let between = means.iter().map(|m| (m[d] - grand[d]).powi(2)).sum::<f32>() / (means.len() - 1).max(1) as f32;
            let wv = within[d] / n_within.max(1.0);
            ((between + 0.01) / (wv + 0.01)).sqrt().clamp(0.3, 4.0)
        })
        .collect();
    let mean = w.iter().sum::<f32>() / FEAT_LEN as f32;
    w.iter_mut().for_each(|x| *x /= mean);
    w
}

fn wdist(a: &[f32], b: &[f32], w: &[f32]) -> f32 {
    a.iter().zip(b).zip(w).map(|((x, y), k)| k * (x - y) * (x - y)).sum::<f32>().sqrt()
}

/// Nearest-neighbour match: returns (best slot, per-slot distance) using the mean of the two closest examples.
pub fn classify(fp: &[f32], slots: &[Slot]) -> Option<(usize, Vec<f32>)> {
    classify_w(fp, slots, &feature_weights(slots))
}

fn classify_w(fp: &[f32], slots: &[Slot], w: &[f32]) -> Option<(usize, Vec<f32>)> {
    let mut d = vec![f32::INFINITY; slots.len()];
    for (i, s) in slots.iter().enumerate() {
        let mut ds: Vec<f32> = s.examples.iter().filter(|e| e.len() == fp.len()).map(|e| wdist(fp, e, w)).collect();
        if ds.is_empty() {
            continue;
        }
        ds.sort_by(|a, b| a.partial_cmp(b).unwrap());
        d[i] = ds.iter().take(2).sum::<f32>() / ds.len().min(2) as f32;
    }
    let best = (0..slots.len()).filter(|&i| d[i].is_finite()).min_by(|&a, &b| d[a].partial_cmp(&d[b]).unwrap())?;
    Some((best, d))
}

/// How far apart a pad's own takes are: the typical distance from each take to its
/// nearest sibling. Used to decide when a new sound is too unlike every pad to count.
pub fn spread(slot: &Slot) -> f32 {
    spread_w(slot, &[1.0; FEAT_LEN])
}

fn spread_w(slot: &Slot, w: &[f32]) -> f32 {
    let ex: Vec<&Vec<f32>> = slot.examples.iter().filter(|x| x.len() == FEAT_LEN).collect();
    if ex.len() < 2 {
        return 1.0;
    }
    let mut total = 0.0;
    for (i, a) in ex.iter().enumerate() {
        let nn = ex.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, b)| wdist(a, b, w)).fold(f32::INFINITY, f32::min);
        total += nn;
    }
    total / ex.len() as f32
}

/// The best pad for a fingerprint, or None when it is too far from all of them.
pub fn classify_strict(fp: &[f32], slots: &[Slot], strict: bool) -> (Option<usize>, Vec<f32>) {
    let w = feature_weights(slots);
    let Some((best, d)) = classify_w(fp, slots, &w) else { return (None, vec![]) };
    if strict {
        let limit = (3.0 * spread_w(&slots[best], &w)).max(1.4);
        if d[best] > limit {
            return (None, d);
        }
    }
    (Some(best), d)
}

// ---------------------------------------------------------------- analyser

#[derive(Clone)]
pub enum Out {
    Midi(Vec<u8>),
    SynthOn(i32, f32),
    SynthOff(i32),
    SynthBend(f32),
    Drum(usize, f32),
}

#[derive(Clone, Default)]
pub struct Viz {
    pub level_db: f32,
    pub hz: f32,
    pub midi_f: f32,
    pub conf: f32,
    pub note: Option<i32>,
    pub played: Vec<i32>,
    pub trail: VecDeque<(f32, Option<i32>)>,
    pub cmndf: Vec<f32>,
    pub yin_wave: Vec<f32>,
    pub yin_tau: f32,
    pub yin_sr: f32,
    pub tau_min: usize,
    pub spectrum: Vec<f32>,
    pub spec_hz: Vec<f32>,
    pub bands: [f32; BANDS],
    pub flux: VecDeque<(f32, f32, bool)>,
    pub env: f32,
    pub bright: f32,
    pub vowel: [f32; 3],
    pub vowel_progress: f32,
    pub centroid: f32,
    pub last_hit: Option<(usize, f64)>,
    pub last_dists: Vec<f32>,
    pub last_fp: Vec<f32>,
    pub hits: Vec<f64>,
    pub trained: Option<(usize, f64)>,
    pub latency_ms: f32,
    pub sr: f32,
    pub now: f64,
}

pub const HOP: usize = 256;
const TRAIL: usize = 360;

pub struct Analyzer {
    pub sr: f32,
    dec: usize,
    dec_sr: f32,
    w: usize,
    tau_min: usize,
    tau_max: usize,
    raw: VecDeque<f32>,
    decbuf: VecDeque<f32>,
    dec_acc: (f32, usize),
    spec: Spectrum,
    cmndf: Vec<f32>,
    hist: VecDeque<f32>,
    note: Option<i32>,
    played: Vec<(u8, i32)>,
    cand: Option<(i32, u32, f32)>,
    pending_offs: Vec<(u32, u8, u8)>,
    pitch_block: u32,
    pub detail: bool,
    silent_hops: u32,
    last_bend: i32,
    flux_hist: VecDeque<f32>,
    refractory: u32,
    capture: Option<(Vec<([f32; BANDS], f32, f32)>, f32)>,
    env_s: f32,
    bright_s: f32,
    last_cc: (i32, i32),
    vowel_s: [f32; 3],
    last_vowel: [i32; 3],
    vowel_buf: (usize, Vec<Vec<f32>>),
    pub vowel_capture: Option<usize>,
    pub training: Option<usize>,
    pub clock: f64,
}

impl Analyzer {
    pub fn new(sr: f32) -> Self {
        let dec = ((sr / 16000.0).round() as usize).max(1);
        let dec_sr = sr / dec as f32;
        let tau_min = (dec_sr / 1100.0) as usize;
        let tau_max = (dec_sr / 60.0) as usize;
        Analyzer {
            sr,
            dec,
            dec_sr,
            w: 512,
            tau_min: tau_min.max(2),
            tau_max,
            raw: VecDeque::from(vec![0.0; FFT_N]),
            decbuf: VecDeque::from(vec![0.0; 512 + tau_max + 2]),
            dec_acc: (0.0, 0),
            spec: Spectrum::new(sr),
            cmndf: vec![],
            hist: VecDeque::new(),
            note: None,
            played: vec![],
            cand: None,
            pending_offs: vec![],
            pitch_block: 0,
            detail: true,
            silent_hops: 0,
            last_bend: 8192,
            flux_hist: VecDeque::from(vec![0.0; 24]),
            refractory: 0,
            capture: None,
            env_s: 0.0,
            bright_s: 0.0,
            last_cc: (-1, -1),
            vowel_s: [0.0; 3],
            last_vowel: [-1; 3],
            vowel_buf: (usize::MAX, vec![]),
            vowel_capture: None,
            training: None,
            clock: 0.0,
        }
    }

    /// Release every pitch note (on the channel each one was started on) and any
    /// drum note still waiting for its note-off.
    pub fn all_off(&mut self, _s: &Settings, out: &mut Vec<Out>) {
        for &(ch, n) in &self.played {
            out.push(Out::Midi(vec![0x80 | ch, n as u8, 0]));
            out.push(Out::SynthOff(n));
        }
        self.played.clear();
        self.note = None;
        self.cand = None;
    }

    pub fn flush_drums(&mut self, out: &mut Vec<Out>) {
        for (_, ch, n) in self.pending_offs.drain(..) {
            out.push(Out::Midi(vec![0x80 | ch, n, 0]));
        }
    }

    /// Feed one hop of mono samples. Emits MIDI / synth events and updates the visualisation.
    pub fn process(&mut self, input: &[f32], s: &mut Settings, viz: &mut Viz, out: &mut Vec<Out>) {
        let gain = 10f32.powf(s.gain_db / 20.0);
        for &x in input {
            let x = x * gain;
            self.raw.pop_front();
            self.raw.push_back(x);
            self.dec_acc.0 += x;
            self.dec_acc.1 += 1;
            if self.dec_acc.1 == self.dec {
                self.decbuf.pop_front();
                self.decbuf.push_back(self.dec_acc.0 / self.dec as f32);
                self.dec_acc = (0.0, 0);
            }
        }
        self.clock += input.len() as f64 / self.sr as f64;
        self.raw.make_contiguous();
        let raw: &[f32] = self.raw.as_slices().0;

        // level
        let tail = &raw[FFT_N - 1024.min(FFT_N)..];
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        let level_db = 20.0 * (rms + 1e-9).log10();
        let open = level_db > s.gate_db;

        // ---- pitch
        self.decbuf.make_contiguous();
        let res = yin(self.decbuf.as_slices().0, self.w, self.tau_min, self.tau_max, 0.15, &mut self.cmndf);
        let (mut hz, mut conf) = (0.0, 0.0);
        if let Some((tau, c)) = res {
            hz = self.dec_sr / tau;
            conf = c;
            viz.yin_tau = tau;
        }
        let voiced = open && conf >= s.confidence && hz > 55.0;
        let mut midi_f = f32::NAN;
        if voiced {
            let m = 69.0 + 12.0 * (hz / 440.0).log2();
            self.hist.push_back(m);
            if self.hist.len() > 3 {
                self.hist.pop_front();
            }
            let mut sorted: Vec<f32> = self.hist.iter().copied().collect();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
            midi_f = sorted[sorted.len() / 2];
        } else {
            self.hist.clear();
        }

        // ---- drum note-offs scheduled by earlier hits (so no note is zero-length)
        let mut i = 0;
        while i < self.pending_offs.len() {
            if self.pending_offs[i].0 <= 1 {
                let (_, ch, n) = self.pending_offs.remove(i);
                out.push(Out::Midi(vec![0x80 | ch, n, 0]));
            } else {
                self.pending_offs[i].0 -= 1;
                i += 1;
            }
        }

        // ---- spectrum, onsets, triggers
        let (flux, bands, centroid, flat) = self.spec.analyse(&raw[raw.len() - FFT_N..]);
        let mut sorted: Vec<f32> = self.flux_hist.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = sorted[sorted.len() / 2];
        let thr = median * 1.5 + 0.25 + (1.0 - s.sensitivity) * 1.6;
        self.flux_hist.pop_front();
        self.flux_hist.push_back(flux);
        let mut onset = false;
        if self.refractory > 0 {
            self.refractory -= 1;
        }
        if flux > thr && open && self.refractory == 0 && self.capture.is_none() {
            onset = true;
            self.refractory = ((0.07 * self.sr) as usize / HOP) as u32;
            self.capture = Some((vec![], level_db));
        }
        let mut finished = None;
        if let Some((frames, peak)) = self.capture.as_mut() {
            frames.push((bands, centroid, flat));
            *peak = peak.max(level_db);
            if frames.len() >= FEAT_FRAMES {
                finished = Some((fingerprint(frames), *peak));
            }
        }
        if finished.is_some() {
            self.capture = None;
        }
        if let Some((fp, peak)) = finished {
            let vel = (((peak + 50.0) / 44.0).clamp(0.0, 1.0) * 126.0 + 1.0) as u8;
            viz.last_fp = fp.clone();
            if let Some(slot) = self.training {
                if let Some(sl) = s.slots.get_mut(slot) {
                    sl.examples.push(fp);
                    if sl.examples.len() > 16 {
                        sl.examples.remove(0);
                    }
                    out.push(Out::Drum(sl.sound, vel as f32 / 127.0));
                    viz.trained = Some((slot, self.clock));
                }
            } else if s.triggers_on {
                let (hit, d) = classify_strict(&fp, &s.slots, s.strict_triggers);
                viz.last_dists = d;
                if let Some(best) = hit {
                    let sl = &s.slots[best];
                    let (ch, note) = (s.trig_ch, sl.note);
                    // a repeat of a note still sounding: end the old one first
                    if let Some(p) = self.pending_offs.iter().position(|&(_, c, n)| c == ch && n == note) {
                        self.pending_offs.remove(p);
                        out.push(Out::Midi(vec![0x80 | ch, note, 0]));
                    }
                    out.push(Out::Midi(vec![0x90 | ch, note, vel]));
                    self.pending_offs.push((((0.06 * self.sr) as usize / HOP).max(2) as u32, ch, note));
                    out.push(Out::Drum(sl.sound, vel as f32 / 127.0));
                    viz.last_hit = Some((best, self.clock));
                    // a drum hit isn't a sung note: hold back pitch for a moment
                    self.pitch_block = ((0.08 * self.sr) as usize / HOP) as u32;
                    if self.note.is_some() && self.silent_hops > 0 {
                        self.all_off(s, out);
                    }
                }
            }
        }

        // ---- pitch to notes
        if self.pitch_block > 0 {
            self.pitch_block -= 1;
        }
        let guard = self.training.is_some() || self.pitch_block > 0 || (s.triggers_on && self.capture.is_some() && self.note.is_none());
        if s.pitch_on && !guard {
            self.pitch_logic(midi_f, level_db, s, out);
        } else if !s.pitch_on && !self.played.is_empty() {
            self.all_off(s, out);
        } else if guard && midi_f.is_nan() {
            self.pitch_logic(midi_f, level_db, s, out);
        }

        // ---- expression
        let k = 1.0 - s.cc_smooth.clamp(0.0, 0.97) * 0.9;
        let env = ((level_db + 60.0) / 54.0).clamp(0.0, 1.0);
        let bright = if open { ((centroid.max(150.0) / 150.0).log2() / 5.0).clamp(0.0, 1.0) } else { self.bright_s };
        self.env_s += (env - self.env_s) * k;
        self.bright_s += (bright - self.bright_s) * k;
        // vowel lanes: how close the current tone shape is to each captured vowel
        let shape = band_shape(&bands);
        if let Some(l) = self.vowel_capture {
            if self.vowel_buf.0 != l {
                self.vowel_buf = (l, vec![]);
            }
            if voiced {
                self.vowel_buf.1.push(shape.clone());
            }
            viz.vowel_progress = self.vowel_buf.1.len() as f32 / 60.0;
            if self.vowel_buf.1.len() >= 60 {
                let n = self.vowel_buf.1.len() as f32;
                let mut t = vec![0.0; BANDS];
                for v in &self.vowel_buf.1 {
                    for i in 0..BANDS {
                        t[i] += v[i] / n;
                    }
                }
                if let Some(lane) = s.vowels.get_mut(l) {
                    lane.template = t;
                }
                self.vowel_capture = None;
                self.vowel_buf = (usize::MAX, vec![]);
                viz.vowel_progress = 0.0;
            }
        } else {
            viz.vowel_progress = 0.0;
        }
        let mut sim = [0.0f32; 3];
        if voiced {
            for (i, lane) in s.vowels.iter().take(3).enumerate() {
                if lane.template.len() == BANDS {
                    let d2: f32 = lane.template.iter().zip(&shape).map(|(a, b)| (a - b) * (a - b)).sum();
                    sim[i] = (-d2 / 0.8).exp();
                }
            }
            let total: f32 = sim.iter().sum();
            if total > 1e-6 {
                for x in sim.iter_mut() {
                    *x = *x * *x / total;
                }
            }
        }
        for i in 0..3 {
            let target = if voiced { sim[i] } else { self.vowel_s[i] * 0.97 };
            self.vowel_s[i] += (target - self.vowel_s[i]) * k;
        }
        viz.vowel = self.vowel_s;
        if s.cc_on {
            for (i, lane) in s.vowels.iter().take(3).enumerate() {
                let v = (self.vowel_s[i].clamp(0.0, 1.0) * 127.0) as i32;
                if lane.on && !lane.template.is_empty() && v != self.last_vowel[i] {
                    out.push(Out::Midi(vec![0xB0 | s.pitch_ch, lane.cc, v as u8]));
                    self.last_vowel[i] = v;
                }
            }
        }
        if s.cc_on {
            let e = (self.env_s * 127.0) as i32;
            let b = (self.bright_s * 127.0) as i32;
            if s.env_cc_on && e != self.last_cc.0 {
                out.push(Out::Midi(vec![0xB0 | s.pitch_ch, s.env_cc, e as u8]));
                self.last_cc.0 = e;
            }
            if s.bright_cc_on && b != self.last_cc.1 {
                out.push(Out::Midi(vec![0xB0 | s.pitch_ch, s.bright_cc, b as u8]));
                self.last_cc.1 = b;
            }
        }

        // ---- visualisation
        viz.sr = self.sr;
        viz.now = self.clock;
        viz.level_db = level_db;
        viz.hz = hz;
        viz.conf = conf;
        viz.midi_f = midi_f;
        viz.note = self.note;
        viz.played = self.played.iter().map(|p| p.1).collect();
        viz.trail.push_back((midi_f, self.note));
        if viz.trail.len() > TRAIL {
            viz.trail.pop_front();
        }
        viz.yin_sr = self.dec_sr;
        viz.tau_min = self.tau_min;
        if self.detail {
            viz.cmndf.clone_from(&self.cmndf);
            viz.yin_wave.clear();
            viz.yin_wave.extend(self.decbuf.iter().skip(self.decbuf.len() - self.w - self.tau_max));
            viz.spectrum.clone_from(&self.spec.mag);
            if viz.spec_hz.len() != FFT_N / 2 {
                viz.spec_hz = (0..FFT_N / 2).map(|k| self.spec.bin_hz(k)).collect();
            }
        }
        viz.bands = bands;
        viz.flux.push_back((flux, thr, onset));
        if viz.flux.len() > TRAIL {
            viz.flux.pop_front();
        }
        if onset {
            viz.hits.push(self.clock);
            viz.hits.retain(|t| self.clock - t < 3.0);
        }
        viz.env = self.env_s;
        viz.bright = self.bright_s;
        viz.centroid = centroid;
        viz.latency_ms = (HOP as f32 / self.sr + (self.w as f32 / 2.0) / self.dec_sr) * 1000.0;
    }

    /// Pitch bend for the voice relative to `note`, as a 14-bit value and in semitones.
    fn bend_for(&self, midi_f: f32, note: i32, s: &Settings) -> (i32, f32) {
        let mut semis = midi_f - note as f32;
        if s.bend_smart {
            // smart bend: stay at zero while the voice sits near the note,
            // and only bend once it moves past the stickiness zone
            let zone = 0.15 + 0.5 * s.stickiness;
            semis = semis.signum() * (semis.abs() - zone).max(0.0);
        }
        let dev = (semis / s.bend_range.max(0.1)).clamp(-1.0, 1.0);
        ((8192.0 + dev * 8191.0).round() as i32, dev * s.bend_range)
    }

    fn send_bend(&mut self, v: i32, semis: f32, s: &Settings, out: &mut Vec<Out>) {
        let v = v.clamp(0, 16383);
        out.push(Out::Midi(vec![0xE0 | s.pitch_ch, (v & 0x7f) as u8, ((v >> 7) & 0x7f) as u8]));
        out.push(Out::SynthBend(semis));
        self.last_bend = v;
    }

    fn pitch_logic(&mut self, midi_f: f32, level_db: f32, s: &Settings, out: &mut Vec<Out>) {
        if midi_f.is_nan() {
            self.silent_hops += 1;
            self.cand = None;
            if self.silent_hops > 8 && self.note.is_some() {
                self.all_off(s, out);
            }
            return;
        }
        self.silent_hops = 0;
        let target = snap(midi_f, &s.notes);
        let switch = match self.note {
            None => true,
            Some(cur) => {
                // stickiness never asks you to sing past the next note itself
                let need = (0.5 + s.stickiness).min((target - cur).abs() as f32 - 0.15).max(0.5);
                cur != target && (midi_f - cur as f32).abs() > need
            }
        };
        if switch {
            let (count, peak) = match self.cand {
                Some((n, c, p)) if n == target => (c + 1, p.max(level_db)),
                _ => (1, level_db),
            };
            self.cand = Some((target, count, peak));
            // an octave leap is often a pitch-tracking slip: make it prove itself for longer
            let leap = self.note.map(|cur| (target - cur).abs() >= 11).unwrap_or(false);
            let needed = if leap { 7 } else { 3 };
            if count >= needed {
                let vel = ((peak + 50.0) / 44.0).clamp(0.05, 1.0);
                self.all_off(s, out);
                // set the bend for the new note before it starts, so it never begins out of tune
                if s.bend_on {
                    let (v, semis) = self.bend_for(midi_f, target, s);
                    self.send_bend(v, semis, s, out);
                }
                let root = target + s.octave * 12;
                let ch = s.pitch_ch;
                for n in chord_notes(root, s.chord, &s.notes) {
                    if (0..128).contains(&n) && !self.played.iter().any(|p| p.1 == n) {
                        out.push(Out::Midi(vec![0x90 | ch, n as u8, ((vel * 126.0) as u8).max(1)]));
                        out.push(Out::SynthOn(n, vel));
                        self.played.push((ch, n));
                    }
                }
                self.note = Some(target);
                self.cand = None;
            }
        } else {
            self.cand = None;
        }
        if s.bend_on {
            if let Some(cur) = self.note {
                let (v, semis) = self.bend_for(midi_f, cur, s);
                if (v - self.last_bend).abs() > 40 || (v == 8192 && self.last_bend != 8192) {
                    self.send_bend(v, semis, s, out);
                }
            }
        } else if self.last_bend != 8192 {
            self.send_bend(8192, 0.0, s, out);
        }
    }
}

/// Snap a continuous MIDI pitch to the nearest enabled note.
pub fn snap(m: f32, mask: &[bool; 12]) -> i32 {
    let base = m.round() as i32;
    if !mask.iter().any(|&b| b) {
        return base;
    }
    let mut best = base;
    let mut bd = f32::MAX;
    for n in base - 6..=base + 6 {
        if mask[n.rem_euclid(12) as usize] {
            let d = (n as f32 - m).abs();
            if d < bd {
                bd = d;
                best = n;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn yin_finds_220() {
        let sr = 16000.0;
        let x: Vec<f32> = (0..1000).map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / sr).sin()).collect();
        let mut c = vec![];
        let (tau, conf) = yin(&x, 512, 14, 266, 0.15, &mut c).unwrap();
        assert!((sr / tau - 220.0).abs() < 2.0, "{}", sr / tau);
        assert!(conf > 0.9);
    }
    #[test]
    fn snaps_to_scale() {
        let m = scale_mask(0, 0);
        assert_eq!(snap(60.6, &m), 60);
        assert_eq!(chord_notes(60, 1, &m), vec![60, 64, 67]);
        assert_eq!(chord_notes(62, 1, &m), vec![62, 65, 69]);
    }

    fn vowel_tone(sr: f32, n: usize, f1: f32, f2: f32) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                (1..30)
                    .map(|h| {
                        let f = 180.0 * h as f32;
                        let a = (-((f - f1) / 150.0).powi(2)).exp() + (-((f - f2) / 200.0).powi(2)).exp() + 0.05;
                        (std::f32::consts::TAU * f * t).sin() * a / h as f32
                    })
                    .sum::<f32>()
                    * 0.2
            })
            .collect()
    }

    #[test]
    fn vowel_lanes_tell_vowels_apart() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        let mut viz = Viz::default();
        let mut out = vec![];
        let mut feed = |an: &mut Analyzer, s: &mut Settings, viz: &mut Viz, x: &[f32]| {
            for c in x.chunks(HOP) {
                if c.len() == HOP {
                    an.process(c, s, viz, &mut out);
                }
            }
        };
        let ooh = vowel_tone(sr, 24000, 320.0, 800.0);
        let aah = vowel_tone(sr, 24000, 750.0, 1200.0);
        an.vowel_capture = Some(0);
        feed(&mut an, &mut s, &mut viz, &ooh);
        assert!(an.vowel_capture.is_none(), "ooh capture finished");
        an.vowel_capture = Some(1);
        feed(&mut an, &mut s, &mut viz, &aah);
        assert!(an.vowel_capture.is_none(), "aah capture finished");
        feed(&mut an, &mut s, &mut viz, &aah);
        assert!(viz.vowel[1] > viz.vowel[0] + 0.2, "aah {:?}", viz.vowel);
        feed(&mut an, &mut s, &mut viz, &ooh);
        assert!(viz.vowel[0] > viz.vowel[1] + 0.2, "ooh {:?}", viz.vowel);
    }
    // ---------------------------------------------------------- note correctness

    /// A sung tone: harmonics with vibrato, `cents` deep at 5.5 Hz.
    fn sung(sr: f32, secs: f32, midi: f32, cents: f32, amp: f32) -> Vec<f32> {
        let mut ph = 0.0f32;
        (0..(secs * sr) as usize)
            .map(|i| {
                let t = i as f32 / sr;
                let m = midi + cents / 100.0 * (std::f32::consts::TAU * 5.5 * t).sin();
                let hz = 440.0 * 2f32.powf((m - 69.0) / 12.0);
                ph = (ph + hz / sr).fract();
                let env = (t * 40.0).min(1.0).min((secs - t) * 40.0).max(0.0);
                (1..8).map(|h| (std::f32::consts::TAU * ph * h as f32).sin() / h as f32).sum::<f32>() * amp * env
            })
            .collect()
    }

    fn run(an: &mut Analyzer, s: &mut Settings, x: &[f32]) -> Vec<(usize, Vec<u8>)> {
        let mut viz = Viz::default();
        let mut log = vec![];
        for (hop, c) in x.chunks(HOP).enumerate() {
            if c.len() < HOP {
                break;
            }
            let mut out = vec![];
            an.process(c, s, &mut viz, &mut out);
            for o in out {
                if let Out::Midi(m) = o {
                    log.push((hop, m));
                }
            }
        }
        log
    }

    fn note_ons(log: &[(usize, Vec<u8>)], ch: u8) -> Vec<u8> {
        log.iter().filter(|(_, m)| m[0] == 0x90 | ch && m[2] > 0).map(|(_, m)| m[1]).collect()
    }

    /// Every note-on has a matching note-off afterwards, and nothing is left hanging.
    fn balanced(log: &[(usize, Vec<u8>)]) -> bool {
        let mut on: Vec<(u8, u8)> = vec![];
        for (_, m) in log {
            match m[0] & 0xF0 {
                0x90 if m[2] > 0 => {
                    if on.contains(&(m[0] & 15, m[1])) {
                        return false; // double note-on without an off
                    }
                    on.push((m[0] & 15, m[1]));
                }
                0x80 | 0x90 => on.retain(|&x| x != (m[0] & 15, m[1])),
                _ => {}
            }
        }
        on.is_empty()
    }

    fn quiet(sr: f32, secs: f32) -> Vec<f32> {
        vec![0.0; (secs * sr) as usize]
    }

    #[test]
    fn melody_plays_the_right_notes_and_releases_them() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.triggers_on = false;
        s.cc_on = false;
        let mut x = vec![];
        for n in [60.0, 64.0, 67.0, 72.0, 62.0, 48.0] {
            x.extend(sung(sr, 0.35, n, 20.0, 0.3));
            x.extend(quiet(sr, 0.12));
        }
        x.extend(quiet(sr, 0.3));
        let log = run(&mut an, &mut s, &x);
        assert_eq!(note_ons(&log, 0), vec![60, 64, 67, 72, 62, 48], "{log:?}");
        assert!(balanced(&log), "stuck or doubled notes: {log:?}");
    }

    #[test]
    fn legato_and_vibrato_do_not_retrigger() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.triggers_on = false;
        s.cc_on = false;
        // one long wobbly A, then glide straight (no gap) to B
        let mut x = sung(sr, 1.2, 69.0, 40.0, 0.3);
        x.truncate(x.len() - (0.02 * sr) as usize);
        let mut b = sung(sr, 0.6, 71.0, 15.0, 0.3);
        b.drain(..(0.02 * sr) as usize);
        x.extend(b);
        x.extend(quiet(sr, 0.3));
        let log = run(&mut an, &mut s, &x);
        assert_eq!(note_ons(&log, 0), vec![69, 71], "{log:?}");
        assert!(balanced(&log));
    }

    #[test]
    fn high_stickiness_still_reaches_the_next_semitone() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.scale = 8;
        s.notes = scale_mask(0, 8);
        s.stickiness = 1.5;
        s.triggers_on = false;
        let mut x = sung(sr, 0.5, 60.0, 0.0, 0.3);
        x.extend(sung(sr, 0.5, 61.0, 0.0, 0.3));
        x.extend(quiet(sr, 0.3));
        let log = run(&mut an, &mut s, &x);
        assert_eq!(note_ons(&log, 0), vec![60, 61], "{log:?}");
    }

    #[test]
    fn notes_off_on_the_channel_they_started_on() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.triggers_on = false;
        let x = sung(sr, 0.4, 64.0, 0.0, 0.3);
        let mut log = run(&mut an, &mut s, &x);
        s.pitch_ch = 4; // the person changes the channel while the note is held
        log.extend(run(&mut an, &mut s, &quiet(sr, 0.3)));
        assert!(log.iter().any(|(_, m)| m[0] == 0x80 && m[1] == 64), "{log:?}");
        assert!(balanced(&log));
    }

    #[test]
    fn chords_start_together_and_end_together() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.triggers_on = false;
        s.chord = 2;
        let mut x = sung(sr, 0.4, 60.0, 0.0, 0.3);
        x.extend(sung(sr, 0.4, 65.0, 0.0, 0.3));
        x.extend(quiet(sr, 0.3));
        let log = run(&mut an, &mut s, &x);
        assert_eq!(note_ons(&log, 0), vec![60, 64, 67, 71, 65, 69, 72, 76], "{log:?}");
        assert!(balanced(&log));
    }

    #[test]
    fn bend_is_set_before_a_new_note_starts() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.triggers_on = false;
        s.bend_on = true;
        s.bend_smart = false;
        let mut x = sung(sr, 0.4, 60.4, 0.0, 0.3);
        x.extend(sung(sr, 0.4, 64.0, 0.0, 0.3));
        let log = run(&mut an, &mut s, &x);
        let on = log.iter().position(|(_, m)| m[0] == 0x90 && m[1] == 64).unwrap();
        let bend = log[..on].iter().rposition(|(_, m)| m[0] == 0xE0).unwrap();
        // the last bend before the E is near centre, not the +0.4 left over from the C
        let v = log[bend].1[1] as i32 | (log[bend].1[2] as i32) << 7;
        assert!((v - 8192).abs() < 600, "bend {v}");
    }

    fn burst(sr: f32, secs: f32, seed: u32, bright: bool) -> Vec<f32> {
        let mut r = seed;
        let mut lp = 0.0f32;
        (0..(secs * sr) as usize)
            .map(|i| {
                r ^= r << 13;
                r ^= r >> 17;
                r ^= r << 5;
                let n = r as f32 / u32::MAX as f32 * 2.0 - 1.0;
                lp += (n - lp) * if bright { 0.9 } else { 0.05 };
                let t = i as f32 / sr;
                let y = if bright { n - lp } else { lp * 6.0 };
                y * (-t * 30.0).exp() * 0.5
            })
            .collect()
    }

    #[test]
    fn drum_hits_have_real_length_and_never_hang() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.pitch_on = false;
        s.cc_on = false;
        an.training = Some(2);
        for k in 0..6 {
            let mut x = burst(sr, 0.15, 77 + k, true);
            x.extend(quiet(sr, 0.15));
            run(&mut an, &mut s, &x);
        }
        an.training = None;
        assert!(s.slots[2].examples.len() >= 5);
        let mut x = vec![];
        for k in 0..4 {
            x.extend(burst(sr, 0.12, 500 + k, true));
            x.extend(quiet(sr, 0.18));
        }
        let log = run(&mut an, &mut s, &x);
        let hits: Vec<&(usize, Vec<u8>)> = log.iter().filter(|(_, m)| m[0] == 0x99 && m[2] > 0).collect();
        assert_eq!(hits.len(), 4, "{log:?}");
        for (h, m) in &hits {
            assert_eq!(m[1], 42);
            let off = log.iter().find(|(t, o)| t > h && o[0] == 0x89 && o[1] == 42);
            assert!(off.is_some(), "the hit is never released");
        }
        assert!(balanced(&log));
    }

    #[test]
    fn sounds_unlike_any_pad_are_ignored() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.pitch_on = false;
        an.training = Some(2);
        for k in 0..6 {
            let mut x = burst(sr, 0.15, 77 + k, true);
            x.extend(quiet(sr, 0.15));
            run(&mut an, &mut s, &x);
        }
        an.training = None;
        // a dark, booming thump the hat pad never heard
        let mut x = burst(sr, 0.2, 9, false);
        x.extend(quiet(sr, 0.2));
        let log = run(&mut an, &mut s, &x);
        assert!(log.iter().all(|(_, m)| m[0] != 0x99), "fired on a sound it was never taught: {log:?}");
    }
}

#[cfg(test)]
mod speed {
    use super::*;
    #[test]
    #[ignore]
    fn realtime_factor() {
        let sr = 48000.0;
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        let mut viz = Viz::default();
        let x: Vec<f32> = (0..(sr as usize * 10)).map(|i| (i as f32 * 0.0577).sin() * 0.3).collect();
        for detail in [true, false] {
            an.detail = detail;
            let t = std::time::Instant::now();
            for c in x.chunks(HOP) {
                let mut out = vec![];
                an.process(c, &mut s, &mut viz, &mut out);
            }
            let e = t.elapsed().as_secs_f64();
            println!("detail={detail}: 10 s of audio in {:.3} s ({:.1}% of one core, {:.0} us per hop)", e, e / 10.0 * 100.0, e / (x.len() / HOP) as f64 * 1e6);
        }
    }
}

#[cfg(test)]
mod drum_accuracy {
    //! Synthetic beatbox kit with deliberately confusable pairs (kick/tom, closed/open hat),
    //! jittered take to take. Trains 4 takes per pad and scores 20 hits per pad.
    use super::*;

    struct Rng(u32);
    impl Rng {
        fn f(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32
        }
        fn n(&mut self) -> f32 {
            self.f() * 2.0 - 1.0
        }
    }

    /// kind: 0 kick, 1 snare, 2 closed hat, 3 open hat, 5 tom (pad indices)
    pub fn hit(sr: f32, kind: usize, r: &mut Rng) -> Vec<f32> {
        let gain = 10f32.powf((r.n() * 6.0) / 20.0) * 0.5;
        let p = 1.0 + r.n() * 0.1;
        let dk = 1.0 + r.n() * 0.2;
        let len = (0.25 * sr) as usize;
        let (mut ph, mut lp, mut hp) = (0.0f32, 0.0f32, 0.0f32);
        (0..len)
            .map(|i| {
                let t = i as f32 / sr;
                let n = r.n();
                lp += (n - lp) * 0.08;
                hp = n - lp;
                let y = match kind {
                    0 => {
                        let f = p * (50.0 + 110.0 * (-t * 35.0).exp());
                        ph += f / sr;
                        (std::f32::consts::TAU * ph).sin() * (-t * 14.0 * dk).exp() + lp * 0.6 * (-t * 120.0).exp()
                    }
                    5 => {
                        ph += p * 105.0 / sr;
                        (std::f32::consts::TAU * ph).sin() * (-t * 6.0 * dk).exp() * (1.0 - (-t * 400.0).exp())
                    }
                    1 => {
                        ph += p * 200.0 / sr;
                        0.4 * (std::f32::consts::TAU * ph).sin() * (-t * 30.0 * dk).exp() + hp * 0.8 * (-t * 18.0 * dk).exp()
                    }
                    2 => hp * (-t * 70.0 * dk).exp(),
                    _ => hp * (-t * 5.0 * dk).exp() * (1.0 - (-t * 300.0).exp()),
                };
                y * gain
            })
            .collect()
    }

    fn gap(sr: f32) -> Vec<f32> {
        vec![0.0; (0.25 * sr) as usize]
    }

    fn feed(an: &mut Analyzer, s: &mut Settings, x: &[f32]) -> Vec<Vec<u8>> {
        let mut viz = Viz::default();
        let mut log = vec![];
        for c in x.chunks(HOP) {
            if c.len() < HOP {
                break;
            }
            let mut out = vec![];
            an.process(c, s, &mut viz, &mut out);
            log.extend(out.into_iter().filter_map(|o| if let Out::Midi(m) = o { Some(m) } else { None }));
        }
        log
    }

    pub fn accuracy(seed: u32) -> (usize, usize, Vec<Vec<usize>>) {
        accuracy_s(seed, false)
    }

    pub fn accuracy_s(seed: u32, strict: bool) -> (usize, usize, Vec<Vec<usize>>) {
        let sr = 48000.0;
        let kinds = [0usize, 1, 2, 3, 5];
        let mut an = Analyzer::new(sr);
        let mut s = Settings::default();
        s.pitch_on = false;
        s.cc_on = false;
        s.strict_triggers = strict;
        let mut r = Rng(seed);
        for &k in &kinds {
            an.training = Some(k);
            for _ in 0..4 {
                let mut x = hit(sr, k, &mut r);
                x.extend(gap(sr));
                feed(&mut an, &mut s, &x);
            }
        }
        an.training = None;
        let (mut ok, mut total) = (0, 0);
        let mut confusion = vec![vec![0usize; 8]; 8];
        for _ in 0..20 {
            for &k in &kinds {
                let mut x = hit(sr, k, &mut r);
                x.extend(gap(sr));
                let log = feed(&mut an, &mut s, &x);
                total += 1;
                if let Some(m) = log.iter().find(|m| m[0] == 0x99 && m[2] > 0) {
                    let got = GM_NOTES.iter().position(|&n| n == m[1]).unwrap_or(7);
                    confusion[k][got] += 1;
                    if got == k {
                        ok += 1;
                    }
                }
            }
        }
        (ok, total, confusion)
    }

    #[test]
    #[ignore]
    fn report() {
        let mut sum = (0, 0);
        for seed in [11, 222, 3333, 44444] {
            let (ok, total, c) = accuracy(seed);
            sum.0 += ok;
            sum.1 += total;
            println!("seed {seed}: {ok}/{total}");
            for k in [0usize, 1, 2, 3, 5] {
                println!("  {:<10} {:?}", SOUNDS[k], &c[k][..6]);
            }
        }
        println!("TOTAL {}/{} = {:.1}%", sum.0, sum.1, 100.0 * sum.0 as f32 / sum.1 as f32);
        let strict: usize = [11, 222, 3333, 44444].iter().map(|&k| accuracy_s(k, true).0).sum();
        println!("STRICT {strict}/400");
    }

    #[test]
    fn learned_matcher_tells_confusable_drums_apart() {
        let (ok, total, c) = accuracy(222);
        assert!(ok * 100 >= total * 95, "{ok}/{total}");
        // the pair the old matcher couldn't separate
        assert!(c[2][2] >= 18 && c[3][3] >= 18, "closed {:?} open {:?}", c[2], c[3]);
        let (ok, total, _) = accuracy_s(222, true);
        assert!(ok * 100 >= total * 90, "strict mode rejects real hits: {ok}/{total}");
    }
}
