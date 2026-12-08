use crate::dsp::{self, note_name, scale_mask, Settings, Viz, BANDS, CHORDS, NOTE_NAMES, SCALES, SOUNDS};
use crate::engine::{list_inputs, list_ports, Engine, PortChoice};
use crate::recorder::{self, Hear, RecState};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Ui};
use std::time::Instant;

pub const BG: Color32 = Color32::from_rgb(18, 17, 27);
pub const PANEL: Color32 = Color32::from_rgb(28, 26, 41);
pub const PANEL2: Color32 = Color32::from_rgb(36, 33, 52);
pub const VIOLET: Color32 = Color32::from_rgb(139, 92, 246);
pub const TEAL: Color32 = Color32::from_rgb(45, 212, 191);
pub const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const PINK: Color32 = Color32::from_rgb(236, 72, 153);
pub const DIM: Color32 = Color32::from_rgb(140, 134, 165);
pub const GRID: Color32 = Color32::from_rgb(48, 44, 68);

const VOWEL_COLORS: [Color32; 3] = [Color32::from_rgb(56, 189, 248), Color32::from_rgb(251, 146, 60), Color32::from_rgb(163, 230, 53)];

const SLOT_COLORS: [Color32; 8] = [
    Color32::from_rgb(245, 158, 11),
    Color32::from_rgb(236, 72, 153),
    Color32::from_rgb(45, 212, 191),
    Color32::from_rgb(56, 189, 248),
    Color32::from_rgb(163, 230, 53),
    Color32::from_rgb(251, 113, 133),
    Color32::from_rgb(192, 132, 252),
    Color32::from_rgb(250, 204, 21),
];

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Play,
    Pitch,
    Triggers,
    Expression,
    Lab,
}

enum Act {
    Train(usize, usize),
    FindMic,
    TestMidi,
    QuickSetup,
    StopTrain,
    Clear(usize),
    ClearAll,
    Panic,
    Port(PortChoice),
    Calibrate,
    TeachAll,
    TeachStop,
    CaptureVowel(usize),
    ClearVowel(usize),
    Record,
    Stop,
    Play,
    SetHear(Hear),
    SaveTake,
}

pub struct App {
    engine: Engine,
    tab: Tab,
    ports: Vec<String>,
    ports_at: Instant,
    saved: String,
    save_at: Instant,
    persist: bool,
    inputs: Vec<(String, String)>,
    teach: Vec<usize>,
    calib: Option<(Instant, f32)>,
    heard_at: Option<Instant>,
    rec_msg: String,
    scan: Option<crate::engine::ChannelScan>,
    quick: Quick,
    setup_msg: String,
    teach_takes: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Quick {
    Off,
    Mic,
    Quiet,
    Teach,
}

const SCAN_SECS: f32 = 3.5;
const QUICK_TAKES: usize = 4;

fn profile_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(std::path::PathBuf::from))
        .or_else(|| {
            let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
            Some(if cfg!(target_os = "macos") { home.join("Library/Application Support") } else { home.join(".config") })
        })?;
    Some(base.join("voxmidi").join("profile.json"))
}

impl App {
    pub fn new(check: bool) -> App {
        let mut s: Settings = if check {
            Settings::default()
        } else {
            profile_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
        };
        if s.slots.len() != 8 {
            s.slots = Settings::default().slots;
        }
        if s.vowels.len() != 3 {
            s.vowels = dsp::default_vowels();
        }
        dsp::migrate(&mut s);
        let engine = Engine::new(s, !check);
        let mut app = App { engine, tab: Tab::Play, ports: list_ports(), ports_at: Instant::now(), saved: String::new(), save_at: Instant::now(), persist: !check, inputs: if check { vec![] } else { list_inputs() }, teach: vec![], calib: None, heard_at: None, rec_msg: String::new(), scan: None, quick: Quick::Off, setup_msg: String::new(), teach_takes: 10 };
        if let Ok(t) = std::env::var("VOXMIDI_TAB") {
            app.tab = match t.as_str() {
                "pitch" => Tab::Pitch,
                "triggers" => Tab::Triggers,
                "expression" => Tab::Expression,
                "lab" => Tab::Lab,
                _ => Tab::Play,
            };
        }
        app.saved = app.json();
        app
    }

    fn json(&self) -> String {
        serde_json::to_string_pretty(&self.engine.shared.lock().unwrap().settings).unwrap_or_default()
    }

    pub fn save(&mut self, force: bool) {
        if !self.persist || (!force && self.save_at.elapsed().as_secs() < 3) {
            return;
        }
        self.save_at = Instant::now();
        let j = self.json();
        if j == self.saved {
            return;
        }
        if let Some(p) = profile_path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, &j).and_then(|_| std::fs::rename(&tmp, &p)).is_ok() {
                self.saved = j;
            }
        }
    }

    fn restart(&mut self) {
        let (s, port) = {
            let g = self.engine.shared.lock().unwrap();
            (g.settings.clone(), g.port.clone())
        };
        self.engine = Engine::new(s, self.persist);
        self.engine.shared.lock().unwrap().port = port;
        self.heard_at = None;
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Calibrate => {
                self.calib = Some((Instant::now(), -100.0));
                return;
            }
            Act::FindMic => {
                self.scan = crate::engine::ChannelScan::start(None);
                self.inputs = list_inputs();
                self.setup_msg = if self.scan.is_some() { String::new() } else { "Couldn't open that input to look for the mic".into() };
                if self.scan.is_none() {
                    self.quick = Quick::Off;
                }
                return;
            }
            Act::TestMidi => {
                self.engine.test_midi();
                return;
            }
            Act::QuickSetup => {
                self.quick = Quick::Mic;
                self.act(Act::FindMic);
                return;
            }
            Act::TeachAll => {
                let q: Vec<usize> = {
                    let g = self.engine.shared.lock().unwrap();
                    let n = if self.quick == Quick::Teach { 3 } else { 4 };
                    let q: Vec<usize> = (0..n).filter(|&i| g.settings.slots[i].examples.is_empty()).collect();
                    if q.is_empty() {
                        (0..n).collect()
                    } else {
                        q
                    }
                };
                self.teach_takes = if self.quick == Quick::Teach { QUICK_TAKES } else { 10 };
                self.teach = q;
                return;
            }
            Act::Record => {
                self.engine.start_recording();
                self.rec_msg.clear();
                return;
            }
            Act::Stop => {
                self.engine.stop();
                return;
            }
            Act::Play => {
                self.engine.play();
                return;
            }
            Act::SetHear(h) => {
                self.engine.shared.lock().unwrap().hear = h;
                return;
            }
            Act::SaveTake => {
                let g = self.engine.shared.lock().unwrap();
                self.rec_msg = match recorder::next_take_base() {
                    Ok(base) => {
                        let wav = base.with_extension("wav");
                        let mid = base.with_extension("mid");
                        match recorder::save_wav(&g.take, &wav).and_then(|_| std::fs::write(&mid, recorder::midi_file_bytes(&g.take)).map_err(|e| e.to_string())) {
                            Ok(_) => format!("Saved {} (voice) and {} (MIDI) in {}", file_name(&wav), file_name(&mid), base.parent().map(|p| p.display().to_string()).unwrap_or_default()),
                            Err(e) => format!("Couldn't save: {e}"),
                        }
                    }
                    Err(e) => format!("Couldn't save: {e}"),
                };
                return;
            }
            Act::TeachStop => {
                self.teach.clear();
                self.engine.shared.lock().unwrap().training = None;
                return;
            }
            _ => {}
        }
        let mut g = self.engine.shared.lock().unwrap();
        match a {
            Act::Train(i, n) => g.training = Some((i, n)),
            Act::CaptureVowel(l) => g.vowel_capture = Some(l),
            Act::ClearVowel(l) => g.settings.vowels[l].template.clear(),
            Act::StopTrain => g.training = None,
            Act::Clear(i) => g.settings.slots[i].examples.clear(),
            Act::ClearAll => g.settings.slots.iter_mut().for_each(|s| s.examples.clear()),
            Act::Panic => g.panic = true,
            Act::Port(p) => g.port = p,
            _ => {}
        }
    }

    /// Whether something is happening that needs smooth, fast redraws.
    pub fn busy(&self) -> bool {
        let g = self.engine.shared.lock().unwrap();
        g.viz.level_db > g.settings.gate_db - 6.0 || g.rec != RecState::Idle || g.training.is_some() || g.vowel_capture.is_some()
    }

    pub fn draw(&mut self, ctx: &egui::Context) {
        if self.ports_at.elapsed().as_secs() > 5 && self.persist {
            self.ports = list_ports();
            self.ports_at = Instant::now();
        }
        let (mut s, mut viz, training, port, midi_status, input_name, sent) = {
            let g = self.engine.shared.lock().unwrap();
            (g.settings.clone(), g.viz.clone(), g.training, g.port.clone(), g.midi_status.clone(), g.input_name.clone(), g.midi_sent)
        };
        let (in_chans, vowel_capture) = {
            let g = self.engine.shared.lock().unwrap();
            (g.input_channels, g.vowel_capture)
        };
        if viz.sr <= 0.0 {
            // nothing heard yet
            viz.level_db = -100.0;
            viz.midi_f = f32::NAN;
        }
        let before = s.clone();
        let mut acts = vec![];
        if viz.level_db > s.gate_db + 3.0 {
            self.heard_at = Some(Instant::now());
        }
        let heard = self.heard_at.map(|t| t.elapsed().as_secs_f32() < 4.0).unwrap_or(false);
        let mut calib_left = None;
        if let Some((t, mx)) = self.calib {
            let mx = mx.max(viz.level_db);
            if t.elapsed().as_secs_f32() >= 2.5 {
                s.gate_db = (mx + 8.0).clamp(-70.0, -15.0);
                self.calib = None;
            } else {
                self.calib = Some((t, mx));
                calib_left = Some(2.5 - t.elapsed().as_secs_f32());
                ctx.request_repaint();
            }
        }
        if training.is_none() && !self.teach.is_empty() {
            let i = self.teach.remove(0);
            acts.push(Act::Train(i, self.teach_takes));
        }
        // ---- mic finder + quick setup
        let mut scan_left = None;
        if let Some(sc) = &self.scan {
            let t = sc.started.elapsed().as_secs_f32();
            if t >= SCAN_SECS {
                match sc.best() {
                    Some((key, name, c, db)) => {
                        s.input_device = key;
                        s.input_channel = c;
                        self.setup_msg = format!("Found your mic: {name}, input {c} ({db:.0} dB)");
                        if self.quick == Quick::Mic {
                            self.quick = Quick::Quiet;
                            acts.push(Act::Calibrate);
                        }
                    }
                    None => {
                        self.setup_msg = "Didn't hear anything. Turn up the gain knob on your interface, or pick another device at the top.".into();
                        self.quick = Quick::Off;
                    }
                }
                self.scan = None;
            } else {
                scan_left = Some(SCAN_SECS - t);
                ctx.request_repaint();
            }
        }
        if self.quick == Quick::Quiet && self.calib.is_none() && !acts.iter().any(|a| matches!(a, Act::Calibrate)) {
            self.quick = Quick::Teach;
            acts.push(Act::TeachAll);
        } else if self.quick == Quick::Teach && self.teach.is_empty() && training.is_none() && !acts.iter().any(|a| matches!(a, Act::TeachAll | Act::Train(..))) {
            self.quick = Quick::Off;
            self.teach_takes = 10;
            self.setup_msg = "All set! Sing or beatbox, and your music app gets the notes.".into();
        }
        let gs = GuideState { scan_left, msg: self.setup_msg.clone(), quick: self.quick != Quick::Off };
        let teaching_more = self.teach.len();

        egui::TopBottomPanel::top("top").frame(egui::Frame::default().fill(PANEL).inner_margin(egui::Margin::symmetric(16, 10))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                logo(ui);
                ui.add_space(18.0);
                ui.label(RichText::new("INPUT").small().color(DIM));
                let dev_label = match &s.input_device {
                    None => format!("Default ({input_name})"),
                    Some(k) => self.inputs.iter().find(|(kk, _)| kk == k).map(|(_, l)| l.clone()).unwrap_or_else(|| input_name.clone()),
                };
                egui::ComboBox::from_id_salt("indev")
                    .selected_text(dev_label)
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut s.input_device, None, "Default microphone");
                        for (k, l) in &self.inputs {
                            ui.selectable_value(&mut s.input_device, Some(k.clone()), l);
                        }
                    })
                    .response
                    .on_hover_text("Which microphone or audio interface to listen to");
                if ui.small_button("Find my mic").on_hover_text("Sing for 3 seconds: it listens to every input and picks the one you're on").clicked() {
                    acts.push(Act::FindMic);
                }
                if in_chans > 1 {
                    let ch_label = if s.input_channel == 0 { "All mixed".to_string() } else { format!("Input {}", s.input_channel) };
                    egui::ComboBox::from_id_salt("inch")
                        .selected_text(ch_label)
                        .width(90.0)
                        .show_ui(ui, |ui| {
                            for c in 1..=in_chans {
                                ui.selectable_value(&mut s.input_channel, c, format!("Input {c}"));
                            }
                            ui.selectable_value(&mut s.input_channel, 0, "All mixed");
                        })
                        .response
                        .on_hover_text("Which input of your interface the mic is plugged into");
                }
                level_meter(ui, viz.level_db, s.gate_db);
                ui.label(RichText::new("gain").small().color(DIM));
                ui.add(egui::Slider::new(&mut s.gain_db, -12.0..=24.0).suffix(" dB").show_value(false));
                ui.add_space(12.0);
                ui.label(RichText::new("MIDI OUT").small().color(DIM));
                let label = match &port {
                    PortChoice::Off => "Off".to_string(),
                    PortChoice::Virtual => "VoxMIDI Out (virtual)".to_string(),
                    PortChoice::Port(n) => n.clone(),
                };
                egui::ComboBox::from_id_salt("port").selected_text(label).width(160.0).show_ui(ui, |ui| {
                    if ui.selectable_label(port == PortChoice::Off, "Off").clicked() {
                        acts.push(Act::Port(PortChoice::Off));
                    }
                    if cfg!(unix) && ui.selectable_label(port == PortChoice::Virtual, "VoxMIDI Out (virtual)").clicked() {
                        acts.push(Act::Port(PortChoice::Virtual));
                    }
                    for p in &self.ports {
                        if ui.selectable_label(port == PortChoice::Port(p.clone()), p).clicked() {
                            acts.push(Act::Port(PortChoice::Port(p.clone())));
                        }
                    }
                });
                if ui.button("Test").on_hover_text("Send a few notes and drum hits so you can check your music app hears VoxMIDI").clicked() {
                    acts.push(Act::TestMidi);
                }
                if ui.button("Panic").on_hover_text("Silence every note").clicked() {
                    acts.push(Act::Panic);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().slider_width = 70.0;
                    ui.add(egui::Slider::new(&mut s.monitor_vol, 0.0..=1.0).show_value(false));
                    ui.checkbox(&mut s.monitor, "Synth").on_hover_text("Hear the built-in practice synth. Turn off when playing into your music app.");
                });
            });
        });

        egui::TopBottomPanel::top("recbar")
            .frame(egui::Frame::default().fill(Color32::from_rgb(23, 21, 34)).inner_margin(egui::Margin::symmetric(16, 8)))
            .show(ctx, |ui| recorder_strip(ui, &self.engine, &self.rec_msg, &mut acts));

        egui::TopBottomPanel::bottom("status").frame(egui::Frame::default().fill(PANEL).inner_margin(egui::Margin::symmetric(16, 6))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let src = input_name.clone();
                ui.label(RichText::new(format!("listening to {src}")).small().color(TEAL));
                ui.separator();
                ui.label(RichText::new(&midi_status).small().color(DIM));
                ui.separator();
                ui.label(RichText::new(format!("{} MIDI messages", sent)).small().color(DIM));
                ui.separator();
                ui.label(RichText::new(format!("analysis delay ≈ {:.0} ms  ·  {:.0} Hz", viz.latency_ms, viz.sr)).small().color(DIM));
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::default().fill(BG).inner_margin(egui::Margin::same(16))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (t, name) in [(Tab::Play, "Play"), (Tab::Pitch, "Pitch & Key"), (Tab::Triggers, "Beatbox Triggers"), (Tab::Expression, "Expression"), (Tab::Lab, "DSP Lab — how it works")] {
                    let on = self.tab == t;
                    let b = egui::Button::new(RichText::new(name).size(15.0).color(if on { Color32::WHITE } else { DIM }))
                        .fill(if on { VIOLET } else { PANEL })
                        .corner_radius(CornerRadius::same(16))
                        .min_size(vec2(0.0, 32.0));
                    if ui.add(b).clicked() {
                        self.tab = t;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut s.cc_on, "Expression");
                    ui.toggle_value(&mut s.triggers_on, "Triggers");
                    ui.toggle_value(&mut s.pitch_on, "Pitch");
                    ui.label(RichText::new("ON:").small().color(DIM));
                });
            });
            ui.add_space(10.0);
            if let Some((i, left)) = training {
                teach_banner(ui, &s, i, left, teaching_more, &mut acts);
                ui.add_space(10.0);
            }
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| match self.tab {
                Tab::Play => {
                    if s.show_guide {
                        guide(ui, &mut s, heard, calib_left, &gs, &midi_status, &mut acts);
                        ui.add_space(10.0);
                    }
                    play_tab(ui, &mut s, &viz, training)
                }
                Tab::Pitch => pitch_tab(ui, &mut s, &viz),
                Tab::Triggers => triggers_tab(ui, &mut s, &viz, training, &mut acts),
                Tab::Expression => expression_tab(ui, &mut s, &viz, vowel_capture, &mut acts),
                Tab::Lab => lab_tab(ui, &s, &viz),
            });
        });

        self.engine.shared.lock().unwrap().lab_open = self.tab == Tab::Lab;
        let restart = s.input_device != before.input_device || s.input_channel != before.input_channel;
        if s.key != before.key || s.scale != before.scale {
            s.notes = scale_mask(s.key, s.scale);
        }
        {
            let mut g = self.engine.shared.lock().unwrap();
            // trained examples belong to the engine; keep its copy
            let ex: Vec<_> = g.settings.slots.iter().map(|x| x.examples.clone()).collect();
            let vt: Vec<_> = g.settings.vowels.iter().map(|x| x.template.clone()).collect();
            let links = std::mem::take(&mut g.settings.midi_links);
            g.settings = s;
            g.settings.midi_links = links;
            for (sl, e) in g.settings.slots.iter_mut().zip(ex) {
                sl.examples = e;
            }
            for (lane, t) in g.settings.vowels.iter_mut().zip(vt) {
                lane.template = t;
            }
        }
        for a in acts {
            self.act(a);
        }
        if restart {
            self.restart();
        }
    }
}

// ------------------------------------------------------------------ helpers

fn logo(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
    let p = ui.painter();
    p.circle_filled(r.center(), 15.0, VIOLET);
    for (i, h) in [6.0, 12.0, 18.0, 10.0, 5.0].iter().enumerate() {
        let x = r.left() + 7.0 + i as f32 * 4.0;
        p.line_segment([pos2(x, r.center().y - h / 2.0), pos2(x, r.center().y + h / 2.0)], Stroke::new(2.0, Color32::WHITE));
    }
    ui.label(RichText::new("VoxMIDI").size(20.0).strong().color(Color32::WHITE));
}

fn level_meter(ui: &mut Ui, db: f32, gate: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(130.0, 12.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 6.0, PANEL2);
    let f = |d: f32| ((d + 70.0) / 70.0).clamp(0.0, 1.0);
    let w = r.width() * f(db);
    let col = if db > -3.0 { PINK } else if db > gate { TEAL } else { DIM };
    p.rect_filled(Rect::from_min_size(r.min, vec2(w, r.height())), 6.0, col);
    let gx = r.left() + r.width() * f(gate);
    p.line_segment([pos2(gx, r.top() - 2.0), pos2(gx, r.bottom() + 2.0)], Stroke::new(2.0, AMBER));
}

fn card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::default()
        .fill(PANEL)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            if !title.is_empty() {
                ui.label(RichText::new(title.to_uppercase()).small().strong().color(DIM));
                ui.add_space(4.0);
            }
            add(ui)
        })
        .inner
}

fn bar(ui: &mut Ui, w: f32, v: f32, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 10.0), Sense::hover());
    ui.painter().rect_filled(r, 5.0, PANEL2);
    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * v.clamp(0.0, 1.0), r.height())), 5.0, col);
}

fn explain(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(Color32::from_rgb(196, 190, 220)));
}

// ------------------------------------------------------------------ Recorder

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn clock(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}

fn recorder_strip(ui: &mut Ui, engine: &Engine, msg: &str, acts: &mut Vec<Act>) {
    let (state, pos, len, hear, n_notes, bins) = {
        let g = engine.shared.lock().unwrap();
        let peaks = &g.take.peaks;
        let nb = 240;
        let mut bins = vec![0.0f32; if peaks.is_empty() { 0 } else { nb }];
        if !peaks.is_empty() {
            let per = (peaks.len() as f32 / nb as f32).max(1.0);
            for (i, b) in bins.iter_mut().enumerate() {
                let s = (i as f32 * per) as usize;
                let e = (((i + 1) as f32 * per) as usize).min(peaks.len());
                *b = peaks.get(s..e.max(s)).map(|p| p.iter().fold(0.0f32, |m, x| m.max(*x))).unwrap_or(0.0);
            }
        }
        let notes = g.take.events.iter().filter(|e| matches!(&e.1, dsp::Out::Midi(m) if m[0] & 0xF0 == 0x90 && m[2] > 0)).count();
        (g.rec, g.play_pos, g.take.seconds(), g.hear, notes, bins)
    };
    let has = len > 0.05;
    ui.horizontal(|ui| {
        ui.label(RichText::new("TAKE").small().strong().color(DIM));
        match state {
            RecState::Recording => {
                let pulse = (ui.input(|i| i.time) * 4.0).sin() as f32 * 0.5 + 0.5;
                if ui.add(egui::Button::new(RichText::new("Stop recording").color(Color32::WHITE)).fill(lerp(PINK, Color32::from_rgb(150, 30, 80), pulse))).clicked() {
                    acts.push(Act::Stop);
                }
                ui.ctx().request_repaint();
            }
            RecState::Playing => {
                if ui.add(egui::Button::new("Stop").fill(PANEL2)).clicked() {
                    acts.push(Act::Stop);
                }
                ui.ctx().request_repaint();
            }
            RecState::Idle => {
                if ui.add(egui::Button::new(RichText::new("Record").color(Color32::WHITE)).fill(Color32::from_rgb(150, 30, 80))).on_hover_text("Capture your voice and everything it plays (shortcut: R)").clicked() {
                    acts.push(Act::Record);
                }
                if ui.add_enabled(has, egui::Button::new("Play back").fill(PANEL2)).on_hover_text("Shortcut: Space").clicked() {
                    acts.push(Act::Play);
                }
            }
        }
        let shown = if state == RecState::Playing { pos } else { len };
        ui.label(RichText::new(clock(shown)).monospace().color(if state == RecState::Recording { PINK } else { Color32::WHITE }));
        // waveform
        let (r, _) = ui.allocate_exact_size(vec2(300.0, 26.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, 5.0, PANEL2);
        if !bins.is_empty() {
            let bw = r.width() / bins.len() as f32;
            let mx = bins.iter().fold(0.05f32, |m, x| m.max(*x));
            for (i, b) in bins.iter().enumerate() {
                let h = (b / mx).sqrt() * (r.height() - 4.0) * 0.5;
                let x = r.left() + (i as f32 + 0.5) * bw;
                p.line_segment([pos2(x, r.center().y - h), pos2(x, r.center().y + h)], Stroke::new(bw.max(1.0), if state == RecState::Recording { PINK } else { TEAL }));
            }
            if state == RecState::Playing && len > 0.0 {
                let x = r.left() + (pos / len).clamp(0.0, 1.0) as f32 * r.width();
                p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(2.0, Color32::WHITE));
            }
        } else {
            p.text(r.center(), Align2::CENTER_CENTER, "nothing recorded yet", FontId::proportional(10.5), DIM);
        }
        ui.label(RichText::new("hear").small().color(DIM));
        for (h, name) in [(Hear::Voice, "Voice"), (Hear::Notes, "Notes & drums"), (Hear::Both, "Both")] {
            if ui.selectable_label(hear == h, name).on_hover_text(match h {
                Hear::Voice => "Just your recorded voice",
                Hear::Notes => "What your voice played: the practice synth and MIDI out (your music app hears it too)",
                Hear::Both => "Your voice together with what it played",
            }).clicked() {
                acts.push(Act::SetHear(h));
            }
        }
        if ui.add_enabled(has && state == RecState::Idle, egui::Button::new("Save")).on_hover_text("Saves the voice as a WAV file and the notes as a MIDI file you can drag into your music app").clicked() {
            acts.push(Act::SaveTake);
        }
        if !msg.is_empty() {
            ui.label(RichText::new(msg).small().color(if msg.starts_with("Saved") { TEAL } else { AMBER }));
        } else if has {
            ui.label(RichText::new(format!("{n_notes} notes and hits captured")).small().color(DIM));
        }
    });
    // keyboard shortcuts
    if !ui.ctx().wants_keyboard_input() && ui.ctx().memory(|m| m.focused().is_none()) {
        let (r, space) = ui.input(|i| (i.key_pressed(egui::Key::R), i.key_pressed(egui::Key::Space)));
        if r {
            acts.push(if state == RecState::Recording { Act::Stop } else { Act::Record });
        }
        if space {
            acts.push(if state == RecState::Idle { Act::Play } else { Act::Stop });
        }
    }
}

// ------------------------------------------------------------------ Getting started

const HINTS: [&str; 8] = [
    "say \"b\" or \"boom\"",
    "say \"psh\" or \"k\"",
    "say \"ts\" or \"t\"",
    "say a long \"tsss\"",
    "say \"kh\"",
    "say \"dum\"",
    "say \"tk\"",
    "say \"chhh\"",
];

fn step(ui: &mut Ui, n: usize, title: &str, done: bool, w: f32, body: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.set_width(w);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 12.0, if done { TEAL } else { VIOLET });
            let mark = if done { "OK".to_string() } else { n.to_string() };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, mark, FontId::proportional(if done { 10.0 } else { 13.0 }), BG);
            ui.label(RichText::new(title).strong().color(Color32::WHITE));
        });
        body(ui);
    });
}

fn mode_button(ui: &mut Ui, label: &str, p: bool, t: bool, s: &mut Settings) {
    let on = s.pitch_on == p && s.triggers_on == t;
    if ui.add(egui::Button::new(label).fill(if on { VIOLET } else { PANEL2 })).clicked() {
        s.pitch_on = p;
        s.triggers_on = t;
    }
}

struct GuideState {
    scan_left: Option<f32>,
    msg: String,
    quick: bool,
}

fn guide(ui: &mut Ui, s: &mut Settings, heard: bool, calib_left: Option<f32>, gs: &GuideState, midi_status: &str, acts: &mut Vec<Act>) {
    egui::Frame::default()
        .fill(Color32::from_rgb(34, 30, 56))
        .stroke(Stroke::new(1.0, Color32::from_rgb(70, 60, 110)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("GETTING STARTED").small().strong().color(VIOLET));
                ui.add_space(10.0);
                let qb = egui::Button::new(RichText::new("⚡ Quick setup (30 s)").strong().color(Color32::WHITE)).fill(VIOLET).corner_radius(CornerRadius::same(10));
                if ui.add_enabled(!gs.quick, qb).on_hover_text("Finds your mic, learns the room noise, then teaches kick, snare and hat with 4 takes each").clicked() {
                    acts.push(Act::QuickSetup);
                }
                if !gs.msg.is_empty() {
                    ui.label(RichText::new(&gs.msg).small().color(if gs.msg.starts_with("Didn't") || gs.msg.starts_with("Couldn't") { AMBER } else { TEAL }));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Hide this guide").clicked() {
                        s.show_guide = false;
                    }
                });
            });
            let w = (ui.available_width() - 3.0 * 18.0) / 4.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                step(ui, 1, "Check your mic", heard, w, |ui| {
                    if let Some(left) = gs.scan_left {
                        ui.label(RichText::new(format!("Sing or talk now... {:.0}", left.ceil())).color(AMBER));
                    } else if let Some(left) = calib_left {
                        ui.label(RichText::new(format!("Stay quiet... {:.0}", left.ceil())).color(AMBER));
                    } else if heard {
                        ui.label(RichText::new("Hearing you. The meter at the top moves when you make a sound.").small().color(DIM));
                    } else {
                        ui.label(RichText::new("Make a sound. If the meter at the top doesn't move, pick another microphone or input there.").small().color(DIM));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Find my mic").on_hover_text("Sing for 3 seconds: it listens to every input of your interface and picks the one you're on").clicked() {
                            acts.push(Act::FindMic);
                        }
                        if ui.button("Ignore background noise").on_hover_text("Listens to the room for 2 seconds, then ignores anything that quiet").clicked() {
                            acts.push(Act::Calibrate);
                        }
                    });
                });
                step(ui, 2, "What will you do?", false, w, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        mode_button(ui, "Sing melodies", true, false, s);
                        mode_button(ui, "Beatbox drums", false, true, s);
                        mode_button(ui, "Both", true, true, s);
                    });
                    ui.label(RichText::new("Pick one to avoid stray drum hits while singing, or stray notes while beatboxing.").small().color(DIM));
                    ui.label(RichText::new("Or start from a preset:").small().color(DIM));
                    ui.horizontal_wrapped(|ui| {
                        for (i, (name, hint)) in dsp::PRESETS.iter().enumerate() {
                            if ui.small_button(*name).on_hover_text(*hint).clicked() {
                                dsp::apply_preset(s, i);
                            }
                        }
                    });
                });
                let trained = s.slots.iter().filter(|x| !x.examples.is_empty()).count();
                step(ui, 3, "Teach your drum sounds", trained >= 2, w, |ui| {
                    ui.label(RichText::new(format!("{trained} of 8 pads know your sounds. It walks you through kick, snare and hats.")).small().color(DIM));
                    if ui.button("Teach my sounds").clicked() {
                        acts.push(Act::TeachAll);
                    }
                });
                let connected = ["sending", "reconnected", "test sent"].iter().any(|p| midi_status.starts_with(p));
                step(ui, 4, "Play into your music app", connected, w, |ui| {
                    ui.label(
                        RichText::new("In your music app, turn on the MIDI input \"VoxMIDI Out\" and arm a track with an instrument. Notes use channel 1, drums channel 10.")
                            .small()
                            .color(DIM),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Send test notes").on_hover_text("Plays C-E-G and kick, snare, hat into your music app").clicked() {
                            acts.push(Act::TestMidi);
                        }
                        ui.label(RichText::new(midi_status).small().color(if connected { TEAL } else { AMBER }));
                    });
                });
            });
        });
}

fn teach_banner(ui: &mut Ui, s: &Settings, i: usize, left: usize, more: usize, acts: &mut Vec<Act>) {
    egui::Frame::default()
        .fill(Color32::from_rgb(70, 24, 52))
        .stroke(Stroke::new(1.5, PINK))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                let pulse = (ui.input(|i| i.time) * 4.0).sin() as f32 * 0.5 + 0.5;
                ui.painter().circle_filled(r.center(), 5.0 + pulse * 2.0, PINK);
                ui.ctx().request_repaint();
                let name = &s.slots[i].name;
                ui.label(RichText::new(format!("Teaching {name}:")).size(20.0).strong().color(Color32::WHITE));
                let times = if left == 1 { "time" } else { "times" };
                ui.label(RichText::new(format!("make your {} sound ({}), {} more {}", name.to_lowercase(), HINTS[i], left, times)).size(18.0).color(Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Stop").clicked() {
                        acts.push(Act::TeachStop);
                    }
                    if more > 0 {
                        if ui.button("Skip this one").clicked() {
                            acts.push(Act::StopTrain);
                        }
                        ui.label(RichText::new(format!("then {more} more pad{}", if more == 1 { "" } else { "s" })).color(DIM));
                    }
                });
            });
            ui.label(RichText::new("Leave a short gap between takes. Each take lights up its pad.").small().color(Color32::from_rgb(230, 200, 220)));
        });
}

// ------------------------------------------------------------------ Play

fn play_tab(ui: &mut Ui, s: &mut Settings, v: &Viz, training: Option<(usize, usize)>) {
    let full = ui.available_width();
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(250.0);
            card(ui, "Now singing", |ui| {
                ui.set_min_height(268.0);
                ui.set_width(222.0);
                let (txt, col) = match v.note {
                    Some(n) if s.pitch_on => (note_name(n + s.octave * 12), Color32::WHITE),
                    _ => ("—".to_string(), DIM),
                };
                ui.label(RichText::new(txt).size(64.0).strong().color(col));
                if v.hz > 0.0 && !v.midi_f.is_nan() {
                    ui.label(RichText::new(format!("{:.1} Hz", v.hz)).size(18.0).color(TEAL));
                } else {
                    ui.label(RichText::new("waiting for a steady tone").color(DIM));
                }
                ui.add_space(6.0);
                let cents = match v.note {
                    Some(n) if !v.midi_f.is_nan() => (v.midi_f - n as f32) * 100.0,
                    _ => 0.0,
                };
                ui.label(RichText::new(format!("tuning {:+.0} cents", cents)).small().color(DIM));
                let (r, _) = ui.allocate_exact_size(vec2(220.0, 18.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(r, 9.0, PANEL2);
                p.line_segment([pos2(r.center().x, r.top()), pos2(r.center().x, r.bottom())], Stroke::new(1.0, DIM));
                let x = r.center().x + (cents / 50.0).clamp(-1.0, 1.0) * r.width() * 0.48;
                p.circle_filled(pos2(x, r.center().y), 7.0, if cents.abs() < 12.0 { TEAL } else { AMBER });
                ui.add_space(6.0);
                ui.label(RichText::new("pitch confidence").small().color(DIM));
                bar(ui, 220.0, v.conf, if v.conf >= s.confidence { TEAL } else { DIM });
                ui.add_space(6.0);
                ui.label(RichText::new(format!("Key {} {}", NOTE_NAMES[s.key], SCALES[s.scale].0)).color(VIOLET));
                if s.chord > 0 {
                    ui.label(RichText::new(format!("Chords: {}", CHORDS[s.chord])).small().color(DIM));
                }
                if !v.played.is_empty() {
                    let names: Vec<String> = v.played.iter().map(|&n| note_name(n)).collect();
                    ui.label(RichText::new(format!("sending {}", names.join(" "))).small().color(DIM));
                }
            });
        });
        let mid = (full - 250.0 - 330.0 - 24.0).max(300.0);
        ui.vertical(|ui| {
            ui.set_width(mid);
            card(ui, "Pitch trail", |ui| {
                pitch_trail(ui, vec2(mid - 28.0, 268.0), s, v);
            });
        });
        ui.vertical(|ui| {
            ui.set_width(320.0);
            card(ui, "Beatbox pads", |ui| {
                ui.set_min_height(268.0);
                pads(ui, s, v, training, 292.0);
                ui.label(RichText::new("Make a sound you trained — its pad lights up and a drum note is sent.").small().color(DIM));
            });
        });
    });
    ui.add_space(10.0);
    card(ui, "Keyboard", |ui| keyboard(ui, vec2(ui.available_width(), 86.0), s, v));
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 20.0) / 3.0;
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, &format!("Envelope to CC {}", s.env_cc), |ui| {
                ui.set_width(w - 28.0);
                bar(ui, w - 28.0, v.env, VIOLET);
                ui.label(RichText::new(format!("{}", (v.env * 127.0) as u8)).color(DIM));
            });
        });
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, "Vowels to CC", |ui| {
                ui.set_width(w - 28.0);
                for (i, lane) in s.vowels.iter().take(3).enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} ", lane.name)).small().color(DIM));
                        if lane.template.is_empty() {
                            ui.label(RichText::new("not set up (Expression tab)").small().color(Color32::from_rgb(110, 104, 135)));
                        } else {
                            bar(ui, w - 90.0, v.vowel[i], VOWEL_COLORS[i]);
                        }
                    });
                }
            });
        });
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, "Quick settings", |ui| {
                ui.set_width(w - 28.0);
                ui.horizontal(|ui| {
                    ui.label("Octave");
                    ui.add(egui::DragValue::new(&mut s.octave).range(-3..=3));
                    ui.label("Chords");
                    egui::ComboBox::from_id_salt("qchord").selected_text(CHORDS[s.chord]).show_ui(ui, |ui| {
                        for (i, c) in CHORDS.iter().enumerate() {
                            ui.selectable_value(&mut s.chord, i, *c);
                        }
                    });
                    ui.checkbox(&mut s.bend_on, "Bend");
                });
            });
        });
    });
}

fn pitch_trail(ui: &mut Ui, size: egui::Vec2, s: &Settings, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 8.0, Color32::from_rgb(20, 19, 31));
    let pts: Vec<f32> = v.trail.iter().filter_map(|t| if t.0.is_nan() { None } else { Some(t.0) }).collect();
    let (mut lo, mut hi) = (48.0f32, 72.0f32);
    if !pts.is_empty() {
        let mn = pts.iter().cloned().fold(f32::MAX, f32::min);
        let mx = pts.iter().cloned().fold(f32::MIN, f32::max);
        let c = ((mn + mx) / 2.0).round();
        let half = ((mx - mn) / 2.0 + 3.0).max(9.0);
        lo = c - half;
        hi = c + half;
    }
    let left = r.left() + 34.0;
    let y = |m: f32| r.bottom() - (m - lo) / (hi - lo) * r.height();
    for n in lo.ceil() as i32..=hi.floor() as i32 {
        let pc = n.rem_euclid(12) as usize;
        let yy = y(n as f32);
        if s.notes[pc] {
            p.rect_filled(Rect::from_x_y_ranges(left..=r.right(), (yy - 0.2 * r.height() / (hi - lo))..=(yy + 0.2 * r.height() / (hi - lo))), 0.0, Color32::from_rgba_unmultiplied(139, 92, 246, 18));
            p.text(pos2(r.left() + 4.0, yy), Align2::LEFT_CENTER, note_name(n), FontId::proportional(10.0), if pc == s.key { VIOLET } else { DIM });
        }
        p.line_segment([pos2(left, yy), pos2(r.right(), yy)], Stroke::new(if pc == s.key { 1.0 } else { 0.5 }, GRID));
    }
    let n = v.trail.len().max(1);
    let dx = (r.right() - left) / 360.0;
    let x0 = r.right() - n as f32 * dx;
    let mut prev: Option<(egui::Pos2, i32)> = None;
    for (i, (m, note)) in v.trail.iter().enumerate() {
        let x = x0 + i as f32 * dx;
        if let Some(nn) = note {
            let pt = pos2(x, y(*nn as f32));
            if let Some((pp, pn)) = prev {
                if pn == *nn {
                    p.line_segment([pp, pt], Stroke::new(6.0, Color32::from_rgba_unmultiplied(139, 92, 246, 150)));
                }
            }
            prev = Some((pt, *nn));
        } else {
            prev = None;
        }
        if !m.is_nan() {
            p.circle_filled(pos2(x, y(*m)), 1.8, TEAL);
        }
    }
    p.text(r.right_top() + vec2(-8.0, 8.0), Align2::RIGHT_TOP, "dots: your voice    bars: MIDI note", FontId::proportional(11.0), DIM);
}

fn keyboard(ui: &mut Ui, size: egui::Vec2, s: &mut Settings, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let (lo, hi) = (36, 96);
    let whites: Vec<i32> = (lo..=hi).filter(|n| ![1, 3, 6, 8, 10].contains(&(n % 12))).collect();
    let ww = r.width() / whites.len() as f32;
    let mut xs = std::collections::HashMap::new();
    for (i, &n) in whites.iter().enumerate() {
        let kr = Rect::from_min_size(pos2(r.left() + i as f32 * ww, r.top()), vec2(ww - 1.5, r.height()));
        let on = v.played.contains(&n);
        p.rect_filled(kr, 3.0, if on { VIOLET } else { Color32::from_rgb(226, 222, 240) });
        if s.notes[(n % 12) as usize] && !on {
            p.circle_filled(pos2(kr.center().x, kr.bottom() - 10.0), 3.5, VIOLET);
        }
        if n % 12 == 0 {
            p.text(pos2(kr.center().x, kr.bottom() - 22.0), Align2::CENTER_CENTER, note_name(n), FontId::proportional(9.0), Color32::from_rgb(90, 85, 110));
        }
        xs.insert(n, kr.left());
    }
    for n in lo..=hi {
        if [1, 3, 6, 8, 10].contains(&(n % 12)) {
            let x = xs.get(&(n + 1)).copied().unwrap_or(r.right()) - ww * 0.32;
            let kr = Rect::from_min_size(pos2(x, r.top()), vec2(ww * 0.62, r.height() * 0.6));
            let on = v.played.contains(&n);
            p.rect_filled(kr, 2.0, if on { VIOLET } else { Color32::from_rgb(30, 28, 42) });
            if s.notes[(n % 12) as usize] && !on {
                p.circle_filled(pos2(kr.center().x, kr.bottom() - 8.0), 3.0, VIOLET);
            }
        }
    }
    if !v.midi_f.is_nan() {
        let m = v.midi_f + (s.octave * 12) as f32;
        let wi = whites.iter().position(|&w| w as f32 >= m.floor()).unwrap_or(0);
        let x = r.left() + wi as f32 * ww + ww * 0.5;
        p.line_segment([pos2(x, r.top() - 4.0), pos2(x, r.top() + 4.0)], Stroke::new(3.0, TEAL));
    }
}

fn pads(ui: &mut Ui, s: &Settings, v: &Viz, training: Option<(usize, usize)>, w: f32) {
    let pw = (w - 3.0 * 8.0) / 4.0;
    for row in 0..2 {
        ui.horizontal(|ui| {
            for c in 0..4 {
                let i = row * 4 + c;
                let sl = &s.slots[i];
                let (r, _) = ui.allocate_exact_size(vec2(pw, 96.0), Sense::hover());
                let p = ui.painter();
                let age = match v.last_hit {
                    Some((h, t)) if h == i => (v.now - t) as f32,
                    _ => 9.0,
                };
                let tr_age = match v.trained {
                    Some((h, t)) if h == i => (v.now - t) as f32,
                    _ => 9.0,
                };
                let glow = (1.0 - age.min(tr_age) / 0.35).clamp(0.0, 1.0);
                let col = SLOT_COLORS[i];
                let fill = lerp(PANEL2, col, glow * 0.85);
                p.rect_filled(r, 10.0, fill);
                if training.map(|t| t.0) == Some(i) {
                    p.rect_stroke(r, 10.0, Stroke::new(2.5, PINK), StrokeKind::Inside);
                }
                p.rect_filled(Rect::from_min_size(r.min + vec2(10.0, 10.0), vec2(18.0, 4.0)), 2.0, col);
                p.text(r.min + vec2(10.0, 24.0), Align2::LEFT_TOP, &sl.name, FontId::proportional(12.5), Color32::WHITE);
                p.text(r.min + vec2(10.0, 44.0), Align2::LEFT_TOP, format!("note {}", sl.note), FontId::proportional(11.0), DIM);
                let ex = sl.examples.len();
                p.text(
                    r.left_bottom() + vec2(10.0, -10.0),
                    Align2::LEFT_BOTTOM,
                    if ex == 0 { "untrained".to_string() } else { format!("{ex} takes") },
                    FontId::proportional(10.5),
                    if ex == 0 { Color32::from_rgb(110, 104, 135) } else { TEAL },
                );
            }
        });
    }
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

// ------------------------------------------------------------------ Pitch

fn pitch_tab(ui: &mut Ui, s: &mut Settings, v: &Viz) {
    ui.columns(2, |cols| {
        card(&mut cols[0], "Key & scale", |ui| {
            ui.horizontal_wrapped(|ui| {
                for k in 0..12 {
                    let on = s.key == k;
                    if ui.add(egui::Button::new(RichText::new(NOTE_NAMES[k]).size(15.0)).fill(if on { VIOLET } else { PANEL2 }).min_size(vec2(40.0, 34.0))).clicked() {
                        s.key = k;
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Scale");
                egui::ComboBox::from_id_salt("scale").selected_text(SCALES[s.scale].0).width(180.0).show_ui(ui, |ui| {
                    for (i, sc) in SCALES.iter().enumerate() {
                        ui.selectable_value(&mut s.scale, i, sc.0);
                    }
                });
            });
            ui.add_space(8.0);
            ui.label(RichText::new("Notes you can land on (click to switch one off or on)").small().color(DIM));
            ui.horizontal_wrapped(|ui| {
                for n in 0..12 {
                    let on = s.notes[n];
                    let (r, resp) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::click());
                    let p = ui.painter();
                    p.circle_filled(r.center(), 18.0, if on { VIOLET } else { PANEL2 });
                    if v.note.map(|x| x.rem_euclid(12) as usize) == Some(n) {
                        p.circle_stroke(r.center(), 18.0, Stroke::new(2.5, TEAL));
                    }
                    p.text(r.center(), Align2::CENTER_CENTER, NOTE_NAMES[n], FontId::proportional(13.0), if on { Color32::WHITE } else { DIM });
                    if resp.clicked() {
                        s.notes[n] = !s.notes[n];
                    }
                }
            });
            ui.add_space(6.0);
            explain(ui, "Whatever you sing is pulled to the nearest lit note, so a slightly flat or sharp voice still plays in tune.");
        });
        cols[0].add_space(10.0);
        card(&mut cols[0], "Chords", |ui| {
            ui.horizontal(|ui| {
                for (i, c) in CHORDS.iter().enumerate() {
                    ui.selectable_value(&mut s.chord, i, *c);
                }
            });
            explain(ui, "Each sung note can play a full chord. Triads and 7ths are built from the notes of your scale, so they always fit the key.");
            if let Some(n) = v.note {
                let names: Vec<String> = dsp::chord_notes(n + s.octave * 12, s.chord, &s.notes).iter().map(|&x| note_name(x)).collect();
                ui.label(RichText::new(format!("right now: {}", names.join("  "))).color(TEAL));
            }
        });

        card(&mut cols[1], "Feel", |ui| {
            egui::Grid::new("feel").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label("Stickiness");
                ui.add(egui::Slider::new(&mut s.stickiness, 0.0..=1.5).suffix(" st"));
                ui.end_row();
                ui.label("Octave shift");
                ui.add(egui::Slider::new(&mut s.octave, -3..=3));
                ui.end_row();
                ui.label("Pitch confidence");
                ui.add(egui::Slider::new(&mut s.confidence, 0.5..=0.97));
                ui.end_row();
                ui.label("Noise gate");
                ui.add(egui::Slider::new(&mut s.gate_db, -70.0..=-10.0).suffix(" dB"));
                ui.end_row();
                ui.label("Pitch bend");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut s.bend_on, "on");
                    ui.add_enabled_ui(s.bend_on, |ui| {
                        ui.selectable_value(&mut s.bend_smart, true, "Smart").on_hover_text("Stays still while you hold a note, bends only when you slide away from it");
                        ui.selectable_value(&mut s.bend_smart, false, "Full").on_hover_text("Follows every wobble and slide of your voice");
                        ui.add(egui::Slider::new(&mut s.bend_range, 1.0..=12.0).suffix(" st range"));
                    });
                });
                ui.end_row();
                ui.label("MIDI channel");
                let mut ch = s.pitch_ch as i32 + 1;
                ui.add(egui::DragValue::new(&mut ch).range(1..=16));
                s.pitch_ch = (ch - 1) as u8;
                ui.end_row();
            });
            ui.add_space(6.0);
            explain(ui, "Stickiness holds the current note until your voice moves clearly away, so vibrato and wobbles don't retrigger notes. Confidence is how periodic the sound must be before it counts as singing; raise it if breaths or beatbox sounds make stray notes. Set the bend range on your synth to match.");
        });
    });
}

// ------------------------------------------------------------------ Triggers

fn triggers_tab(ui: &mut Ui, s: &mut Settings, v: &Viz, training: Option<(usize, usize)>, acts: &mut Vec<Act>) {
    card(ui, "Teach it your sounds", |ui| {
        ui.horizontal(|ui| {
            ui.label("Sensitivity");
            ui.add(egui::Slider::new(&mut s.sensitivity, 0.0..=1.0));
            ui.label("MIDI channel");
            let mut ch = s.trig_ch as i32 + 1;
            ui.add(egui::DragValue::new(&mut ch).range(1..=16));
            s.trig_ch = (ch - 1) as u8;
            ui.checkbox(&mut s.strict_triggers, "Ignore sounds that match no pad")
                .on_hover_text("A sound has to be close to one of your trained takes to fire a drum, so singing and talking don't set off random pads");
            if ui.button("Forget all").clicked() {
                acts.push(Act::ClearAll);
            }
        });
        explain(ui, "Press Train on a pad, then make that sound 6 times with short gaps. Each take is stored as a small fingerprint of its tone; later hits go to the pad whose fingerprints are closest. Use clearly different sounds (\"b\", \"psh\", \"ts\", \"k\"...).");
        if let Some((i, left)) = training {
            ui.label(RichText::new(format!("Training {} — make the sound {} more time(s)", s.slots[i].name, left)).size(16.0).color(PINK));
        }
    });
    ui.add_space(10.0);
    let w = (ui.available_width() - 3.0 * 10.0) / 4.0;
    for row in 0..2 {
        ui.horizontal(|ui| {
            for c in 0..4 {
                let i = row * 4 + c;
                ui.vertical(|ui| {
                    ui.set_width(w);
                    let col = SLOT_COLORS[i];
                    let lit = matches!(v.last_hit, Some((h, t)) if h == i && v.now - t < 0.3);
                    egui::Frame::default()
                        .fill(if lit { lerp(PANEL, col, 0.4) } else { PANEL })
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::same(12))
                        .stroke(if training.map(|t| t.0) == Some(i) { Stroke::new(2.0, PINK) } else { Stroke::new(1.0, GRID) })
                        .show(ui, |ui| {
                            ui.set_width(w - 26.0);
                            let sl = &mut s.slots[i];
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                                ui.painter().circle_filled(r.center(), 6.0, col);
                                ui.add(egui::TextEdit::singleline(&mut sl.name).desired_width(w - 60.0));
                            });
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("note").small().color(DIM));
                                ui.add(egui::DragValue::new(&mut sl.note).range(0..=127));
                                ui.label(RichText::new("sound").small().color(DIM));
                                egui::ComboBox::from_id_salt(("snd", i)).selected_text(SOUNDS[sl.sound]).width(90.0).show_ui(ui, |ui| {
                                    for (k, n) in SOUNDS.iter().enumerate() {
                                        ui.selectable_value(&mut sl.sound, k, *n);
                                    }
                                });
                            });
                            ui.horizontal(|ui| {
                                let n = sl.examples.len();
                                for k in 0..8 {
                                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                                    ui.painter().circle_filled(r.center(), 4.0, if k < n { col } else { PANEL2 });
                                }
                                ui.label(RichText::new(format!("{n} takes")).small().color(DIM));
                            });
                            ui.horizontal(|ui| {
                                let is_tr = training.map(|t| t.0) == Some(i);
                                if is_tr {
                                    if ui.add(egui::Button::new("Stop").fill(PINK)).clicked() {
                                        acts.push(Act::StopTrain);
                                    }
                                } else if ui.add(egui::Button::new("Train").fill(PANEL2)).clicked() {
                                    acts.push(Act::Train(i, 10));
                                }
                                if ui.button("Clear").clicked() {
                                    acts.push(Act::Clear(i));
                                }
                            });
                            let d = v.last_dists.get(i).copied().unwrap_or(f32::INFINITY);
                            let sim = if d.is_finite() { (1.0 - d / 4.0).clamp(0.0, 1.0) } else { 0.0 };
                            ui.label(RichText::new("last hit similarity").small().color(DIM));
                            bar(ui, w - 26.0, sim, col);
                        });
                });
            }
        });
        ui.add_space(10.0);
    }
}

// ------------------------------------------------------------------ Expression

fn expression_tab(ui: &mut Ui, s: &mut Settings, v: &Viz, capturing: Option<usize>, acts: &mut Vec<Act>) {
    ui.columns(2, |cols| {
        card(&mut cols[0], "Loudness envelope", |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.env_cc_on, "send as CC");
                ui.add(egui::DragValue::new(&mut s.env_cc).range(0..=127));
            });
            big_meter(ui, v.env, VIOLET);
            explain(ui, "How loud you are, measured as RMS level over the last ~20 ms and mapped from -60 dB (0) to -6 dB (127). CC 11 (expression) or CC 7 (volume) let you swell a pad by singing louder.");
        });
        card(&mut cols[1], "Brightness (vowel)", |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.bright_cc_on, "send as CC");
                ui.add(egui::DragValue::new(&mut s.bright_cc).range(0..=127));
            });
            big_meter(ui, v.bright, PINK);
            explain(ui, "The spectral centroid: the \"centre of mass\" of your sound's frequencies. \"oo\" is dark, \"ee\" is bright. Point it at a filter cutoff (CC 74) for talk-box style wah.");
        });
    });
    ui.add_space(10.0);
    card(ui, "Vowel lanes", |ui| {
        explain(ui, "Three controllers that follow the shape of your mouth. Press Set up, then hold that vowel (\"oooo\", \"aaaa\", \"eeee\") on any comfortable note for about a second. Afterwards, the closer you sound to a vowel, the higher its controller goes. Point them at filter, formant or effect knobs in your synth.");
        ui.add_space(6.0);
        let w = (ui.available_width() - 20.0) / 3.0;
        ui.horizontal_top(|ui| {
            for i in 0..3 {
                ui.vertical(|ui| {
                    ui.set_width(w);
                    let lane = &mut s.vowels[i];
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 6.0, VOWEL_COLORS[i]);
                        ui.add(egui::TextEdit::singleline(&mut lane.name).desired_width(70.0));
                        ui.checkbox(&mut lane.on, "CC");
                        ui.add(egui::DragValue::new(&mut lane.cc).range(0..=127));
                    });
                    big_meter(ui, v.vowel[i], VOWEL_COLORS[i]);
                    ui.horizontal(|ui| {
                        if capturing == Some(i) {
                            ui.label(RichText::new(format!("Hold \"{}\"... {:.0}%", lane.name.to_lowercase(), v.vowel_progress * 100.0)).color(PINK));
                        } else {
                            let label = if lane.template.is_empty() { "Set up" } else { "Set up again" };
                            if ui.button(label).clicked() {
                                acts.push(Act::CaptureVowel(i));
                            }
                            if !lane.template.is_empty() && ui.button("Clear").clicked() {
                                acts.push(Act::ClearVowel(i));
                            }
                            if lane.template.is_empty() {
                                ui.label(RichText::new("not set up yet").small().color(DIM));
                            }
                        }
                    });
                });
            }
        });
    });
    ui.add_space(10.0);
    card(ui, "Smoothing", |ui| {
        ui.add(egui::Slider::new(&mut s.cc_smooth, 0.0..=0.95).text("smoothness"));
        explain(ui, "Higher values glide the controller values; lower values react instantly but can sound jittery.");
    });
}

fn big_meter(ui: &mut Ui, v: f32, col: Color32) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 8.0, PANEL2);
    p.rect_filled(Rect::from_min_size(r.min, vec2(r.width() * v.clamp(0.0, 1.0), r.height())), 8.0, col);
    p.text(r.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, format!("{}", (v * 127.0) as u8), FontId::proportional(18.0), Color32::WHITE);
}

// ------------------------------------------------------------------ DSP Lab

fn lab_tab(ui: &mut Ui, s: &Settings, v: &Viz) {
    card(ui, "The signal path", |ui| {
        flow(ui, ui.available_width());
        explain(ui, "Every ~5 ms the newest slice of sound (a \"hop\" of 256 samples) runs through three listeners at once. Each one turns sound into a different kind of MIDI. The graphs below are live: sing or beatbox to see them move.");
    });
    ui.add_space(10.0);
    let w = (ui.available_width() - 10.0) / 2.0;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, "1 · Pitch with YIN", |ui| {
                ui.set_width(w - 28.0);
                plot_wave(ui, vec2(w - 28.0, 70.0), v);
                plot_cmndf(ui, vec2(w - 28.0, 130.0), v);
                let per = if v.yin_tau > 0.0 { v.yin_tau / v.yin_sr * 1000.0 } else { 0.0 };
                ui.label(RichText::new(format!("dip at lag {:.1} samples = repeats every {:.2} ms = {:.1} Hz  (confidence {:.0}%)", v.yin_tau, per, v.hz, v.conf * 100.0)).color(TEAL));
                explain(ui, "The voice is first thinned to ~16 kHz (pitch lives low, so this is 3× cheaper). YIN then slides a copy of the wave against itself: for each lag it measures how different the two are. When the lag equals one cycle of your voice, the difference nearly vanishes — that dip (purple line) gives the period, and 1 ÷ period is the pitch. How deep the dip is tells us how confident we are; noisy beatbox sounds have no clear dip.");
            });
        });
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, "2 · Spectrum & tone fingerprint", |ui| {
                ui.set_width(w - 28.0);
                plot_spectrum(ui, vec2(w - 28.0, 130.0), v);
                plot_bands(ui, vec2(w - 28.0, 70.0), v);
                explain(ui, "A Fast Fourier Transform (1024 points, Hann window) splits each slice into its frequencies. These are grouped into 16 bands spaced like our ears hear (60 Hz – 12 kHz). A trigger's fingerprint is the shape of those bands over its first ~20 ms, plus brightness and noisiness — loudness is removed so soft and hard hits match the same pad.");
            });
        });
    });
    ui.add_space(10.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, "3 · Finding hits: spectral flux", |ui| {
                ui.set_width(w - 28.0);
                plot_flux(ui, vec2(w - 28.0, 150.0), v);
                explain(ui, "Spectral flux adds up how much every frequency got louder since the last slice — a sudden burst of energy. When it jumps over the moving threshold (amber, based on the recent median and the Sensitivity slider) we call it a hit (pink tick), then wait 70 ms before allowing another.");
            });
        });
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, "4 · Matching: nearest neighbour", |ui| {
                ui.set_width(w - 28.0);
                plot_map(ui, vec2(w - 28.0, 150.0), s, v);
                explain(ui, "Each dot is one trained take, placed by two of its fingerprint numbers (brightness across, low-vs-high balance up). The white ring is the latest hit. The real match uses all 18 numbers: it finds the pad whose two closest takes are nearest and fires that pad's note.");
            });
        });
    });
    ui.add_space(10.0);
    card(ui, "5 · From pitch to notes", |ui| {
        explain(ui, "Raw pitch wobbles, so it is cleaned up in steps: a median of the last 3 readings removes glitches; the result is snapped to the nearest note of your scale; a new note only starts when it has been steady for 3 hops (~15 ms) and has moved further than the Stickiness amount; the note stops after ~40 ms of silence. The leftover distance between your real pitch and the snapped note can be sent as pitch bend: Full bend sends all of it, Smart bend ignores small wobbles near the note (inside the Stickiness zone) and only bends when you really slide.");
        ui.add_space(4.0);
        explain(ui, "About the original: Vochlea doesn't publish its exact algorithms. It describes its own low-latency pitch tracking and machine-learning models, user-trained drum classification from about a dozen takes per sound, two bend modes and vowel-driven controllers. This app rebuilds those ideas with well-known open methods (YIN, spectral flux, nearest-neighbour matching), so results will differ from the original.");
    });
}

fn flow(ui: &mut Ui, w: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 150.0), Sense::hover());
    let p = ui.painter();
    let bw = 120.0;
    let bh = 34.0;
    let boxat = |x: f32, y: f32, t: &str, c: Color32| {
        let b = Rect::from_min_size(pos2(r.left() + x, r.top() + y), vec2(bw, bh));
        p.rect_filled(b, 8.0, PANEL2);
        p.rect_stroke(b, 8.0, Stroke::new(1.5, c), StrokeKind::Inside);
        p.text(b.center(), Align2::CENTER_CENTER, t, FontId::proportional(12.0), Color32::WHITE);
        b
    };
    let arrow = |a: Rect, b: Rect| {
        let s = pos2(a.right(), a.center().y);
        let e = pos2(b.left(), b.center().y);
        let m = pos2((s.x + e.x) / 2.0, s.y);
        let m2 = pos2((s.x + e.x) / 2.0, e.y);
        let st = Stroke::new(1.5, DIM);
        p.line_segment([s, m], st);
        p.line_segment([m, m2], st);
        p.line_segment([m2, e], st);
        p.line_segment([e, e + vec2(-6.0, -4.0)], st);
        p.line_segment([e, e + vec2(-6.0, 4.0)], st);
    };
    let step = ((w - bw) / 5.0).max(bw + 20.0);
    let mic = boxat(0.0, 58.0, "Mic + gain", DIM);
    let gate = boxat(step, 58.0, "Level / gate", DIM);
    arrow(mic, gate);
    let rows = [
        (8.0, ["Decimate ÷3", "YIN pitch", "Snap + stick", "Notes / bend"], TEAL),
        (58.0, ["FFT 1024", "Spectral flux", "Fingerprint", "Match to pad"], AMBER),
        (108.0, ["RMS + centroid", "Smooth", "Scale 0-127", "CC messages"], PINK),
    ];
    for (y, names, c) in rows {
        let mut prev = gate;
        for (i, n) in names.iter().enumerate() {
            let b = boxat(step * (i as f32 + 2.0), y, n, c);
            arrow(prev, b);
            prev = b;
        }
    }
}

fn plot_wave(ui: &mut Ui, size: egui::Vec2, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_rgb(20, 19, 31));
    if v.yin_wave.is_empty() {
        return;
    }
    let peak = v.yin_wave.iter().fold(0.01f32, |m, x| m.max(x.abs()));
    let n = v.yin_wave.len();
    let pts: Vec<egui::Pos2> = v.yin_wave.iter().enumerate().map(|(i, x)| pos2(r.left() + i as f32 / n as f32 * r.width(), r.center().y - x / peak * r.height() * 0.45)).collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.2, TEAL)));
    if v.yin_tau > 0.0 {
        let x = r.left() + v.yin_tau / n as f32 * r.width();
        p.line_segment([pos2(r.left(), r.top() + 4.0), pos2(x, r.top() + 4.0)], Stroke::new(3.0, VIOLET));
        p.text(pos2(x + 4.0, r.top() + 4.0), Align2::LEFT_CENTER, "one cycle", FontId::proportional(10.0), VIOLET);
    }
    p.text(r.left_bottom() + vec2(4.0, -4.0), Align2::LEFT_BOTTOM, "the analysis window (your voice)", FontId::proportional(10.0), DIM);
}

fn plot_cmndf(ui: &mut Ui, size: egui::Vec2, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_rgb(20, 19, 31));
    if v.cmndf.len() < 4 {
        return;
    }
    let n = v.cmndf.len();
    let y = |c: f32| r.bottom() - (1.0 - (c / 1.5).min(1.0)) * r.height() * 0.92 - 4.0;
    let ty = y(0.15);
    p.line_segment([pos2(r.left(), ty), pos2(r.right(), ty)], Stroke::new(1.0, AMBER));
    p.text(pos2(r.right() - 4.0, ty - 2.0), Align2::RIGHT_BOTTOM, "threshold", FontId::proportional(10.0), AMBER);
    let tm = r.left() + v.tau_min as f32 / n as f32 * r.width();
    p.rect_filled(Rect::from_x_y_ranges(r.left()..=tm, r.y_range()), 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 60));
    let pts: Vec<egui::Pos2> = v.cmndf.iter().enumerate().skip(1).map(|(i, c)| pos2(r.left() + i as f32 / n as f32 * r.width(), y(*c))).collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.5, Color32::WHITE)));
    if v.yin_tau > 0.0 {
        let x = r.left() + v.yin_tau / n as f32 * r.width();
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(2.0, VIOLET));
    }
    p.text(r.left_top() + vec2(4.0, 4.0), Align2::LEFT_TOP, "difference vs. lag (low = wave repeats)", FontId::proportional(10.0), DIM);
}

fn plot_spectrum(ui: &mut Ui, size: egui::Vec2, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_rgb(20, 19, 31));
    if v.spectrum.len() < 8 {
        return;
    }
    let fx = |hz: f32| r.left() + ((hz.max(40.0) / 40.0).ln() / (16000.0f32 / 40.0).ln()) * r.width();
    for hz in [100.0, 1000.0, 10000.0] {
        let x = fx(hz);
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(0.5, GRID));
        p.text(pos2(x + 3.0, r.bottom() - 3.0), Align2::LEFT_BOTTOM, if hz < 1000.0 { "100 Hz" } else if hz < 5000.0 { "1 kHz" } else { "10 kHz" }, FontId::proportional(9.5), DIM);
    }
    let mut pts = vec![];
    for k in 1..v.spectrum.len() {
        let hz = v.spec_hz[k];
        if hz < 40.0 || hz > 16000.0 {
            continue;
        }
        let db = 20.0 * (v.spectrum[k] + 1e-6).log10();
        let yy = r.bottom() - ((db + 90.0) / 90.0).clamp(0.0, 1.0) * r.height();
        pts.push(pos2(fx(hz), yy));
    }
    p.add(egui::Shape::line(pts, Stroke::new(1.2, AMBER)));
    if !v.midi_f.is_nan() {
        let x = fx(v.hz);
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, TEAL));
        p.text(pos2(x + 3.0, r.top() + 3.0), Align2::LEFT_TOP, "your pitch", FontId::proportional(9.5), TEAL);
    }
    let cx = fx(v.centroid);
    p.circle_filled(pos2(cx, r.top() + 8.0), 4.0, PINK);
    p.text(pos2(cx + 6.0, r.top() + 8.0), Align2::LEFT_CENTER, "brightness centre", FontId::proportional(9.5), PINK);
}

fn plot_bands(ui: &mut Ui, size: egui::Vec2, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_rgb(20, 19, 31));
    let bw = r.width() / BANDS as f32;
    for (i, b) in v.bands.iter().enumerate() {
        let h = ((b + 80.0) / 80.0).clamp(0.0, 1.0) * (r.height() - 6.0);
        let br = Rect::from_min_max(pos2(r.left() + i as f32 * bw + 2.0, r.bottom() - h), pos2(r.left() + (i + 1) as f32 * bw - 2.0, r.bottom()));
        p.rect_filled(br, 2.0, lerp(AMBER, PINK, i as f32 / BANDS as f32));
    }
    p.text(r.left_top() + vec2(4.0, 4.0), Align2::LEFT_TOP, "16 hearing-spaced bands", FontId::proportional(10.0), DIM);
}

fn plot_flux(ui: &mut Ui, size: egui::Vec2, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_rgb(20, 19, 31));
    let mx = v.flux.iter().fold(2.0f32, |m, f| m.max(f.0).max(f.1)) * 1.1;
    let n = 360.0;
    let x0 = r.right() - v.flux.len() as f32 * r.width() / n;
    let y = |f: f32| r.bottom() - (f / mx).clamp(0.0, 1.0) * (r.height() - 6.0);
    let mut fl = vec![];
    let mut th = vec![];
    for (i, (f, t, on)) in v.flux.iter().enumerate() {
        let x = x0 + i as f32 * r.width() / n;
        fl.push(pos2(x, y(*f)));
        th.push(pos2(x, y(*t)));
        if *on {
            p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(2.0, PINK));
        }
    }
    p.add(egui::Shape::line(fl, Stroke::new(1.3, Color32::WHITE)));
    p.add(egui::Shape::line(th, Stroke::new(1.3, AMBER)));
    p.text(r.left_top() + vec2(4.0, 4.0), Align2::LEFT_TOP, "flux (white) vs threshold (amber), last ~2 s", FontId::proportional(10.0), DIM);
}

fn plot_map(ui: &mut Ui, size: egui::Vec2, s: &Settings, v: &Viz) {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_rgb(20, 19, 31));
    let xy = |f: &[f32]| -> Option<egui::Pos2> {
        if f.len() < BANDS + 1 {
            return None;
        }
        let bright = f[BANDS];
        let low: f32 = f[..5].iter().sum::<f32>() / 5.0 - f[BANDS - 5..BANDS].iter().sum::<f32>() / 5.0;
        Some(pos2(r.center().x + bright / 4.0 * r.width() * 0.45, r.center().y - low / 6.0 * r.height() * 0.45))
    };
    p.line_segment([pos2(r.left(), r.center().y), pos2(r.right(), r.center().y)], Stroke::new(0.5, GRID));
    p.line_segment([pos2(r.center().x, r.top()), pos2(r.center().x, r.bottom())], Stroke::new(0.5, GRID));
    for (i, sl) in s.slots.iter().enumerate() {
        for e in &sl.examples {
            if let Some(pt) = xy(e) {
                p.circle_filled(pt, 4.0, SLOT_COLORS[i]);
            }
        }
    }
    if let Some(pt) = xy(&v.last_fp) {
        p.circle_stroke(pt, 7.0, Stroke::new(2.0, Color32::WHITE));
    }
    p.text(r.right_center() - vec2(4.0, 6.0), Align2::RIGHT_BOTTOM, "brighter >", FontId::proportional(9.5), DIM);
    p.text(r.center_top() + vec2(4.0, 4.0), Align2::LEFT_TOP, "more bass ^", FontId::proportional(9.5), DIM);
    let mut x = r.left() + 6.0;
    for (i, sl) in s.slots.iter().enumerate().filter(|(_, s)| !s.examples.is_empty()) {
        p.circle_filled(pos2(x + 4.0, r.bottom() - 9.0), 4.0, SLOT_COLORS[i]);
        let g = p.layout_no_wrap(sl.name.clone(), FontId::proportional(10.0), DIM);
        let wdt = g.size().x;
        p.galley(pos2(x + 11.0, r.bottom() - 15.0), g, DIM);
        x += wdt + 22.0;
    }
}
