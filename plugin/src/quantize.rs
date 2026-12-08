//! Drum quantize, locked to the DAW's tempo. Live input can't be moved earlier, so a hit
//! is held until the next grid line, unless it already landed close to the line it just
//! passed, in which case it plays straight away. A drum's note-off is held by the same
//! amount as its note-on so they stay in order.

use nih_plug::prelude::NoteEvent;

pub struct Quantizer {
    held: [u64; 128],
}

impl Default for Quantizer {
    fn default() -> Self {
        Quantizer { held: [0; 128] }
    }
}

/// How many beats to wait from `beat` to the next grid line, or 0 if the hit is within a
/// quarter of a step after the previous line (close enough: play now).
pub fn wait_beats(beat: f64, grid: f64) -> f64 {
    let prev = (beat / grid).floor() * grid;
    let since = beat - prev;
    if since <= grid * 0.25 {
        0.0
    } else {
        prev + grid - beat
    }
}

impl Quantizer {
    /// Samples to delay this event by.
    #[allow(clippy::too_many_arguments)]
    pub fn delay(&mut self, e: &NoteEvent<()>, drum_ch: u8, grid: Option<f64>, playing: bool, beat: Option<f64>, tempo: Option<f64>, sr: f32) -> u64 {
        match e {
            NoteEvent::NoteOn { channel, note, .. } if *channel == drum_ch => {
                let d = match (grid, playing, beat, tempo) {
                    (Some(g), true, Some(b), Some(t)) if t > 0.0 => (wait_beats(b, g) * 60.0 / t * sr as f64).round() as u64,
                    _ => 0,
                };
                self.held[*note as usize & 127] = d;
                d
            }
            NoteEvent::NoteOff { channel, note, .. } if *channel == drum_ch => self.held[*note as usize & 127],
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_next_line_unless_close() {
        // 1/16 grid = 0.25 beat
        assert_eq!(wait_beats(1.0, 0.25), 0.0); // on the line
        assert_eq!(wait_beats(1.05, 0.25), 0.0); // just after: play now
        assert!((wait_beats(1.15, 0.25) - 0.1).abs() < 1e-9); // hold to 1.25
    }

    #[test]
    fn note_off_follows_note_on() {
        let mut q = Quantizer::default();
        let on = NoteEvent::NoteOn { timing: 0, voice_id: None, channel: 9, note: 36, velocity: 1.0 };
        let off = NoteEvent::NoteOff { timing: 0, voice_id: None, channel: 9, note: 36, velocity: 0.0 };
        // 120 bpm, 48 kHz: 1 beat = 24000 samples; hit at beat 1.15 on a 1/16 grid waits 0.1 beat
        let d = q.delay(&on, 9, Some(0.25), true, Some(1.15), Some(120.0), 48000.0);
        assert_eq!(d, 2400);
        assert_eq!(q.delay(&off, 9, Some(0.25), true, Some(1.2), Some(120.0), 48000.0), 2400);
        // melody notes and a stopped transport are never held
        let mel = NoteEvent::NoteOn { timing: 0, voice_id: None, channel: 0, note: 60, velocity: 1.0 };
        assert_eq!(q.delay(&mel, 9, Some(0.25), true, Some(1.15), Some(120.0), 48000.0), 0);
        assert_eq!(q.delay(&on, 9, Some(0.25), false, Some(1.15), Some(120.0), 48000.0), 0);
    }
}
