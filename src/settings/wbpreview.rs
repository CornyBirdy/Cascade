//! The little pictures on the widget bank's tiles: what each widget looks
//! like, drawn small with made-up readings (Settings has none of the live
//! data), in the panel's dark-card look. Taskbar-only widgets are shown as
//! their pill on a strip of bar instead.

use super::{tile_glyph, tile_icon};
use crate::gfx::{Align, Color, Fonts, Painter};

type Rect = (f32, f32, f32, f32);

/// Draws `id`'s picture in `r`; `glyph` is a package widget's own icon,
/// `a` how faded it is, `accent` the theme colour meters are drawn in.
pub(super) fn draw(p: &Painter, f: &Fonts, id: &str, glyph: Option<u32>, r: Rect, a: f32, accent: Color) {
    let (x, y, w, h) = r;
    let white = |v: f32| Color::white(v * a);
    let acc = accent.alpha(a);
    // The card itself, as the panel draws one.
    let taskbar = matches!(id, "desktops" | "lang" | "widgets");
    if taskbar {
        // A strip of bar with the widget's pill on it.
        let (by, bh) = (y + h / 2.0 - 13.0, 26.0);
        p.rrect(x, by, w, bh, bh / 2.0, Color(0.13, 0.14, 0.16, a));
        p.stroke_rrect(x + 0.5, by + 0.5, w - 1.0, bh - 1.0, bh / 2.0, white(0.08), 1.0);
        let (px, pw) = (x + w / 2.0 - 34.0, 68.0);
        p.rrect(px, by + 4.0, pw, bh - 8.0, (bh - 8.0) / 2.0, white(0.10));
        let cy = by + bh / 2.0;
        match id {
            "desktops" => {
                for i in 0..3 {
                    let dx = px + 9.0 + i as f32 * 15.0;
                    let on = i == 0;
                    p.rrect(dx, cy - 5.0, 12.0, 10.0, 2.0, if on { acc } else { white(0.30) });
                }
                p.text("+", &f.small, px + pw - 16.0, by, 12.0, bh, Align::Center, white(0.6));
            }
            "lang" => {
                tile_icon(p, "lang", px + 15.0, cy, white(0.85));
                p.text("ENG", &f.label, px + 26.0, by, pw - 30.0, bh, Align::Left, white(0.9));
            }
            _ => {
                if let Some(c) = tile_glyph("widgets") {
                    p.glyph_at(c as u32, px + 15.0, cy, 11.0, white(0.85));
                }
                p.text("16\u{b0}", &f.label, px + 26.0, by, pw - 30.0, bh, Align::Left, white(0.9));
            }
        }
        // Dimmed neighbours along the bar.
        for dx in [x + 14.0, x + w - 14.0] {
            p.circle(dx, cy, 4.0, white(0.18));
        }
        return;
    }
    let radius = 8.0;
    p.rrect(x, y, w, h, radius, Color(0.10, 0.11, 0.13, 0.95 * a));
    p.rrect(x, y, w, h, radius, white(0.04));
    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, radius, white(0.08), 1.0);
    p.clip(x, y, w, h);
    let (ix, iy, iw, ih) = (x + 8.0, y + 6.0, w - 16.0, h - 12.0);
    let small = &f.small;
    match id {
        "music" | "media" => {
            let s = ih;
            p.gradient_rrect(ix, iy, s, s, 4.0, &[(0.0, accent.alpha(0.9 * a)), (1.0, Color(0.30, 0.18, 0.45, a))]);
            tile_icon(p, "music", ix + s / 2.0, iy + s / 2.0, white(0.8));
            let tx = ix + s + 8.0;
            let tw = iw - s - 8.0;
            p.rrect(tx, iy + 2.0, tw * 0.75, 5.0, 2.5, white(0.75));
            p.rrect(tx, iy + 11.0, tw * 0.45, 4.0, 2.0, white(0.35));
            meter(p, tx, iy + 21.0, tw, 0.35, white(0.15), white(0.7));
            let cy = iy + ih - 6.0;
            for (i, g) in [0xE892_u32, 0xE768, 0xE893].into_iter().enumerate() {
                p.glyph_at(g, tx + tw * (0.2 + 0.3 * i as f32), cy, if i == 1 { 11.0 } else { 9.0 }, white(0.85));
            }
        }
        "weather" => {
            crate::ui::weather_icon(p, ix + 16.0, iy + ih / 2.0, 26.0, 0, true, a);
            p.text("16\u{b0}", &f.title, ix + 36.0, iy, 50.0, ih * 0.62, Align::Left, white(0.95));
            p.text("Clear", small, ix + 36.0, iy + ih * 0.55, 60.0, ih * 0.45, Align::Left, white(0.55));
            p.text("H 18\u{b0}  L 12\u{b0}", small, ix, iy, iw, 14.0, Align::Right, white(0.45));
        }
        "system" => {
            let rows = [
                ("CPU", 3, accent),
                ("RAM", 7, Color(0.62, 0.48, 0.95, 1.0)),
                ("GPU", 11, Color(0.38, 0.80, 0.55, 1.0)),
            ];
            let rh = ih / 3.0;
            for (k, (name, seed, c)) in rows.into_iter().enumerate() {
                let ry = iy + k as f32 * rh;
                p.text(name, small, ix, ry, 28.0, rh, Align::Left, white(0.6));
                spark(p, (ix + 30.0, ry + 2.0, iw - 30.0, rh - 4.0), seed, c.alpha(a));
            }
        }
        "cpu" | "ram" | "gpu" => {
            let (name, value, frac, seed) = match id {
                "cpu" => ("CPU", "24%", 0.24, 5),
                "ram" => ("Memory", "12.8 GB", 0.40, 9),
                _ => ("GPU", "9%  45\u{b0}C", 0.09, 13),
            };
            p.text(name, small, ix, iy, iw, 14.0, Align::Left, white(0.7));
            p.text(value, small, ix, iy, iw, 14.0, Align::Right, white(0.9));
            meter(p, ix, iy + 18.0, iw, frac, white(0.12), acc);
            spark(p, (ix, iy + 25.0, iw, ih - 25.0), seed, acc);
        }
        "net" => {
            p.text("\u{2193} 2.1 MB/s", small, ix, iy, iw, 14.0, Align::Left, white(0.8));
            p.text("\u{2191} 640 KB/s", small, ix, iy, iw, 14.0, Align::Right, white(0.55));
            spark(p, (ix, iy + 17.0, iw, ih - 17.0), 21, acc);
            spark(p, (ix, iy + 25.0, iw, ih - 25.0), 4, white(0.45));
        }
        "clock" => {
            let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
            let hour = match t.wHour % 12 {
                0 => 12,
                h => h,
            };
            let time = format!("{}:{:02}", hour, t.wMinute);
            let face = (ix + ih / 2.0, iy + ih / 2.0, ih / 2.0 - 1.0);
            p.stroke_circle(face.0, face.1, face.2, white(0.6), 1.3);
            let tau = std::f32::consts::TAU;
            let m = t.wMinute as f32 / 60.0;
            let hr = ((t.wHour % 12) as f32 + m) / 12.0;
            for (turn, len, wid) in [(hr, 0.5, 1.8), (m, 0.78, 1.3)] {
                let ang = turn * tau - tau / 4.0;
                let (ex, ey) = (face.0 + ang.cos() * face.2 * len, face.1 + ang.sin() * face.2 * len);
                p.line(face.0, face.1, ex, ey, white(0.9), wid);
            }
            p.circle(face.0, face.1, 1.6, acc);
            p.text(&time, &f.title, ix + ih + 8.0, iy, iw - ih - 8.0, ih, Align::Left, white(0.95));
        }
        "notifications" => {
            for k in 0..2 {
                let ry = iy + k as f32 * (ih / 2.0);
                p.rrect(ix, ry + 1.0, 14.0, 14.0, 3.0, if k == 0 { acc } else { white(0.25) });
                p.rrect(ix + 20.0, ry + 3.0, iw * 0.55, 4.0, 2.0, white(0.75));
                p.rrect(ix + 20.0, ry + 11.0, iw * 0.4, 3.5, 1.75, white(0.32));
                p.glyph_at(0xE711, ix + iw - 4.0, ry + 8.0, 7.0, white(0.4));
            }
        }
        "calendar" => {
            p.text("December", small, ix, iy - 2.0, iw, 13.0, Align::Left, white(0.75));
            let (cols, rows) = (7, 4);
            let (cw, chh) = (iw / cols as f32, (ih - 13.0) / rows as f32);
            for row in 0..rows {
                for col in 0..cols {
                    let (cx, cy) = (ix + (col as f32 + 0.5) * cw, iy + 13.0 + (row as f32 + 0.5) * chh);
                    if row == 3 && col == 3 {
                        p.circle(cx, cy, (chh / 2.0).min(5.0), acc);
                    } else {
                        p.circle(cx, cy, 1.4, white(if col >= 5 { 0.3 } else { 0.55 }));
                    }
                }
            }
        }
        "focus" => {
            let (cx, cy, rad) = (ix + ih / 2.0, iy + ih / 2.0, ih / 2.0 - 3.0);
            p.stroke_circle(cx, cy, rad, white(0.15), 3.0);
            let tau = std::f32::consts::TAU;
            p.arc(cx, cy, rad, -tau / 4.0, -tau / 4.0 + tau * 0.62, acc, 3.0);
            p.text("Focus", small, ix + ih + 8.0, iy + 2.0, iw - ih - 8.0, 14.0, Align::Left, white(0.6));
            p.text("15:32", &f.title, ix + ih + 8.0, iy + 14.0, iw - ih - 8.0, ih - 14.0, Align::Left, white(0.95));
        }
        "timer" => {
            p.text("05:00", &f.title, ix, iy, iw, ih * 0.6, Align::Center, white(0.95));
            let (bw, bh) = (34.0, 16.0);
            let by = iy + ih - bh;
            p.rrect(ix + iw / 2.0 - bw - 3.0, by, bw, bh, bh / 2.0, acc);
            p.glyph_at(0xE768, ix + iw / 2.0 - bw / 2.0 - 3.0, by + bh / 2.0, 8.0, white(0.95));
            p.rrect(ix + iw / 2.0 + 3.0, by, bw, bh, bh / 2.0, white(0.12));
            p.glyph_at(0xE72C, ix + iw / 2.0 + 3.0 + bw / 2.0, by + bh / 2.0, 8.0, white(0.85));
        }
        "clocks" => {
            let names = [("London", 0.12), ("Tokyo", 0.55)];
            let half = iw / 2.0;
            for (k, (name, turn)) in names.into_iter().enumerate() {
                let cx = ix + half * k as f32 + half / 2.0;
                let rad = (ih - 14.0) / 2.0;
                let cy = iy + rad;
                p.stroke_circle(cx, cy, rad, white(0.55), 1.2);
                let tau = std::f32::consts::TAU;
                let ang = turn * tau - tau / 4.0;
                p.line(cx, cy, cx + ang.cos() * rad * 0.55, cy + ang.sin() * rad * 0.55, white(0.9), 1.5);
                p.line(cx, cy, cx, cy - rad * 0.8, white(0.6), 1.0);
                p.text(name, small, cx - half / 2.0, iy + ih - 13.0, half, 13.0, Align::Center, white(0.6));
            }
        }
        "clipboard" => {
            for k in 0..3 {
                let ry = iy + k as f32 * (ih / 3.0);
                p.rrect(ix, ry + 2.0, iw, ih / 3.0 - 4.0, 3.0, white(if k == 0 { 0.10 } else { 0.05 }));
                p.rrect(ix + 6.0, ry + ih / 6.0 - 1.5, iw * [0.6, 0.45, 0.7][k], 3.0, 1.5, white(0.5));
            }
        }
        "phone" => {
            let (pw, ph) = (ih * 0.5, ih);
            p.stroke_rrect(ix + 2.0, iy, pw, ph, 4.0, white(0.7), 1.3);
            p.rrect(ix + 2.0 + pw / 2.0 - 4.0, iy + 3.0, 8.0, 2.0, 1.0, white(0.5));
            let tx = ix + pw + 12.0;
            p.text("Galaxy", small, tx, iy, iw - pw - 12.0, 14.0, Align::Left, white(0.85));
            meter(p, tx, iy + 20.0, iw - pw - 40.0, 0.78, white(0.12), Color(0.42, 0.84, 0.52, a));
            p.text("78%", small, tx, iy + 14.0, iw - pw - 12.0, 14.0, Align::Right, white(0.6));
            p.text("Connected", small, tx, iy + ih - 14.0, iw - pw - 12.0, 14.0, Align::Left, white(0.45));
        }
        "storage" => {
            let drives = [("C:", 0.62), ("D:", 0.35), ("E:", 0.81)];
            let rh = ih / 3.0;
            for (k, (name, frac)) in drives.into_iter().enumerate() {
                let ry = iy + k as f32 * rh;
                p.text(name, small, ix, ry, 18.0, rh, Align::Left, white(0.7));
                let c = if frac > 0.8 { Color(0.98, 0.62, 0.30, a) } else { acc };
                meter(p, ix + 20.0, ry + rh / 2.0 - 2.0, iw - 20.0, frac, white(0.12), c);
            }
        }
        "recycle" => {
            if let Some(c) = tile_glyph("recycle") {
                p.glyph_at(c as u32, ix + 12.0, iy + ih / 2.0, 18.0, white(0.85));
            }
            p.text("Recycle Bin", small, ix + 30.0, iy + 2.0, iw - 30.0, 14.0, Align::Left, white(0.85));
            p.text("12 items  340 MB", small, ix + 30.0, iy + 16.0, iw - 30.0, 14.0, Align::Left, white(0.5));
            p.rrect(ix + 30.0, iy + ih - 14.0, 46.0, 14.0, 7.0, white(0.12));
            p.text("Empty", small, ix + 30.0, iy + ih - 14.0, 46.0, 14.0, Align::Center, white(0.8));
        }
        "files" => {
            for k in 0..3 {
                let ry = iy + k as f32 * (ih / 3.0);
                let cy = ry + ih / 6.0;
                let c = [acc, Color(0.98, 0.76, 0.36, a), Color(0.42, 0.70, 0.98, a)][k];
                p.rrect(ix, cy - 5.0, 9.0, 11.0, 1.5, c);
                p.rrect(ix + 15.0, cy - 2.0, iw * [0.55, 0.7, 0.4][k], 4.0, 2.0, white(0.6));
                p.rrect(ix + iw - 18.0, cy - 1.5, 18.0, 3.0, 1.5, white(0.25));
            }
        }
        "printer" => {
            // The camera's picture (a print on the bed), its progress beside it.
            let cw = (ih * 1.25).min(iw * 0.45);
            p.gradient_rrect(ix, iy, cw, ih, 4.0, &[(0.0, Color(0.24, 0.26, 0.30, a)), (1.0, Color(0.08, 0.09, 0.10, a))]);
            p.rrect(ix + cw * 0.32, iy + ih * 0.42, cw * 0.36, ih * 0.42, 2.0, Color(0.92, 0.55, 0.22, a));
            p.rrect(ix + cw * 0.12, iy + ih * 0.84, cw * 0.76, 2.0, 1.0, white(0.35));
            let (tx, tw) = (ix + cw + 8.0, iw - cw - 8.0);
            p.text("42%", &f.title, tx, iy, tw, ih * 0.55, Align::Left, white(0.95));
            p.text("1 h 23 min left", small, tx, iy + ih * 0.5, tw, 14.0, Align::Left, white(0.55));
            meter(p, tx, iy + ih - 5.0, tw, 0.42, white(0.15), acc);
        }
        "deck" => {
            // Save clip, screenshot, the microphone, a game.
            let gap = 4.0;
            let kw = (iw - 3.0 * gap) / 4.0;
            for (k, g) in [0xE714_u32, 0xE722, 0xE720, 0xE7FC].into_iter().enumerate() {
                let kx = ix + k as f32 * (kw + gap);
                p.rrect(kx, iy, kw, ih, 5.0, if k == 2 { Color(1.0, 0.42, 0.42, 0.9 * a) } else { white(0.10) });
                p.glyph_at(g, kx + kw / 2.0, iy + ih / 2.0, 11.0, white(0.9));
            }
        }
        "blank" => {
            // Room left empty: a dashed outline.
            let dash = 6.0;
            let c = white(0.35);
            let mut d = ix;
            while d < ix + iw {
                let e = (d + dash).min(ix + iw);
                p.line(d, iy, e, iy, c, 1.2);
                p.line(d, iy + ih, e, iy + ih, c, 1.2);
                d += dash * 2.0;
            }
            let mut d = iy;
            while d < iy + ih {
                let e = (d + dash).min(iy + ih);
                p.line(ix, d, ix, e, c, 1.2);
                p.line(ix + iw, d, ix + iw, e, c, 1.2);
                d += dash * 2.0;
            }
            p.text("Empty space", small, ix, iy, iw, ih, Align::Center, white(0.45));
        }
        _ => {
            // A package's widget: its icon and a few lines of what it shows.
            let cy = iy + ih / 2.0;
            match glyph.or_else(|| tile_glyph(id).map(|c| c as u32)) {
                Some(g) => p.glyph_at(g, ix + 12.0, cy, 18.0, white(0.85)),
                None => tile_icon(p, id, ix + 12.0, cy, white(0.85)),
            }
            p.rrect(ix + 30.0, iy + 6.0, (iw - 30.0) * 0.7, 5.0, 2.5, white(0.7));
            p.rrect(ix + 30.0, iy + 17.0, (iw - 30.0) * 0.5, 4.0, 2.0, white(0.35));
            p.rrect(ix + 30.0, iy + 27.0, (iw - 30.0) * 0.6, 4.0, 2.0, white(0.35));
        }
    }
    p.unclip();
}

/// The widgets that are a graph wherever they're put.
pub(super) fn has_graph(id: &str) -> bool {
    matches!(id, "system" | "cpu" | "ram" | "gpu" | "net")
}

/// A placed widget's graph on the picture of the PC, in `r`: the lines it
/// has there, one under the other when there's height for them. Nothing for
/// widgets that aren't graphs.
pub(super) fn graph(p: &Painter, id: &str, r: Rect, a: f32, accent: Color) {
    let lines: &[(u32, Color)] = match id {
        "system" => &[(3, accent), (11, Color(0.38, 0.80, 0.55, 1.0)), (7, Color(0.62, 0.48, 0.95, 1.0))],
        "cpu" => &[(5, accent)],
        "ram" => &[(9, accent)],
        "gpu" => &[(13, accent)],
        "net" => &[(21, accent), (4, Color(0.55, 0.57, 0.62, 1.0))],
        _ => return,
    };
    let (x, y, w, h) = r;
    // The network's two share one graph; PC stats' get one each, as many as fit.
    let rows = if id == "system" { ((h / 8.0).floor() as usize).clamp(1, lines.len()) } else { 1 };
    let rh = h / rows as f32;
    for (k, &(seed, c)) in lines.iter().enumerate().take(if id == "net" { 2 } else { rows }) {
        spark(p, (x, y + (k % rows) as f32 * rh + 1.0, w, rh - 2.0), seed, c.alpha(a));
    }
}

/// A level: a track `w` wide at `y`, filled to `frac`.
fn meter(p: &Painter, x: f32, y: f32, w: f32, frac: f32, track: Color, fill: Color) {
    p.rrect(x, y, w, 4.0, 2.0, track);
    p.rrect(x, y, (w * frac.clamp(0.0, 1.0)).max(4.0), 4.0, 2.0, fill);
}

/// A made-up reading over time, the same every time for the same `seed`.
fn spark(p: &Painter, r: Rect, seed: u32, c: Color) {
    let (x, y, w, h) = r;
    if w < 4.0 || h < 2.0 {
        return;
    }
    let n = 16;
    let pts: Vec<(f32, f32)> = (0..n)
        .map(|i| {
            let v = wave(seed, i);
            (x + w * i as f32 / (n - 1) as f32, y + h - v * h)
        })
        .collect();
    p.polyline(&pts, false, c, 1.3);
}

/// 0..1, a smooth-ish wobble for `spark`.
fn wave(seed: u32, i: u32) -> f32 {
    let s = seed as f32;
    let t = i as f32;
    let v = 0.5 + 0.28 * (t * 0.7 + s).sin() + 0.16 * (t * 1.9 + s * 2.3).sin();
    v.clamp(0.05, 0.95)
}

#[cfg(test)]
mod tests {
    use super::wave;

    #[test]
    fn waves_stay_in_the_box() {
        for seed in 0..30 {
            for i in 0..16 {
                let v = wave(seed, i);
                assert!((0.0..=1.0).contains(&v));
            }
        }
    }
}
