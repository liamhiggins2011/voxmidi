//! Capture a take (your voice plus the MIDI it produced), play it back, and save it.

use crate::dsp::Out;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq)]
pub enum RecState {
    Idle,
    Recording,
    Playing,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hear {
    Voice,
    Notes,
    Both,
}

pub const PEAK_BLOCK: usize = 256;
pub const MAX_SECONDS: f32 = 600.0;

#[derive(Default)]
pub struct Take {
    pub voice: Vec<f32>,
    pub peaks: Vec<f32>,
    pub events: Vec<(f64, Out)>,
    pub sr: f32,
}

impl Take {
    pub fn seconds(&self) -> f64 {
        if self.sr > 0.0 {
            self.voice.len() as f64 / self.sr as f64
        } else {
            0.0
        }
    }

    pub fn push_audio(&mut self, block: &[f32]) {
        self.voice.extend_from_slice(block);
        for c in block.chunks(PEAK_BLOCK) {
            self.peaks.push(c.iter().fold(0.0f32, |m, x| m.max(x.abs())));
        }
    }
}

fn takes_dir() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let music = home.join("Music");
    if music.is_dir() {
        music.join("VoxMIDI")
    } else {
        home.join("VoxMIDI")
    }
}

/// The next free "take-NNN" name in the takes folder.
pub fn next_take_base() -> Result<PathBuf, String> {
    let dir = takes_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    for n in 1..10000 {
        let base = dir.join(format!("take-{n:03}"));
        if !base.with_extension("wav").exists() && !base.with_extension("mid").exists() {
            return Ok(base);
        }
    }
    Err("too many takes in the folder".into())
}

pub fn save_wav(take: &Take, path: &PathBuf) -> Result<(), String> {
    let sr = take.sr.round() as u32;
    let data_len = (take.voice.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&sr.to_le_bytes());
    b.extend_from_slice(&(sr * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for x in &take.voice {
        b.extend_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, b).map_err(|e| e.to_string())
}

fn varlen(mut v: u32, out: &mut Vec<u8>) {
    let mut bytes = vec![(v & 0x7f) as u8];
    v >>= 7;
    while v > 0 {
        bytes.push(((v & 0x7f) as u8) | 0x80);
        v >>= 7;
    }
    bytes.reverse();
    out.extend(bytes);
}

/// Standard MIDI file (format 0, 120 BPM, 480 ticks per beat) of the take's MIDI.
pub fn midi_file_bytes(take: &Take) -> Vec<u8> {
    let mut trk = vec![0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20];
    let mut last = 0u32;
    let mut held: Vec<(u8, u8)> = vec![];
    for (t, o) in &take.events {
        if let Out::Midi(m) = o {
            let tick = (t * 960.0).round() as u32;
            varlen(tick.saturating_sub(last), &mut trk);
            last = tick.max(last);
            trk.extend_from_slice(m);
            match m[0] & 0xF0 {
                0x90 if m[2] > 0 => held.push((m[0] & 0x0F, m[1])),
                0x80 | 0x90 => held.retain(|&(c, n)| !(c == m[0] & 0x0F && n == m[1])),
                _ => {}
            }
        }
    }
    let end = ((take.seconds() * 960.0).round() as u32).max(last);
    let mut first = true;
    for (c, n) in held {
        varlen(if first { end - last } else { 0 }, &mut trk);
        first = false;
        trk.extend_from_slice(&[0x80 | c, n, 0]);
    }
    varlen(0, &mut trk);
    trk.extend_from_slice(&[0xFF, 0x2F, 0x00]);
    let mut f = b"MThd".to_vec();
    f.extend_from_slice(&6u32.to_be_bytes());
    f.extend_from_slice(&0u16.to_be_bytes());
    f.extend_from_slice(&1u16.to_be_bytes());
    f.extend_from_slice(&480u16.to_be_bytes());
    f.extend_from_slice(b"MTrk");
    f.extend_from_slice(&(trk.len() as u32).to_be_bytes());
    f.extend(trk);
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn midi_file_is_well_formed() {
        let take = Take {
            voice: vec![0.0; 48000],
            peaks: vec![],
            events: vec![(0.1, Out::Midi(vec![0x90, 60, 100])), (0.5, Out::Midi(vec![0x80, 60, 0])), (0.6, Out::Midi(vec![0x99, 36, 90]))],
            sr: 48000.0,
        };
        let b = midi_file_bytes(&take);
        assert_eq!(&b[0..4], b"MThd");
        let len = u32::from_be_bytes([b[18], b[19], b[20], b[21]]) as usize;
        assert_eq!(b.len(), 22 + len);
        assert_eq!(&b[b.len() - 3..], &[0xFF, 0x2F, 0x00]);
    }
}
