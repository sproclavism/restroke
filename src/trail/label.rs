//! The gesture-name label shown next to the trail after a match.

use std::path::PathBuf;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, PremultipliedColorU8, Rect, Transform};

use super::Rgba;

/// Font files tried when fontconfig isn't available.
const FALLBACK_FONTS: &[&str] = &[
    "/usr/share/fonts/noto/NotoSans-Bold.ttf",
    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
];

/// Loads `spec` (a font file, or a fontconfig pattern such as
/// `sans-serif:bold`; empty = the system's bold sans-serif).
pub fn load_font(spec: &str) -> Option<FontVec> {
    let mut candidates = Vec::new();
    if spec.starts_with('/') {
        candidates.push(PathBuf::from(spec));
    } else {
        let pattern = if spec.is_empty() { "sans-serif:bold" } else { spec };
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", pattern])
            .output()
        {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                candidates.push(PathBuf::from(path));
            }
        }
    }
    candidates.extend(FALLBACK_FONTS.iter().map(PathBuf::from));
    candidates
        .into_iter()
        .filter_map(|p| std::fs::read(p).ok())
        .find_map(|bytes| FontVec::try_from_vec(bytes).ok())
}

/// Renders `text` (white or black, whichever reads better) on a rounded
/// background of colour `bg`, at `size` pixels. With `swap_rb` the red and
/// blue channels are swapped, to match ARGB8888 buffers drawn as RGBA.
pub fn render(font: &FontVec, text: &str, size: f32, bg: Rgba, swap_rb: bool) -> Option<Pixmap> {
    let mut text: String = text.chars().take(40).collect();
    if text.chars().count() == 40 {
        text.push('…');
    }
    let scaled = font.as_scaled(PxScale::from(size));
    let mut glyphs = Vec::new();
    let mut x = 0.0f32;
    let mut prev = None;
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        if let Some(p) = prev {
            x += scaled.kern(p, id);
        }
        glyphs.push(id.with_scale_and_position(size, point(x, scaled.ascent())));
        x += scaled.h_advance(id);
        prev = Some(id);
    }
    let (pad_x, pad_y) = ((size * 0.55).round(), (size * 0.3).round());
    let text_h = (scaled.ascent() - scaled.descent()).ceil();
    let w = (x.ceil() + 2.0 * pad_x) as u32;
    let h = (text_h + 2.0 * pad_y) as u32;
    let mut pixmap = Pixmap::new(w.max(1), h.max(1))?;

    let channels = |c: Rgba| if swap_rb { (c.2, c.1, c.0) } else { (c.0, c.1, c.2) };
    let (r, g, b) = channels(bg);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, (bg.3 as f32 * 0.92) as u8));
    paint.anti_alias = true;
    let path = rounded_rect(w as f32, h as f32, h as f32 / 2.0)?;
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::identity(),
        None,
    );

    // Text colour by background luminance.
    let lum = 0.2126 * bg.0 as f32 + 0.7152 * bg.1 as f32 + 0.0722 * bg.2 as f32;
    let fg: u8 = if lum > 150.0 { 20 } else { 255 };
    let (pw, ph) = (w as i32, h as i32);
    let pixels = pixmap.pixels_mut();
    for g in glyphs {
        let Some(outline) = font.outline_glyph(g) else {
            continue;
        };
        let bounds = outline.px_bounds();
        outline.draw(|gx, gy, coverage| {
            let px = bounds.min.x as i32 + gx as i32 + pad_x as i32;
            let py = bounds.min.y as i32 + gy as i32 + pad_y as i32;
            if px < 0 || py < 0 || px >= pw || py >= ph {
                return;
            }
            let dst = &mut pixels[(py * pw + px) as usize];
            let a = coverage.clamp(0.0, 1.0);
            // Source-over with a premultiplied foreground of (fg * a, a).
            let blend = |s: u8, d: u8| (s as f32 * a + d as f32 * (1.0 - a)).round() as u8;
            let out_a = blend(255, dst.alpha());
            let c = |d: u8| blend(fg, d).min(out_a);
            if let Some(p) =
                PremultipliedColorU8::from_rgba(c(dst.red()), c(dst.green()), c(dst.blue()), out_a)
            {
                *dst = p;
            }
        });
    }
    Some(pixmap)
}

fn rounded_rect(w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(r, 0.0);
    pb.line_to(w - r, 0.0);
    pb.quad_to(w, 0.0, w, r);
    pb.line_to(w, h - r);
    pb.quad_to(w, h, w - r, h);
    pb.line_to(r, h);
    pb.quad_to(0.0, h, 0.0, h - r);
    pb.line_to(0.0, r);
    pb.quad_to(0.0, 0.0, r, 0.0);
    pb.close();
    pb.finish()
        .or_else(|| Rect::from_xywh(0.0, 0.0, w, h).map(PathBuilder::from_rect))
}

/// Where to put a label of `size` next to `end` (the trail's last point)
/// inside a buffer of `bounds`: below-right of the end, flipped/clamped to
/// stay on screen.
pub fn place(end: (f32, f32), size: (u32, u32), gap: f32, bounds: (i32, i32)) -> (i32, i32) {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let mut x = end.0 + gap;
    let mut y = end.1 + gap;
    if x + w > bounds.0 as f32 {
        x = end.0 - gap - w;
    }
    if y + h > bounds.1 as f32 {
        y = end.1 - gap - h;
    }
    let x = x.clamp(0.0, (bounds.0 as f32 - w).max(0.0));
    let y = y.clamp(0.0, (bounds.1 as f32 - h).max(0.0));
    (x.round() as i32, y.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_stays_on_screen() {
        assert_eq!(place((100.0, 100.0), (50, 20), 10.0, (1000, 800)), (110, 110));
        // Near the right/bottom edge: flipped to the other side.
        assert_eq!(place((990.0, 790.0), (50, 20), 10.0, (1000, 800)), (930, 760));
        // Bigger than the space on both sides: clamped.
        assert_eq!(place((5.0, 5.0), (2000, 20), 10.0, (1000, 800)), (0, 15));
    }

    #[test]
    fn renders_text_on_a_background() {
        let Some(font) = load_font("") else {
            eprintln!("no font available; skipping");
            return;
        };
        let p = render(&font, "Close tab", 20.0, Rgba(0x4c, 0xaf, 0x50, 255), false).unwrap();
        assert!(p.width() > 60 && p.height() > 20, "{}x{}", p.width(), p.height());
        let px = |x: u32, y: u32| p.pixel(x, y).unwrap();
        // Corners are rounded off (transparent), the middle row has both the
        // green background and white text.
        assert_eq!(px(0, 0).alpha(), 0);
        let row: Vec<_> = (0..p.width()).map(|x| px(x, p.height() / 2)).collect();
        assert!(
            row.iter()
                .any(|c| c.red() > 240 && c.green() > 240 && c.blue() > 240),
            "white text"
        );
        assert!(
            row.iter().any(|c| c.green() > 150 && c.red() < 100),
            "green background"
        );
        // Long names are shortened.
        let long = render(&font, &"x".repeat(200), 20.0, Rgba(0, 0, 0, 255), false).unwrap();
        assert!(long.width() < 1000);
    }
}
