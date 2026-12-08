//! The practice synth and drum kit (shared by the app and the plugin).

pub enum Syn {
    On(i32, f32),
    Off(i32),
    Bend(f32),
    Drum(usize, f32),
    Vol(f32),
    AllOff,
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

pub struct Synth {
    sr: f32,
    voices: Vec<Voice>,
    drums: Vec<Drum>,
    bend: f32,
    vol: f32,
}

impl Synth {
    pub fn new(sr: f32) -> Synth {
        Synth { sr, voices: vec![], drums: vec![], bend: 0.0, vol: 0.6 }
    }


    pub fn msg(&mut self, m: Syn) {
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

    pub fn sample(&mut self) -> f32 {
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
