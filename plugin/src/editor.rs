//! The plugin window: a compact VoxMIDI.

use crate::dsp::{self, note_name, scale_mask, Settings, CHORDS, NOTE_NAMES, PRESETS, SCALES};
use crate::{Cmd, Grid, Live, Source, VoxParams};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, vec2, Color32, CornerRadius, RichText, Sense, Stroke, Ui};
use nih_plug_egui::{create_egui_editor, widgets};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const WIDTH: u32 = 860;
pub const HEIGHT: u32 = 600;

const BG: Color32 = Color32::from_rgb(19, 17, 28);
const PANEL: Color32 = Color32::from_rgb(30, 27, 44);
const PANEL2: Color32 = Color32::from_rgb(44, 40, 62);
const VIOLET: Color32 = Color32::from_rgb(139, 92, 246);
const TEAL: Color32 = Color32::from_rgb(45, 212, 191);
const PINK: Color32 = Color32::from_rgb(236, 72, 153);
const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const DIM: Color32 = Color32::from_rgb(150, 145, 175);

const HINTS: [&str; 8] = ["a deep \"b\" or \"puh\"", "a sharp \"pff\" or \"kh\"", "a short \"ts\"", "a long \"tsss\"", "a hissy \"psh\"", "a low \"dum\"", "a clicky \"k\"", "a big \"kssh\""];
const QUICK_TAKES: usize = 4;

#[derive(Default)]
struct Gui {
    teach: Vec<usize>,
    current: Option<(usize, bool)>,
    calib: Option<(Instant, f32)>,
    msg: String,
}

pub fn create(params: Arc<VoxParams>, live: Arc<Mutex<Live>>, gen: Arc<AtomicU64>) -> Option<Box<dyn Editor>> {
    create_egui_editor(
        params.editor_state.clone(),
        Gui::default(),
        |ctx, _| style(ctx),
        move |ctx, setter, gui| draw(ctx, setter, gui, &params, &live, &gen),
    )
}

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(14, 13, 22);
    v.widgets.inactive.weak_bg_fill = PANEL2;
    v.widgets.inactive.bg_fill = PANEL2;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(62, 55, 90);
    v.widgets.active.weak_bg_fill = VIOLET;
    v.selection.bg_fill = VIOLET;
    v.slider_trailing_fill = true;
    ctx.set_visuals(v);
    let mut st = (*ctx.style()).clone();
    st.spacing.item_spacing = vec2(8.0, 6.0);
    st.spacing.button_padding = vec2(9.0, 4.0);
    ctx.set_style(st);
}

struct Snap {
    level_db: f32,
    note: Option<i32>,
    conf: f32,
    last_hit: Option<(usize, f64)>,
    now: f64,
    training: Option<(usize, usize)>,
    vowel_capture: Option<usize>,
    vowel: [f32; 3],
    sent: u64,
    tempo: Option<f64>,
    playing: bool,
    using_sidechain: bool,
    has_sidechain: bool,
}

fn snapshot(live: &Mutex<Live>) -> Snap {
    let l = live.lock().unwrap();
    Snap {
        level_db: l.level_db,
        note: l.note,
        conf: l.conf,
        last_hit: l.last_hit,
        now: l.now,
        training: l.training,
        vowel_capture: l.vowel_capture,
        vowel: l.vowel,
        sent: l.sent,
        tempo: l.tempo,
        playing: l.playing,
        using_sidechain: l.using_sidechain,
        has_sidechain: l.has_sidechain,
    }
}

fn set_bool(setter: &ParamSetter, p: &BoolParam, v: bool) {
    setter.begin_set_parameter(p);
    setter.set_parameter(p, v);
    setter.end_set_parameter(p);
}

fn set_enum<T: Enum + PartialEq>(setter: &ParamSetter, p: &EnumParam<T>, v: T) {
    setter.begin_set_parameter(p);
    setter.set_parameter(p, v);
    setter.end_set_parameter(p);
}

fn card<R>(ui: &mut Ui, title: &str, w: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::default()
        .fill(PANEL)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(w);
            ui.label(RichText::new(title).small().strong().color(DIM));
            ui.add_space(4.0);
            add(ui)
        })
        .inner
}

fn meter(ui: &mut Ui, db: f32, gate: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(120.0, 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 3.0, Color32::from_rgb(14, 13, 22));
    let f = ((db + 80.0) / 80.0).clamp(0.0, 1.0);
    let mut fill = r;
    fill.set_width(r.width() * f);
    p.rect_filled(fill, 3.0, if db > gate { TEAL } else { PANEL2 });
    let gx = r.left() + r.width() * ((gate + 80.0) / 80.0).clamp(0.0, 1.0);
    p.line_segment([egui::pos2(gx, r.top() - 2.0), egui::pos2(gx, r.bottom() + 2.0)], Stroke::new(2.0_f32, AMBER));
}

fn draw(ctx: &egui::Context, setter: &ParamSetter, gui: &mut Gui, params: &VoxParams, live: &Mutex<Live>, gen: &AtomicU64) {
    ctx.request_repaint_after(Duration::from_millis(33));
    let snap = snapshot(live);
    let mut cmds: Vec<Cmd> = vec![];

    // teach queue: start the next pad once the previous one has finished
    match gui.current {
        Some((slot, false)) if snap.training.map(|t| t.0) == Some(slot) => gui.current = Some((slot, true)),
        Some((_, true)) if snap.training.is_none() => gui.current = None,
        _ => {}
    }
    if gui.current.is_none() && snap.training.is_none() && !gui.teach.is_empty() {
        let i = gui.teach.remove(0);
        cmds.push(Cmd::Train(i, QUICK_TAKES));
        gui.current = Some((i, false));
        if gui.teach.is_empty() {
            gui.msg = "Teaching your last pad. After this, beatbox away.".into();
        }
    }

    let mut guard = params.settings.lock().unwrap();
    let s: &mut Settings = &mut guard;
    let before = s.clone();

    // room-noise calibration
    let mut calib_left = None;
    if let Some((t, mx)) = gui.calib {
        let mx = mx.max(snap.level_db);
        if t.elapsed().as_secs_f32() >= 2.5 {
            s.gate_db = (mx + 8.0).clamp(-70.0, -15.0);
            gui.calib = None;
            gui.msg = format!("Ignoring anything quieter than {:.0} dB", s.gate_db);
        } else {
            gui.calib = Some((t, mx));
            calib_left = Some(2.5 - t.elapsed().as_secs_f32());
        }
    }

    egui::CentralPanel::default().frame(egui::Frame::default().fill(BG).inner_margin(egui::Margin::same(14))).show(ctx, |ui| {
        // ---------------------------------------------------------------- header
        ui.horizontal(|ui| {
            ui.label(RichText::new("VoxMIDI").size(22.0).strong().color(Color32::WHITE));
            ui.add_space(10.0);
            meter(ui, snap.level_db, s.gate_db);
            let src = params.source.value();
            egui::ComboBox::from_id_salt("src")
                .selected_text(format!("Listen to: {}", match src {
                    Source::Auto => "auto",
                    Source::Main => "track input",
                    Source::Sidechain => "sidechain",
                }))
                .width(150.0)
                .show_ui(ui, |ui| {
                    for (v, l) in [(Source::Auto, "Auto (sidechain when it has sound)"), (Source::Main, "This track's input"), (Source::Sidechain, "Sidechain")] {
                        if ui.selectable_label(src == v, l).clicked() {
                            set_enum(setter, &params.source, v);
                        }
                    }
                })
                .response
                .on_hover_text("Where your voice comes from: the audio on this track, or a sidechain from your vocal track");
            ui.label(
                RichText::new(if snap.using_sidechain {
                    "hearing sidechain"
                } else if snap.has_sidechain {
                    "hearing track"
                } else {
                    "hearing track (no sidechain)"
                })
                .small()
                .color(DIM),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Panic").on_hover_text("Silence every note").clicked() {
                    cmds.push(Cmd::Panic);
                }
                if ui.button("Test").on_hover_text("Send C-E-G and kick, snare, hat out of the plugin").clicked() {
                    cmds.push(Cmd::Test);
                }
                ui.add(widgets::ParamSlider::for_param(&params.volume, setter).with_width(70.0));
                let mut on = params.synth.value();
                if ui.checkbox(&mut on, "Synth").on_hover_text("Hear VoxMIDI's built-in synth and drums. Turn off if you route the MIDI to another instrument.").changed() {
                    set_bool(setter, &params.synth, on);
                }
            });
        });
        ui.add_space(6.0);

        // ---------------------------------------------------------------- modes + presets
        ui.horizontal(|ui| {
            ui.label(RichText::new("ON:").small().color(DIM));
            ui.toggle_value(&mut s.pitch_on, "Pitch → notes");
            ui.toggle_value(&mut s.triggers_on, "Beatbox → drums");
            ui.toggle_value(&mut s.cc_on, "Expression → CC");
            ui.add_space(16.0);
            ui.label(RichText::new("PRESETS:").small().color(DIM));
            for (i, (name, hint)) in PRESETS.iter().enumerate() {
                if ui.small_button(*name).on_hover_text(*hint).clicked() {
                    dsp::apply_preset(s, i);
                }
            }
        });
        ui.add_space(6.0);

        // ---------------------------------------------------------------- teaching banner
        if let Some((i, left)) = snap.training {
            egui::Frame::default().fill(Color32::from_rgb(70, 24, 52)).stroke(Stroke::new(1.5_f32, PINK)).corner_radius(CornerRadius::same(10)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let name = &s.slots[i].name;
                    ui.label(RichText::new(format!("Teaching {name}: make your sound ({}), {left} more", HINTS[i])).size(16.0).strong().color(Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Stop").clicked() {
                            gui.teach.clear();
                            cmds.push(Cmd::StopTrain);
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }

        // ---------------------------------------------------------------- three columns
        let colw = (ui.available_width() - 2.0 * 34.0) / 3.0;
        ui.horizontal_top(|ui| {
            card(ui, "MELODY", colw, |ui| {
                ui.horizontal(|ui| {
                    let label = snap.note.map(note_name).unwrap_or_else(|| "–".into());
                    ui.label(RichText::new(label).size(30.0).strong().color(if snap.note.is_some() { Color32::WHITE } else { DIM }));
                    ui.label(RichText::new(format!("confidence {:.0}%", snap.conf * 100.0)).small().color(DIM));
                });
                egui::Grid::new("mel").num_columns(2).spacing(vec2(8.0, 5.0)).show(ui, |ui| {
                    ui.label("Key");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("key").selected_text(NOTE_NAMES[s.key]).width(48.0).show_ui(ui, |ui| {
                            for (k, n) in NOTE_NAMES.iter().enumerate() {
                                ui.selectable_value(&mut s.key, k, *n);
                            }
                        });
                        egui::ComboBox::from_id_salt("scale").selected_text(SCALES[s.scale].0).width(110.0).show_ui(ui, |ui| {
                            for (k, (n, _)) in SCALES.iter().enumerate() {
                                ui.selectable_value(&mut s.scale, k, *n);
                            }
                        });
                    });
                    ui.end_row();
                    ui.label("Octave");
                    ui.add(egui::Slider::new(&mut s.octave, -3..=3));
                    ui.end_row();
                    ui.label("Chords");
                    egui::ComboBox::from_id_salt("chord").selected_text(CHORDS[s.chord]).width(90.0).show_ui(ui, |ui| {
                        for (k, n) in CHORDS.iter().enumerate() {
                            ui.selectable_value(&mut s.chord, k, *n);
                        }
                    });
                    ui.end_row();
                    ui.label("Stickiness").on_hover_text("How hard it holds a note before moving to the next one");
                    ui.add(egui::Slider::new(&mut s.stickiness, 0.0..=1.0).show_value(false));
                    ui.end_row();
                    ui.label("Pitch bend");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut s.bend_on, "");
                        ui.add_enabled_ui(s.bend_on, |ui| {
                            ui.selectable_value(&mut s.bend_smart, true, "Smart");
                            ui.selectable_value(&mut s.bend_smart, false, "Full");
                        });
                    });
                    ui.end_row();
                    ui.label("Channel");
                    let mut ch = s.pitch_ch as i32 + 1;
                    if ui.add(egui::DragValue::new(&mut ch).range(1..=16)).changed() {
                        s.pitch_ch = (ch - 1) as u8;
                    }
                    ui.end_row();
                });
            });

            card(ui, "BEATBOX PADS", colw, |ui| {
                egui::Grid::new("pads").num_columns(4).spacing(vec2(5.0, 5.0)).show(ui, |ui| {
                    for i in 0..8 {
                        let lit = snap.last_hit.map(|(k, t)| k == i && snap.now - t < 0.18).unwrap_or(false);
                        let teaching = snap.training.map(|t| t.0) == Some(i);
                        let n = s.slots[i].examples.len();
                        let fill = if teaching {
                            Color32::from_rgb(110, 30, 80)
                        } else if lit {
                            VIOLET
                        } else {
                            PANEL2
                        };
                        let text = format!("{}\n{}", s.slots[i].name, if n == 0 { "untrained".to_string() } else { format!("{n} takes") });
                        let b = egui::Button::new(RichText::new(text).small().color(if n == 0 { DIM } else { Color32::WHITE })).fill(fill).min_size(vec2((colw - 15.0) / 4.0, 44.0));
                        let r = ui.add(b).on_hover_text(format!("Click: teach {} ({}), {QUICK_TAKES} takes. Right-click: forget it.", s.slots[i].name.to_lowercase(), HINTS[i]));
                        if r.clicked() {
                            gui.teach.clear();
                            gui.current = Some((i, false));
                            cmds.push(Cmd::Train(i, QUICK_TAKES));
                        }
                        if r.secondary_clicked() {
                            cmds.push(Cmd::Clear(i));
                        }
                        if i % 4 == 3 {
                            ui.end_row();
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Quick teach: kick, snare, hat").on_hover_text("4 takes each, one after the other").clicked() {
                        gui.teach = vec![0, 1, 2];
                        gui.current = None;
                        gui.msg.clear();
                    }
                    if ui.small_button("Clear all").clicked() {
                        cmds.push(Cmd::ClearAll);
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Quantize");
                    let g = params.quantize.value();
                    egui::ComboBox::from_id_salt("q")
                        .selected_text(format!("{g:?}").replace("Off", "Off").replace("Eighth", "1/8").replace("Sixteenth", "1/16").replace("ThirtySecond", "1/32"))
                        .width(60.0)
                        .show_ui(ui, |ui| {
                            for (v, l) in [(Grid::Off, "Off"), (Grid::Eighth, "1/8"), (Grid::Sixteenth, "1/16"), (Grid::ThirtySecond, "1/32")] {
                                if ui.selectable_label(g == v, l).clicked() {
                                    set_enum(setter, &params.quantize, v);
                                }
                            }
                        })
                        .response
                        .on_hover_text("Lock drum hits to your DAW's grid while it plays (holds a hit until the next line)");
                    ui.label(
                        RichText::new(match (snap.tempo, snap.playing) {
                            (Some(t), true) => format!("{t:.0} BPM, playing"),
                            (Some(t), false) => format!("{t:.0} BPM, stopped"),
                            _ => "no tempo".into(),
                        })
                        .small()
                        .color(DIM),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Channel");
                    let mut ch = s.trig_ch as i32 + 1;
                    if ui.add(egui::DragValue::new(&mut ch).range(1..=16)).changed() {
                        s.trig_ch = (ch - 1) as u8;
                    }
                    ui.checkbox(&mut s.strict_triggers, "Only trained sounds").on_hover_text("Singing and talking won't fire random pads");
                });
            });

            card(ui, "EXPRESSION", colw, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut s.env_cc_on, "Loudness → CC");
                    ui.add(egui::DragValue::new(&mut s.env_cc).range(0..=127));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut s.bright_cc_on, "Brightness → CC");
                    ui.add(egui::DragValue::new(&mut s.bright_cc).range(0..=127));
                });
                ui.label(RichText::new("Smoothing").small().color(DIM));
                ui.add(egui::Slider::new(&mut s.cc_smooth, 0.0..=0.95).show_value(false));
                ui.add_space(6.0);
                ui.label(RichText::new("Vowels: hold the vowel and click Capture").small().color(DIM));
                for l in 0..3 {
                    ui.horizontal(|ui| {
                        let lane = &mut s.vowels[l];
                        ui.checkbox(&mut lane.on, "");
                        ui.label(&lane.name);
                        ui.label(RichText::new(format!("CC {}", lane.cc)).small().color(DIM));
                        let (r, _) = ui.allocate_exact_size(vec2(50.0, 8.0), Sense::hover());
                        ui.painter().rect_filled(r, 3.0, Color32::from_rgb(14, 13, 22));
                        let mut f = r;
                        f.set_width(r.width() * snap.vowel[l].clamp(0.0, 1.0));
                        ui.painter().rect_filled(f, 3.0, TEAL);
                        let capturing = snap.vowel_capture == Some(l);
                        let has = !lane.template.is_empty();
                        if ui.small_button(if capturing { "listening…" } else if has { "Redo" } else { "Capture" }).clicked() && !capturing {
                            cmds.push(Cmd::CaptureVowel(l));
                        }
                    });
                }
            });
        });

        // ---------------------------------------------------------------- footer
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if let Some(left) = calib_left {
                ui.label(RichText::new(format!("Stay quiet… {:.0}", left.ceil())).color(AMBER));
            } else if ui.button("Ignore background noise").on_hover_text("Listens to the room for 2.5 s, then ignores anything that quiet").clicked() {
                gui.calib = Some((Instant::now(), -100.0));
            }
            ui.label(RichText::new("Gate").small().color(DIM));
            ui.add(egui::Slider::new(&mut s.gate_db, -80.0..=-10.0).suffix(" dB"));
            ui.label(RichText::new("Gain").small().color(DIM));
            ui.add(egui::Slider::new(&mut s.gain_db, -12.0..=24.0).suffix(" dB"));
            if !gui.msg.is_empty() {
                ui.label(RichText::new(&gui.msg).small().color(TEAL));
            }
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Notes: channel {} · drums: channel {} · {} MIDI events sent. To play another instrument, route this track's MIDI out to it (Ableton: set the other track's MIDI From to this track).",
                s.pitch_ch + 1,
                s.trig_ch + 1,
                snap.sent
            ))
            .small()
            .color(DIM),
        );
    });

    if s.key != before.key || s.scale != before.scale {
        s.notes = scale_mask(s.key, s.scale);
    }
    if *s != before {
        gen.fetch_add(1, Ordering::Release);
    }
    drop(guard);
    if !cmds.is_empty() {
        live.lock().unwrap().cmds.extend(cmds);
    }
}
