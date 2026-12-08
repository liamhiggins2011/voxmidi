# VoxMIDI

**Turn your voice into MIDI.** Sing a melody and it plays your synth. Beatbox and it plays your drum rack. Shape vowels and it moves your filters.

VoxMIDI comes as a **plugin** (VST3 + CLAP) you drop on a track, and as a **standalone app**. Either way it listens to your voice and sends MIDI to **any DAW**: Ableton Live, Logic, FL Studio, Bitwig, REAPER, Ardour, Cubase, Studio One, and anything else that takes MIDI input. It runs on Windows, macOS and Linux.

![VoxMIDI](shots/easy.png)

## What it does

| | |
|---|---|
| **Pitch → notes** | Sing and get notes, snapped to the key and scale you choose. Adjustable stickiness, octave shift, optional pitch bend (full or "smart"), and chord mode. |
| **Beatbox → drums** | Train 8 pads (kick, snare, hats, clap, tom, rim, crash) on *your* sounds with a few takes each. Hits go out as GM drum notes on channel 10. |
| **Expression → CC** | Loudness → CC 11, brightness → CC 74, and three trainable vowels ("Ooh", "Aah", "Eee") → CC 20/21/22. You can map them to anything. |
| **Practice synth** | A built-in synth and drum kit so you can hear what you're doing without a DAW. |
| **Record & replay** | Capture a take and audition it through the analysis again. |
| **Smart beatbox matching** | Learns which features tell *your* sounds apart, and looks at how each sound changes over time, so it can tell a closed hat from an open one and a kick from a tom. |
| **Quick setup** | One button: finds which input your mic is on, learns the room noise, then teaches kick, snare and hat (4 takes each). |
| **Presets** | Bass line, Lead melody, Beatbox kit, Chord pads. |
| **DSP Lab** | Shows how it works under the hood: YIN pitch tracking, spectral-flux onsets, nearest-neighbour sound matching. |

Defaults: melody on **channel 1**, drums on **channel 10**. You can change both.

## Plugin (VST3 / CLAP)

The easiest way to use VoxMIDI: no separate app, no MIDI routing, and everything (including your trained sounds) is saved in your project.

1. Download `voxmidi-plugin-<your system>.zip` from [Releases](https://github.com/liamhiggins2011/voxmidi/releases) and copy the files into your plugin folder:
   - **Windows:** `VoxMIDI.vst3` → `C:\Program Files\Common Files\VST3\`, `VoxMIDI.clap` → `C:\Program Files\Common Files\CLAP\`
   - **macOS:** `VoxMIDI.vst3` → `~/Library/Audio/Plug-Ins/VST3/`, `VoxMIDI.clap` → `~/Library/Audio/Plug-Ins/CLAP/`. If macOS blocks it, run `xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/VoxMIDI.vst3`.
   - **Linux:** `~/.vst3/` and `~/.clap/`
2. Rescan plugins in your DAW. VoxMIDI shows up as an **instrument**.
3. Give it your voice, either way:
   - **Simplest:** put VoxMIDI on the track your mic is recording into (it listens to that track's audio), or
   - **Instrument track + sidechain:** load VoxMIDI on a MIDI/instrument track and send your vocal track to its **sidechain** input. *Listen to* is on **Auto**, so it uses the sidechain whenever there's sound on it.
4. Sing or beatbox. Its built-in synth plays straight away. To play your own instruments instead, route the plugin's MIDI output to them and turn **Synth** off:
   - **Ableton Live:** on another MIDI track set *MIDI From* → the VoxMIDI track → *VoxMIDI*.
   - **Bitwig:** use a *Note Receiver* on the other track. **REAPER:** a MIDI send from the VoxMIDI track. **Ardour:** connect the track's MIDI out.
5. In the plugin: click a pad to teach it (4 takes), or **Quick teach** for kick, snare and hat. **Quantize** locks drum hits to your DAW's grid while it plays. **Test** sends a few notes so you can check the routing.

AU (for Logic and GarageBand) isn't available yet: in Logic, use the standalone app below.

## Download the standalone app

Grab the latest build from [**Releases**](https://github.com/liamhiggins2011/voxmidi/releases):

- **Windows**: `voxmidi-windows-x86_64.zip`. Unzip and run `voxmidi.exe`.
- **macOS** (Apple Silicon + Intel): `voxmidi-macos-universal.zip`. Unzip and move `VoxMIDI.app` to Applications. The first time, **right-click → Open** (the app isn't notarized), then allow microphone access.
- **Linux**: `voxmidi-linux-x86_64.tar.gz`. Extract and run `./voxmidi`.

## Connecting to your DAW

VoxMIDI shows up as a MIDI input called **`VoxMIDI Out`**.

- **macOS & Linux:** the port is created automatically. Nothing to install. On Linux, VoxMIDI also remembers what you connected it to and reconnects by itself when it or your DAW restarts.
- **Windows:** Windows can't create virtual MIDI ports on its own, so you need a free loopback cable:
  1. Install [loopMIDI](https://www.tobias-erichsen.de/software/loopmidi.html) and click **+** to make a port (name it `VoxMIDI` if you like).
  2. Start VoxMIDI. It picks a loopMIDI port automatically, or you can choose one from the **MIDI OUT** menu.
  3. In your DAW, use the loopMIDI port as the input.

  If you're on Windows 11 with Windows MIDI Services, its built-in *loopback* endpoints work too.

**Setting up your mic:** click **Quick setup (30 s)** on the Play tab, or **Find my mic** at the top: sing for three seconds and VoxMIDI picks the device and input you're on. **Test** sends a few notes and drum hits so you can check your DAW is receiving.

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

# the plugin (VST3 + CLAP land in target/bundled/)
# Linux also needs: libx11-xcb, libxcb-icccm4, libxcb-dri2-0 and libGL headers
cargo xtask bundle voxmidi_plugin --release
```

Settings are saved to `profile.json` in `~/.config/voxmidi/` (Linux), `~/Library/Application Support/voxmidi/` (macOS) or `%APPDATA%\voxmidi\` (Windows).

## Inspiration

VoxMIDI is an independent, open-source project inspired by voice-to-MIDI tools like Vochlea's Dubler. It isn't affiliated with or endorsed by Vochlea and doesn't use any of their code. It rebuilds the same ideas with well-known open methods, so results will differ from the original.

## License

MIT
