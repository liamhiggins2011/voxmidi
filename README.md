# VoxMIDI

**Turn your voice into MIDI.** Sing a melody and it plays your synth. Beatbox and it plays your drum rack. Shape vowels and it moves your filters.

VoxMIDI is a standalone app that listens to your microphone and sends MIDI to **any DAW**: Ableton Live, Logic, FL Studio, Bitwig, REAPER, Ardour, Cubase, Studio One, and anything else that takes MIDI input. It runs on Windows, macOS and Linux.

![VoxMIDI](shots/easy.png)

## What it does

| | |
|---|---|
| **Pitch → notes** | Sing and get notes, snapped to the key and scale you choose. Adjustable stickiness, octave shift, optional pitch bend (full or "smart"), and chord mode. |
| **Beatbox → drums** | Train 8 pads (kick, snare, hats, clap, tom, rim, crash) on *your* sounds with a few takes each. Hits go out as GM drum notes on channel 10. |
| **Expression → CC** | Loudness → CC 11, brightness → CC 74, and three trainable vowels ("Ooh", "Aah", "Eee") → CC 20/21/22. You can map them to anything. |
| **Practice synth** | A built-in synth and drum kit so you can hear what you're doing without a DAW. |
| **Record & replay** | Capture a take and audition it through the analysis again. |
| **DSP Lab** | Shows how it works under the hood: YIN pitch tracking, spectral-flux onsets, nearest-neighbour sound matching. |

Defaults: melody on **channel 1**, drums on **channel 10**. You can change both.

## Download

Grab the latest build from [**Releases**](https://github.com/liamhiggins2011/voxmidi/releases):

- **Windows**: `voxmidi-windows-x86_64.zip`. Unzip and run `voxmidi.exe`.
- **macOS** (Apple Silicon + Intel): `voxmidi-macos-universal.zip`. Unzip and move `VoxMIDI.app` to Applications. The first time, **right-click → Open** (the app isn't notarized), then allow microphone access.
- **Linux**: `voxmidi-linux-x86_64.tar.gz`. Extract and run `./voxmidi`.

## Connecting to your DAW

VoxMIDI shows up as a MIDI input called **`VoxMIDI Out`**.

- **macOS & Linux:** the port is created automatically. Nothing to install.
- **Windows:** Windows can't create virtual MIDI ports on its own, so you need a free loopback cable:
  1. Install [loopMIDI](https://www.tobias-erichsen.de/software/loopmidi.html) and click **+** to make a port (name it `VoxMIDI` if you like).
  2. Start VoxMIDI. It picks a loopMIDI port automatically, or you can choose one from the **MIDI OUT** menu.
  3. In your DAW, use the loopMIDI port as the input.

  If you're on Windows 11 with Windows MIDI Services, its built-in *loopback* endpoints work too.

### Ableton Live

1. **Settings → Link, Tempo & MIDI**. Under *MIDI Ports*, find **Input: VoxMIDI Out** (or your loopMIDI port on Windows) and turn **Track** on.
2. Create a MIDI track with an instrument. Set **MIDI From** to `VoxMIDI Out` and the channel to **Ch. 1** for melody, or make a second track with a Drum Rack on **Ch. 10** for beatbox.
3. Set **Monitor** to **In** (or arm the track), then sing.
4. To use expression: click **MIDI Map**, click a knob, then make the sound in VoxMIDI. Ableton maps it to that CC.

### Logic Pro
VoxMIDI Out shows up automatically. Arm a Software Instrument track and play. Logic listens to all inputs by default.

### FL Studio
**Options → MIDI settings**, enable `VoxMIDI Out` (or loopMIDI) in the *Input* list, and set its port number to match the channel you want to play.

### Bitwig / REAPER / Cubase / Studio One
Enable `VoxMIDI Out` as a MIDI input device in the preferences, then pick it as the input of an instrument track and arm it.

### Ardour / Linux (PipeWire or JACK)
The port appears as `VoxMIDI: Out` in the MIDI connections (Window → MIDI Connections in Ardour, or `qpwgraph` / `pw-link`). Connect it to your track's MIDI input.

> **Tip:** turn off *Hear practice synth* while playing into your DAW so you don't hear the sound twice.

## Building from source

You need [Rust](https://rustup.rs) (stable).

```sh
# Linux: install ALSA headers first
#   Fedora: sudo dnf install alsa-lib-devel
#   Debian/Ubuntu: sudo apt install libasound2-dev
cargo build --release
./target/release/voxmidi
```

Settings are saved to `profile.json` in `~/.config/voxmidi/` (Linux), `~/Library/Application Support/voxmidi/` (macOS) or `%APPDATA%\voxmidi\` (Windows).

## Inspiration

VoxMIDI is an independent, open-source project inspired by voice-to-MIDI tools like Vochlea's Dubler. It isn't affiliated with or endorsed by Vochlea and doesn't use any of their code. It rebuilds the same ideas with well-known open methods, so results will differ from the original.

## License

MIT
