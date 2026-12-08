mod autolink;
mod dsp;
mod engine;
mod recorder;
mod softrender;
mod synth;
mod ui;

use eframe::egui;
use std::time::Duration;

pub const W: f32 = 1320.0;
pub const H: f32 = 860.0;

pub fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = ui::BG;
    v.window_fill = ui::PANEL;
    v.extreme_bg_color = egui::Color32::from_rgb(14, 13, 22);
    v.widgets.inactive.bg_fill = egui::Color32::from_rgb(44, 40, 62);
    v.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(44, 40, 62);
    v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(62, 55, 90);
    v.widgets.active.weak_bg_fill = ui::VIOLET;
    v.selection.bg_fill = ui::VIOLET;
    v.slider_trailing_fill = true;
    ctx.set_visuals(v);
    let mut st = (*ctx.style()).clone();
    st.spacing.item_spacing = egui::vec2(8.0, 7.0);
    st.spacing.button_padding = egui::vec2(10.0, 5.0);
    for (ts, f) in st.text_styles.iter_mut() {
        f.size = match ts {
            egui::TextStyle::Heading => 20.0,
            egui::TextStyle::Small => 11.5,
            egui::TextStyle::Monospace => 13.0,
            _ => 14.0,
        };
    }
    ctx.set_style(st);
}

fn save_png(path: &str, image: &egui::ColorImage) -> Result<(), String> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let [w, h] = image.size;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    let data: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
    writer.write_image_data(&data).map_err(|e| e.to_string())
}

struct Shell {
    app: ui::App,
    shot: Option<String>,
    frames: u32,
    sent: bool,
}

impl eframe::App for Shell {
    fn update(&mut self, ctx: &egui::Context, _f: &mut eframe::Frame) {
        self.app.draw(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.app.save(true);
        } else {
            self.app.save(false);
        }
        if let Some(path) = self.shot.clone() {
            self.frames += 1;
            if self.frames >= 120 && !self.sent {
                self.sent = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            let img = ctx.input(|i| {
                i.raw.events.iter().find_map(|e| match e {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(image) = img {
                match save_png(&path, &image) {
                    Ok(_) => std::process::exit(0),
                    Err(e) => {
                        eprintln!("screenshot failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
        }
        // smooth while you're making sound, gentler on the computer while it's quiet
        let wait = if self.shot.is_some() || self.app.busy() { 16 } else { 50 };
        ctx.request_repaint_after(Duration::from_millis(wait));
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--scan-mic") {
        // diagnostic: listen to every input channel for 3 s and print the peaks
        let want = args.iter().position(|a| a == "--scan-mic").and_then(|i| args.get(i + 1).cloned());
        if want.as_deref() == Some("list") {
            for (k, d) in engine::list_inputs() {
                println!("{d}  [{k}]");
            }
            return Ok(());
        }
        let Some(sc) = engine::ChannelScan::start(want.as_deref().filter(|w| *w != "all")) else {
            eprintln!("couldn't open the default input");
            std::process::exit(1);
        };
        std::thread::sleep(std::time::Duration::from_secs(3));
        for (_, name, peaks) in &sc.inputs {
            for (i, (loud, rise)) in peaks.lock().unwrap().levels().iter().enumerate() {
                println!("{name} input {:2}: {:6.1} dB, rose {:5.1} dB", i + 1, loud, rise);
            }
        }
        println!("best: {:?}", sc.best());
        return Ok(());
    }
    let shot = args.iter().position(|a| a == "--screenshot").and_then(|i| args.get(i + 1).cloned());

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("VoxMIDI — voice to MIDI")
        .with_app_id("voxmidi")
        .with_inner_size([W, H])
        .with_min_inner_size([1100.0, 720.0]);
    if let Some(path) = shot.clone() {
        // Fallback: if the desktop never draws the window, paint the same UI in memory.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            let mut app = ui::App::new(true);
            std::thread::sleep(Duration::from_secs(4));
            let image = softrender::render(W as usize, H as usize, |ctx| app.draw(ctx));
            match save_png(&path, &image) {
                Ok(_) => std::process::exit(0),
                Err(e) => {
                    eprintln!("screenshot failed: {e}");
                    std::process::exit(1);
                }
            }
        });
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    #[cfg(target_os = "macos")]
    if shot.is_some() {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        options.event_loop_builder = Some(Box::new(|b| {
            b.with_activate_ignoring_other_apps(false);
        }));
    }
    let check = shot.is_some();
    eframe::run_native(
        "VoxMIDI",
        options,
        Box::new(move |cc| {
            style(&cc.egui_ctx);
            let app = ui::App::new(check);
            Ok(Box::new(Shell { app, shot, frames: 0, sent: false }))
        }),
    )
}
