//! A small CPU painter for egui. Used by `--screenshot` when the desktop
//! won't draw the window (for example while the screen is locked), so the
//! picture is still the real UI, painted in memory.

use eframe::egui::{self, epaint, Color32, ColorImage, TextureId};
use std::collections::HashMap;

pub fn render(width: usize, height: usize, mut ui: impl FnMut(&egui::Context)) -> ColorImage {
    let ctx = egui::Context::default();
    crate::style(&ctx);
    let mut textures: HashMap<TextureId, ColorImage> = HashMap::new();
    let mut last = None;
    for frame in 0..4 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32))),
            time: Some(frame as f64 * 0.05 + 1.0),
            ..Default::default()
        };
        let out = ctx.run(raw, |c| ui(c));
        for (id, delta) in out.textures_delta.set {
            let img = match delta.image {
                epaint::ImageData::Color(img) => img,
                epaint::ImageData::Font(f) => std::sync::Arc::new(ColorImage {
                    size: f.size,
                    pixels: f.srgba_pixels(None).collect(),
                }),
            };
            match delta.pos {
                None => {
                    textures.insert(id, (*img).clone());
                }
                Some([x0, y0]) => {
                    if let Some(t) = textures.get_mut(&id) {
                        let [w, h] = img.size;
                        for y in 0..h {
                            for x in 0..w {
                                t.pixels[(y0 + y) * t.size[0] + x0 + x] = img.pixels[y * w + x];
                            }
                        }
                    }
                }
            }
        }
        last = Some(ctx.tessellate(out.shapes, out.pixels_per_point));
    }

    let mut img = ColorImage::new([width, height], Color32::BLACK);
    for prim in last.unwrap_or_default() {
        let epaint::Primitive::Mesh(mesh) = prim.primitive else { continue };
        let clip = prim.clip_rect;
        let tex = textures.get(&mesh.texture_id);
        for tri in mesh.indices.as_chunks::<3>().0 {
            let v = [&mesh.vertices[tri[0] as usize], &mesh.vertices[tri[1] as usize], &mesh.vertices[tri[2] as usize]];
            raster(&mut img, clip, v, tex);
        }
    }
    img
}

fn sample(tex: Option<&ColorImage>, u: f32, v: f32) -> [f32; 4] {
    let Some(t) = tex else { return [1.0; 4] };
    let [w, h] = t.size;
    let x = ((u * w as f32) as isize).clamp(0, w as isize - 1) as usize;
    let y = ((v * h as f32) as isize).clamp(0, h as isize - 1) as usize;
    let p = t.pixels[y * w + x];
    [p.r() as f32 / 255.0, p.g() as f32 / 255.0, p.b() as f32 / 255.0, p.a() as f32 / 255.0]
}

fn raster(img: &mut ColorImage, clip: egui::Rect, v: [&epaint::Vertex; 3], tex: Option<&ColorImage>) {
    let (w, h) = (img.size[0] as f32, img.size[1] as f32);
    let minx = v.iter().map(|p| p.pos.x).fold(f32::MAX, f32::min).max(clip.min.x).max(0.0).floor() as i32;
    let maxx = v.iter().map(|p| p.pos.x).fold(f32::MIN, f32::max).min(clip.max.x).min(w).ceil() as i32;
    let miny = v.iter().map(|p| p.pos.y).fold(f32::MAX, f32::min).max(clip.min.y).max(0.0).floor() as i32;
    let maxy = v.iter().map(|p| p.pos.y).fold(f32::MIN, f32::max).min(clip.max.y).min(h).ceil() as i32;
    let (a, b, c) = (v[0].pos, v[1].pos, v[2].pos);
    let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if area.abs() < 1e-6 {
        return;
    }
    let col = |k: usize| {
        let p = v[k].color;
        [p.r() as f32 / 255.0, p.g() as f32 / 255.0, p.b() as f32 / 255.0, p.a() as f32 / 255.0]
    };
    let cols = [col(0), col(1), col(2)];
    let width = img.size[0];
    for y in miny..maxy {
        for x in minx..maxx {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let w0 = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) / area;
            let w1 = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let u = w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x;
            let tv = w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y;
            let t = sample(tex, u, tv);
            let mut s = [0f32; 4];
            for k in 0..4 {
                s[k] = (w0 * cols[0][k] + w1 * cols[1][k] + w2 * cols[2][k]) * t[k];
            }
            // premultiplied "over" blend
            let d = &mut img.pixels[y as usize * width + x as usize];
            let inv = 1.0 - s[3];
            let mix = |src: f32, dst: u8| ((src + dst as f32 / 255.0 * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            *d = Color32::from_rgba_premultiplied(mix(s[0], d.r()), mix(s[1], d.g()), mix(s[2], d.b()), 255);
        }
    }
}
