//! Linux (PipeWire): remember which DAW inputs "VoxMIDI Out" was wired to and
//! wire it back whenever VoxMIDI or the DAW restarts.
//!
//! Rules, checked every two seconds with `pw-link`:
//! - every link that exists right now is remembered;
//! - a remembered input that (re)appears, or any remembered input when our own
//!   port has just appeared, gets linked again;
//! - if both ends are present and you unlink them yourself, it is forgotten.

use crate::engine::{PortChoice, Shared};
use std::collections::BTreeSet;
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

fn pw(args: &[&str]) -> Option<String> {
    let o = Command::new("pw-link").args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Our output port's PipeWire name, e.g. `Midi-Bridge:VoxMIDI: Out (capture)`.
fn our_port(outputs: &str) -> Option<String> {
    outputs.lines().map(str::trim).find(|l| l.contains("VoxMIDI") && l.contains("Out") && l.starts_with("Midi-Bridge")).map(String::from)
}

/// Destinations currently linked from `src`, parsed from `pw-link -l`.
fn links_from(listing: &str, src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = false;
    for line in listing.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            cur = line.trim() == src;
        } else if cur {
            if let Some(d) = line.trim().strip_prefix("|->") {
                out.insert(d.trim().to_string());
            }
        }
    }
    out
}

pub fn plan(
    remembered: &[String],
    linked: &BTreeSet<String>,
    inputs: &BTreeSet<String>,
    seen_inputs: &BTreeSet<String>,
    port_is_new: bool,
) -> (Vec<String>, Vec<String>) {
    let mut to_link = vec![];
    let mut keep: BTreeSet<String> = linked.clone();
    for d in remembered {
        if linked.contains(d) {
            continue;
        }
        if !inputs.contains(d) {
            keep.insert(d.clone()); // DAW closed: remember for later
        } else if port_is_new || !seen_inputs.contains(d) {
            to_link.push(d.clone());
            keep.insert(d.clone());
        } // else: both present and unlinked by the user -> forget
    }
    (to_link, keep.into_iter().collect())
}

pub fn spawn(sh: Arc<Mutex<Shared>>) {
    if !cfg!(target_os = "linux") || pw(&["--version"]).is_none() {
        return;
    }
    let weak: Weak<Mutex<Shared>> = Arc::downgrade(&sh);
    drop(sh);
    std::thread::spawn(move || {
        let mut had_port = false;
        let mut seen_inputs = BTreeSet::new();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            // the engine was replaced or closed
            let Some(sh) = weak.upgrade() else { return };
            if sh.lock().unwrap().port != PortChoice::Virtual {
                had_port = false;
                continue;
            }
            let (Some(outs), Some(ins), Some(listing)) = (pw(&["-o"]), pw(&["-i"]), pw(&["-l"])) else { continue };
            let Some(src) = our_port(&outs) else {
                had_port = false;
                continue;
            };
            let inputs: BTreeSet<String> = ins.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            let linked = links_from(&listing, &src);
            let remembered = sh.lock().unwrap().settings.midi_links.clone();
            let (to_link, keep) = plan(&remembered, &linked, &inputs, &seen_inputs, !had_port);
            for d in &to_link {
                let _ = Command::new("pw-link").arg(&src).arg(d).output();
            }
            {
                let mut g = sh.lock().unwrap();
                if g.settings.midi_links != keep {
                    g.settings.midi_links = keep;
                }
                if !to_link.is_empty() {
                    g.midi_status = format!("reconnected to {}", to_link.join(", "));
                }
            }
            had_port = true;
            seen_inputs = inputs;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_links() {
        let l = "Midi-Bridge:VoxMIDI: Out (capture)\n  |-> ardour:VoxMIDI/midi_in 1\nother:x\n  |-> y\n";
        assert_eq!(links_from(l, "Midi-Bridge:VoxMIDI: Out (capture)"), set(&["ardour:VoxMIDI/midi_in 1"]));
    }

    #[test]
    fn relinks_on_startup_and_when_daw_returns() {
        let rem = vec!["ardour:a".to_string()];
        // VoxMIDI just started, Ardour is open
        let (l, k) = plan(&rem, &set(&[]), &set(&["ardour:a"]), &set(&[]), true);
        assert_eq!(l, vec!["ardour:a"]);
        assert_eq!(k, vec!["ardour:a"]);
        // Ardour closed: keep remembering, don't link
        let (l, k) = plan(&rem, &set(&[]), &set(&[]), &set(&["ardour:a"]), false);
        assert!(l.is_empty());
        assert_eq!(k, vec!["ardour:a"]);
        // Ardour came back
        let (l, _) = plan(&rem, &set(&[]), &set(&["ardour:a"]), &set(&[]), false);
        assert_eq!(l, vec!["ardour:a"]);
    }

    #[test]
    fn forgets_when_user_unlinks() {
        let rem = vec!["ardour:a".to_string()];
        let (l, k) = plan(&rem, &set(&[]), &set(&["ardour:a"]), &set(&["ardour:a"]), false);
        assert!(l.is_empty());
        assert!(k.is_empty());
    }

    #[test]
    fn learns_new_links() {
        let (l, k) = plan(&[], &set(&["bitwig:in"]), &set(&["bitwig:in"]), &set(&["bitwig:in"]), false);
        assert!(l.is_empty());
        assert_eq!(k, vec!["bitwig:in"]);
    }
}
