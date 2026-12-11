use std::env;
use std::fs;
use std::io::{self, Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::codecs::gif::GifDecoder;
use image::{imageops::FilterType, AnimationDecoder, DynamicImage, GenericImageView, Rgba, RgbaImage};
use serde_json::Value;

use crate::{center_str, fetch_bytes, showdown_slug, term_width, theme_for_types, Rgb, Theme};

static GB_PALETTE_MODE: AtomicBool = AtomicBool::new(false);

const GB_SHADES: [[u8; 3]; 4] = [
    [15, 56, 15],
    [48, 98, 48],
    [139, 172, 15],
    [155, 188, 15],
];

#[allow(dead_code)]
pub fn set_gb_palette(enabled: bool) {
    GB_PALETTE_MODE.store(enabled, Ordering::Relaxed);
}

#[allow(dead_code)]
pub fn is_gb_palette() -> bool {
    GB_PALETTE_MODE.load(Ordering::Relaxed)
}

#[inline]
fn map_retro_rgb(rgb: [u8; 3]) -> [u8; 3] {
    if !is_gb_palette() {
        return rgb;
    }
    let lum = (299 * rgb[0] as u32 + 587 * rgb[1] as u32 + 114 * rgb[2] as u32) / 1000;
    if lum < 64 {
        GB_SHADES[0]
    } else if lum < 128 {
        GB_SHADES[1]
    } else if lum < 192 {
        GB_SHADES[2]
    } else {
        GB_SHADES[3]
    }
}

fn apply_gb_filter_rgba(img: &RgbaImage) -> RgbaImage {
    if !is_gb_palette() {
        return img.clone();
    }
    let mut out = img.clone();
    for p in out.pixels_mut() {
        if p[3] >= 40 {
            let m = map_retro_rgb([p[0], p[1], p[2]]);
            p[0] = m[0];
            p[1] = m[1];
            p[2] = m[2];
        }
    }
    out
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SpriteTint {
    None,
    Burn,
    Poison,
    Frostbite,
    Paralyze,
    Tera,
    HitFlash,
}

fn current_term_dims() -> (usize, usize) {
    crossterm::terminal::size()
        .map(|(w, h)| ((w as usize).max(20), (h as usize).max(12)))
        .or_else(|_| {
            terminal_size::terminal_size()
                .map(|(terminal_size::Width(w), terminal_size::Height(h))| {
                    ((w as usize).max(20), (h as usize).max(12))
                })
                .ok_or(())
        })
        .unwrap_or((80, 24))
}

fn sprites_cache_dir() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_sprites");
    let _ = fs::create_dir_all(&d);
    d
}

fn fnv1a_64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn fetch_cached_bytes(url: &str) -> Option<Vec<u8>> {
    if url.is_empty() {
        return None;
    }
    let ext = if url.to_lowercase().contains(".gif") { "gif" } else { "png" };
    let path = sprites_cache_dir().join(format!("{:016x}.{}", fnv1a_64(url), ext));
    if let Ok(bytes) = fs::read(&path) {
        if !bytes.is_empty() {
            return Some(bytes);
        }
    }
    let bytes = fetch_bytes(url)?;
    let _ = fs::write(&path, &bytes);
    Some(bytes)
}

#[allow(dead_code)]
pub fn detect_terminal_gfx() -> Option<(bool, bool)> {
    if let Ok(pref) = env::var("POKEFACT_GFX") {
        match pref.trim().to_lowercase().as_str() {
            "kitty" => return Some((true, false)),
            "sixel" => return Some((false, true)),
            "text" | "pixel" | "halfblock" | "none" | "off" => return None,
            _ => {}
        }
    }
    let term = env::var("TERM").unwrap_or_default().to_lowercase();
    let term_prog = env::var("TERM_PROGRAM").unwrap_or_default().to_lowercase();
    let is_kitty = env::var("KITTY_WINDOW_ID").is_ok()
        || env::var("WEZTERM_EXECUTABLE").is_ok()
        || term.contains("kitty")
        || term_prog.contains("wezterm")
        || term_prog.contains("ghostty");
    let is_sixel = env::var("WT_SESSION").is_ok()
        || term.contains("sixel")
        || term.contains("foot")
        || term_prog.contains("iterm")
        || term_prog.contains("mintty")
        || env::var("TERMUX_SIXEL")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
    if is_kitty || is_sixel {
        Some((is_kitty, is_sixel))
    } else {
        None
    }
}

#[allow(dead_code)]
pub fn standardized_size_factor(height_m: f32) -> f32 {
    if height_m < 0.70 {
        0.84
    } else if height_m < 1.75 {
        0.93
    } else if height_m < 3.60 {
        1.00
    } else {
        1.08
    }
}

#[allow(dead_code)]
pub fn fit_visual_box(src_w: u32, src_h: u32, max_w: u32, max_h: u32, height_m: f32) -> (u32, u32) {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let mw = max_w.max(4) as f32;
    let mh = max_h.max(4) as f32;
    let norm = (standardized_size_factor(height_m) / 1.08).clamp(0.76, 1.0);
    let aspect = (sw / sh).clamp(0.45, 2.30);
    let target_area = mw * mh * 0.78 * norm * norm;
    let area_h = (target_area / aspect).sqrt();
    let area_w = area_h * aspect;
    let fit_sc = (mw / sw).min(mh / sh);
    let area_sc = (area_w / sw).min(area_h / sh);
    let sc = fit_sc.min(area_sc).max((fit_sc * 0.70).min(fit_sc));
    let fw = (sw * sc).round().clamp(4.0, mw) as u32;
    let fh = (sh * sc).round().clamp(4.0, mh) as u32;
    (fw, fh)
}

/// Computes exact 1:1 square-pixel `(px_w, px_h)` dimensions for seamless half-block rendering
/// (`1 col = 1 pixel wide`, `1 row = 2 pixels tall`). Preserves native 1:1 pixel art whenever
/// the sprite fits cleanly, eliminating blur and distortion on Termux and desktop terminals.
#[allow(dead_code)]
pub fn fit_pixel_box(
    src_w: u32,
    src_h: u32,
    max_cols: usize,
    max_rows: usize,
    height_m: f32,
) -> (u32, u32) {
    let max_px_w = max_cols.max(6) as u32;
    let max_px_h = (max_rows.max(3) * 2) as u32;
    let (mut fw, mut fh) = fit_visual_box(src_w, src_h, max_px_w, max_px_h, height_m);
    // Keep crisp native 1:1 sprite pixels if the sprite already fits well without giant upscaling
    if src_w <= max_px_w && src_h <= max_px_h && fw > src_w && fw < src_w * 2 {
        fw = src_w;
        fh = src_h;
    }
    fw = fw.clamp(4, max_px_w);
    fh = (((fh + 1) / 2) * 2).clamp(4, max_px_h);
    (fw, fh)
}

#[allow(dead_code)]
pub fn fit_quadrant_box(
    src_w: u32,
    src_h: u32,
    max_cols: usize,
    max_rows: usize,
    height_m: f32,
) -> (u32, u32) {
    fit_pixel_box(src_w, src_h, max_cols, max_rows, height_m)
}

#[allow(dead_code)]
pub fn tint_image(img: &DynamicImage, tint: SpriteTint, phase: u8) -> DynamicImage {
    if tint == SpriteTint::None {
        return img.clone();
    }
    let mut rgba = img.to_rgba8();
    let pulse = if phase % 2 == 0 { 0.34f32 } else { 0.18f32 };
    let (tr, tg, tb, strength): (f32, f32, f32, f32) = match tint {
        SpriteTint::None => return img.clone(),
        SpriteTint::Burn => (255.0, 95.0, 30.0, pulse),
        SpriteTint::Poison => (195.0, 65.0, 245.0, pulse),
        SpriteTint::Frostbite => (115.0, 235.0, 255.0, pulse),
        SpriteTint::Paralyze => (255.0, 225.0, 55.0, pulse),
        SpriteTint::Tera => match phase % 4 {
            0 => (255.0, 110.0, 235.0, 0.28),
            1 => (105.0, 235.0, 255.0, 0.28),
            2 => (255.0, 220.0, 115.0, 0.26),
            _ => (185.0, 125.0, 255.0, 0.28),
        },
        SpriteTint::HitFlash => (255.0, 255.0, 255.0, 0.72),
    };
    let inv = 1.0 - strength;
    for p in rgba.pixels_mut() {
        if p[3] < 40 {
            continue;
        }
        p[0] = (p[0] as f32 * inv + tr * strength).round().clamp(0.0, 255.0) as u8;
        p[1] = (p[1] as f32 * inv + tg * strength).round().clamp(0.0, 255.0) as u8;
        p[2] = (p[2] as f32 * inv + tb * strength).round().clamp(0.0, 255.0) as u8;
    }
    DynamicImage::ImageRgba8(rgba)
}

pub fn crop_transparent_img(img: &DynamicImage) -> DynamicImage {
    let (w, h) = img.dimensions();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0, 0);
    for (x, y, p) in img.pixels() {
        if p[3] > 20 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if max_x >= min_x && max_y >= min_y {
        img.crop_imm(min_x, min_y, (max_x - min_x) + 1, (max_y - min_y) + 1)
    } else {
        img.clone()
    }
}

fn premul_resize(src: &RgbaImage, tw: u32, th: u32, filter: FilterType, alpha_cut: u8) -> RgbaImage {
    let (cw, ch) = src.dimensions();
    let mut pm = RgbaImage::new(cw, ch);
    for (x, y, p) in src.enumerate_pixels() {
        let a = p[3] as u32;
        pm.put_pixel(
            x,
            y,
            Rgba([
                ((p[0] as u32 * a + 127) / 255) as u8,
                ((p[1] as u32 * a + 127) / 255) as u8,
                ((p[2] as u32 * a + 127) / 255) as u8,
                p[3],
            ]),
        );
    }
    let resized = DynamicImage::ImageRgba8(pm).resize_exact(tw, th, filter).to_rgba8();
    let mut out = RgbaImage::new(tw, th);
    for (x, y, p) in resized.enumerate_pixels() {
        let a = p[3] as u32;
        if p[3] >= alpha_cut && a > 0 {
            let r = ((p[0] as u32 * 255 + a / 2) / a).min(255) as u8;
            let g = ((p[1] as u32 * 255 + a / 2) / a).min(255) as u8;
            let b = ((p[2] as u32 * 255 + a / 2) / a).min(255) as u8;
            out.put_pixel(x, y, Rgba([r, g, b, 255]));
        } else {
            out.put_pixel(x, y, Rgba([0, 0, 0, 0]));
        }
    }
    out
}

fn integer_scale_nearest(src: &RgbaImage, k: u32) -> RgbaImage {
    let (w, h) = src.dimensions();
    if k <= 1 {
        return src.clone();
    }
    let mut dst = RgbaImage::new(w * k, h * k);
    for y in 0..h {
        for x in 0..w {
            let p = *src.get_pixel(x, y);
            for dy in 0..k {
                for dx in 0..k {
                    dst.put_pixel(x * k + dx, y * k + dy, p);
                }
            }
        }
    }
    dst
}

fn palette_snapped_resample(src: &RgbaImage, tw: u32, th: u32) -> RgbaImage {
    let (cw, ch) = src.dimensions();
    let mut out = RgbaImage::new(tw, th);
    if cw == 0 || ch == 0 {
        return out;
    }
    let sx = cw as f32 / tw.max(1) as f32;
    let sy = ch as f32 / th.max(1) as f32;

    for dy in 0..th {
        let y0 = ((dy as f32 * sy).floor() as u32).min(ch - 1);
        let y1 = (((dy + 1) as f32 * sy).ceil() as u32).clamp(y0 + 1, ch);
        for dx in 0..tw {
            let x0 = ((dx as f32 * sx).floor() as u32).min(cw - 1);
            let x1 = (((dx + 1) as f32 * sx).ceil() as u32).clamp(x0 + 1, cw);
            let total = ((x1 - x0) * (y1 - y0)).max(1);

            let mut opaque: Vec<[u8; 3]> = Vec::with_capacity(total as usize);
            let (mut rs, mut gs, mut bs, mut dark_cnt) = (0u32, 0u32, 0u32, 0u32);
            let mut darkest = ([255u8, 255, 255], u32::MAX);

            for y in y0..y1 {
                for x in x0..x1 {
                    let p = src.get_pixel(x, y);
                    if p[3] >= 45 {
                        let rgb = [p[0], p[1], p[2]];
                        opaque.push(rgb);
                        rs += p[0] as u32;
                        gs += p[1] as u32;
                        bs += p[2] as u32;
                        let lum = (299 * p[0] as u32 + 587 * p[1] as u32 + 114 * p[2] as u32) / 1000;
                        if lum < 48 {
                            dark_cnt += 1;
                        }
                        if lum < darkest.1 {
                            darkest = (rgb, lum);
                        }
                    }
                }
            }

            if opaque.is_empty() || opaque.len() as u32 * 100 < total * 34 {
                out.put_pixel(dx, dy, Rgba([0, 0, 0, 0]));
                continue;
            }
            if dark_cnt * 100 >= opaque.len() as u32 * 40 {
                let d = darkest.0;
                out.put_pixel(dx, dy, Rgba([d[0], d[1], d[2], 255]));
                continue;
            }

            let n = opaque.len() as u32;
            let (ar, ag, ab) = ((rs / n) as i32, (gs / n) as i32, (bs / n) as i32);
            let (mut best_rgb, mut best_d) = (opaque[0], i32::MAX);
            for rgb in opaque {
                let (dr, dg, db) = (rgb[0] as i32 - ar, rgb[1] as i32 - ag, rgb[2] as i32 - ab);
                let d = 2 * dr * dr + 4 * dg * dg + 3 * db * db;
                if d < best_d {
                    best_d = d;
                    best_rgb = rgb;
                }
            }
            out.put_pixel(dx, dy, Rgba([best_rgb[0], best_rgb[1], best_rgb[2], 255]));
        }
    }
    out
}

#[allow(dead_code)]
pub fn resize_pixel_crisp(img: &DynamicImage, target_w: u32, target_h: u32) -> DynamicImage {
    let (cw, ch) = img.dimensions();
    let (tw, th) = (target_w.max(2), target_h.max(2));
    let rgba = img.to_rgba8();

    if cw <= 160 && ch <= 160 {
        if tw == cw && th == ch {
            return DynamicImage::ImageRgba8(rgba);
        }
        if tw >= cw && th >= ch {
            return DynamicImage::ImageRgba8(
                DynamicImage::ImageRgba8(rgba)
                    .resize_exact(tw, th, FilterType::Nearest)
                    .to_rgba8(),
            );
        }
        return DynamicImage::ImageRgba8(palette_snapped_resample(&rgba, tw, th));
    }

    DynamicImage::ImageRgba8(premul_resize(&rgba, tw, th, FilterType::Lanczos3, 115))
}

fn pixelize_artwork_to_sprite(img: &DynamicImage, base_max: u32) -> RgbaImage {
    let (cw, ch) = img.dimensions();
    let rgba = img.to_rgba8();
    if cw <= 128 && ch <= 128 {
        return rgba;
    }
    let sc = (base_max as f32 / cw.max(1) as f32)
        .min(base_max as f32 / ch.max(1) as f32)
        .min(1.0);
    let tw = ((cw as f32 * sc).round() as u32).clamp(16, base_max);
    let th = ((ch as f32 * sc).round() as u32).clamp(16, base_max);
    premul_resize(&rgba, tw, th, FilterType::Triangle, 145)
}

pub fn scale_pixel_art_for_gfx(img: &DynamicImage, max_w: u32, max_h: u32) -> RgbaImage {
    let sprite = apply_gb_filter_rgba(&pixelize_artwork_to_sprite(img, 96));
    let (sw, sh) = sprite.dimensions();
    if sw == 0 || sh == 0 {
        return sprite;
    }
    if sw <= max_w && sh <= max_h {
        let k = (max_w / sw).min(max_h / sh).max(1);
        let fills_well = (sw * k) * 100 >= max_w * 74 || (sh * k) * 100 >= max_h * 74;
        if fills_well {
            integer_scale_nearest(&sprite, k)
        } else {
            let sc = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32);
            let tw = ((sw as f32 * sc).round() as u32).clamp(8, max_w);
            let th = ((sh as f32 * sc).round() as u32).clamp(8, max_h);
            DynamicImage::ImageRgba8(sprite)
                .resize_exact(tw, th, FilterType::Nearest)
                .to_rgba8()
        }
    } else {
        let sc = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32);
        let tw = ((sw as f32 * sc).round() as u32).clamp(8, max_w);
        let th = ((sh as f32 * sc).round() as u32).clamp(8, max_h);
        palette_snapped_resample(&sprite, tw, th)
    }
}

#[allow(dead_code)]
pub fn resize_hq(img: &DynamicImage, target_w: u32, target_h: u32) -> DynamicImage {
    resize_pixel_crisp(img, target_w, target_h)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellStyle {
    Reset,
    Fg([u8; 3]),
    Bg([u8; 3]),
    FgBg([u8; 3], [u8; 3]),
}

#[inline]
fn rgb_close(a: [u8; 3], b: [u8; 3]) -> bool {
    let dr = a[0] as i32 - b[0] as i32;
    let dg = a[1] as i32 - b[1] as i32;
    let db = a[2] as i32 - b[2] as i32;
    2 * dr * dr + 4 * dg * dg + 3 * db * db <= 160
}

#[inline]
fn apply_cell_style(line: &mut String, cur: &mut CellStyle, next: CellStyle) {
    if *cur == next {
        return;
    }
    match next {
        CellStyle::Reset => line.push_str("\x1b[0m"),
        CellStyle::Fg([r, g, b]) => {
            if matches!(*cur, CellStyle::Bg(_) | CellStyle::FgBg(_, _)) {
                line.push_str(&format!("\x1b[0;38;2;{};{};{}m", r, g, b));
            } else {
                line.push_str(&format!("\x1b[38;2;{};{};{}m", r, g, b));
            }
        }
        CellStyle::Bg([r, g, b]) => {
            if matches!(*cur, CellStyle::Fg(_) | CellStyle::FgBg(_, _)) {
                line.push_str(&format!("\x1b[0;48;2;{};{};{}m", r, g, b));
            } else {
                line.push_str(&format!("\x1b[48;2;{};{};{}m", r, g, b));
            }
        }
        CellStyle::FgBg([tr, tg, tb], [br, bg, bb]) => {
            line.push_str(&format!(
                "\x1b[38;2;{};{};{};48;2;{};{};{}m",
                tr, tg, tb, br, bg, bb
            ));
        }
    }
    *cur = next;
}

/// Zero-gridline seamless retro pixel renderer.
/// Uses canvas-filled background spaces (`\x1b[48;2;r;g;bm `) whenever top & bottom pixels match
/// so Termux & desktop terminals draw edge-to-edge solid pixels with ZERO font gridlines, and
/// crisp `▀`/`▄` half-blocks on color boundaries for true 1:1 Game Boy / GBA pixel art.
pub fn render_image_seamless(img: &DynamicImage, silhouette: bool) -> (usize, Vec<String>) {
    let (fw, fh) = img.dimensions();
    let sil_col: [u8; 3] = if is_gb_palette() { GB_SHADES[0] } else { [45, 52, 70] };
    let mut rows = Vec::with_capacity(((fh + 1) / 2) as usize);

    for y in (0..fh).step_by(2) {
        let mut line = String::with_capacity((fw as usize) * 14);
        let mut style = CellStyle::Reset;

        for x in 0..fw {
            let top = img.get_pixel(x, y);
            let bot = if y + 1 < fh {
                img.get_pixel(x, y + 1)
            } else {
                Rgba([0, 0, 0, 0])
            };
            let t_op = top[3] >= 45;
            let b_op = bot[3] >= 45;

            let tc = if silhouette {
                sil_col
            } else {
                map_retro_rgb([top[0], top[1], top[2]])
            };
            let bc = if silhouette {
                sil_col
            } else {
                map_retro_rgb([bot[0], bot[1], bot[2]])
            };

            match (t_op, b_op) {
                (false, false) => {
                    apply_cell_style(&mut line, &mut style, CellStyle::Reset);
                    line.push(' ');
                }
                (true, false) => {
                    apply_cell_style(&mut line, &mut style, CellStyle::Fg(tc));
                    line.push('▀');
                }
                (false, true) => {
                    apply_cell_style(&mut line, &mut style, CellStyle::Fg(bc));
                    line.push('▄');
                }
                (true, true) => {
                    if rgb_close(tc, bc) {
                        let avg = [
                            ((tc[0] as u16 + bc[0] as u16) / 2) as u8,
                            ((tc[1] as u16 + bc[1] as u16) / 2) as u8,
                            ((tc[2] as u16 + bc[2] as u16) / 2) as u8,
                        ];
                        apply_cell_style(&mut line, &mut style, CellStyle::Bg(avg));
                        line.push(' ');
                    } else {
                        apply_cell_style(&mut line, &mut style, CellStyle::FgBg(tc, bc));
                        line.push('▀');
                    }
                }
            }
        }
        if style != CellStyle::Reset {
            line.push_str("\x1b[0m");
        }
        rows.push(line);
    }
    (fw as usize, rows)
}

#[allow(dead_code)]
pub fn render_image_quadrant(img: &DynamicImage, silhouette: bool) -> (usize, Vec<String>) {
    render_image_seamless(img, silhouette)
}

#[allow(dead_code)]
pub fn render_image_halfblock(img: &DynamicImage, silhouette: bool) -> (usize, Vec<String>) {
    render_image_seamless(img, silhouette)
}

fn render_rgba_lines(img: &DynamicImage, max_cols: u32, silhouette: bool) -> (usize, Vec<String>) {
    let cropped = crop_transparent_img(img);
    let (cw, ch) = cropped.dimensions();
    let mc = max_cols.max(8) as usize;
    let mr = (mc / 2).max(6);
    let (px_w, px_h) = fit_pixel_box(cw, ch, mc, mr, 1.8);
    let final_img = resize_pixel_crisp(&cropped, px_w, px_h);
    render_image_seamless(&final_img, silhouette)
}

pub fn render_sprite_lines(img_bytes: &[u8], max_width: u32, silhouette: bool) -> (usize, Vec<String>) {
    match image::load_from_memory(img_bytes) {
        Ok(i) => render_rgba_lines(&i, max_width, silhouette),
        Err(_) => (14, vec!["[Sprite Error]".to_string()]),
    }
}

pub fn decode_gif_hq(bytes: &[u8], max_frames: usize) -> Vec<(DynamicImage, u64)> {
    if let Ok(decoder) = GifDecoder::new(Cursor::new(bytes)) {
        if let Ok(frames) = decoder.into_frames().collect_frames() {
            if !frames.is_empty() {
                let step = (frames.len() / max_frames.max(1)).max(1);
                let mut raw = Vec::new();
                let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0u32, 0u32);
                for (i, f) in frames.into_iter().enumerate() {
                    if i % step != 0 {
                        continue;
                    }
                    let (num, den) = f.delay().numer_denom_ms();
                    let base_d = if den == 0 || num == 0 { 60 } else { (num / den) as u64 };
                    let delay = (base_d.clamp(25, 180) * step as u64).clamp(40, 220);
                    let dyn_img = DynamicImage::ImageRgba8(f.into_buffer());
                    for (x, y, p) in dyn_img.pixels() {
                        if p[3] > 20 {
                            min_x = min_x.min(x);
                            min_y = min_y.min(y);
                            max_x = max_x.max(x);
                            max_y = max_y.max(y);
                        }
                    }
                    raw.push((dyn_img, delay));
                    if raw.len() >= max_frames {
                        break;
                    }
                }
                if !raw.is_empty() {
                    let (cx, cy, cw, ch) = if max_x >= min_x && max_y >= min_y {
                        (min_x, min_y, (max_x - min_x) + 1, (max_y - min_y) + 1)
                    } else {
                        let (w, h) = raw[0].0.dimensions();
                        (0, 0, w.max(1), h.max(1))
                    };
                    return raw.into_iter().map(|(im, d)| (im.crop_imm(cx, cy, cw, ch), d)).collect();
                }
            }
        }
    }
    if let Ok(img) = image::load_from_memory(bytes) {
        return vec![(crop_transparent_img(&img), 160)];
    }
    vec![]
}

fn synthesize_idle_anim(img: DynamicImage) -> Vec<(DynamicImage, u64)> {
    let base = pixelize_artwork_to_sprite(&img, 96);
    let (w, h) = base.dimensions();
    let pad_h = h + 2;
    let shifts: [(u32, u64); 4] = [(2, 220), (1, 135), (0, 210), (1, 135)];
    shifts
        .iter()
        .map(|&(y_off, d)| {
            let mut canvas = RgbaImage::from_pixel(w, pad_h, Rgba([0, 0, 0, 0]));
            for (x, y, p) in base.enumerate_pixels() {
                if p[3] >= 40 {
                    canvas.put_pixel(x, y + y_off, *p);
                }
            }
            (DynamicImage::ImageRgba8(canvas), d)
        })
        .collect()
}

fn showdown_slug_variants(raw_slug: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_u = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    push_u(showdown_slug(raw_slug));

    let low = raw_slug.trim().to_lowercase();
    if let Some((head, tail)) = low.split_once('-') {
        let h: String = head.chars().filter(|c| c.is_alphanumeric()).collect();
        let mut t_clean = tail.to_string();
        for trim_suf in [
            "-mask", "-plumage", "-breed", "-form", "-cloak", "-mode", "-style", "-size",
            "-drive", "-standard", "-incarnate", "-altered", "-disguised", "-shield",
            "-normal", "-ordinary", "-amped", "-aria", "-solo", "-midday", "-baile",
            "-red-striped", "-average", "-male", "-single-strike",
        ] {
            if let Some(stripped) = t_clean.strip_suffix(trim_suf) {
                t_clean = stripped.to_string();
                break;
            }
        }
        let t_flat: String = t_clean.chars().filter(|c| c.is_alphanumeric()).collect();
        if !h.is_empty() && !t_flat.is_empty() {
            push_u(format!("{}-{}", h, t_flat));
        }
        let tail_all: String = tail.chars().filter(|c| c.is_alphanumeric()).collect();
        if !h.is_empty() && !tail_all.is_empty() {
            push_u(format!("{}-{}", h, tail_all));
        }
        if !h.is_empty()
            && matches!(
                tail,
                "incarnate" | "standard" | "altered" | "land" | "normal" | "ordinary" | "plant"
                    | "aria" | "red-striped" | "midday" | "solo" | "disguised" | "amped" | "ice"
                    | "full-belly" | "single-strike" | "male" | "50" | "average" | "baile"
                    | "green-plumage" | "curly" | "two-segment" | "family-of-four" | "zero"
                    | "teal-mask"
            )
        {
            push_u(h);
        }
    }
    out
}

pub fn fetch_first_image(urls: &[String]) -> Option<DynamicImage> {
    for url in urls {
        if url.is_empty() {
            continue;
        }
        if let Some(bytes) = fetch_cached_bytes(url) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                return Some(crop_transparent_img(&img));
            }
        }
    }
    None
}

pub fn pixel_sprite_candidates(
    raw_slug: &str,
    primary_fallback: &str,
    secondary_fallback: &str,
    shiny: bool,
) -> Vec<String> {
    let mut urls = Vec::new();
    for sd in showdown_slug_variants(raw_slug) {
        if shiny {
            urls.push(format!("https://play.pokemonshowdown.com/sprites/gen5-shiny/{}.png", sd));
        } else {
            urls.push(format!("https://play.pokemonshowdown.com/sprites/gen5/{}.png", sd));
        }
    }
    if !primary_fallback.is_empty() {
        urls.push(primary_fallback.to_string());
    }
    if !secondary_fallback.is_empty() && secondary_fallback != primary_fallback {
        urls.push(secondary_fallback.to_string());
    }
    urls
}

#[allow(dead_code)]
pub fn fetch_battle_frames_unified(
    data: &Value,
    back: bool,
    shiny: bool,
    max_frames: usize,
    prefer_2d_crisp: bool,
) -> Vec<(DynamicImage, u64)> {
    let raw_slug = data["raw_slug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| data["name"].as_str())
        .unwrap_or("");
    let slugs = showdown_slug_variants(raw_slug);
    let form_id = data["form_id"].as_i64().unwrap_or(data["id"].as_i64().unwrap_or(0));

    if prefer_2d_crisp {
        let mut g2d: Vec<String> = Vec::new();
        let mut push_g = |u: String| {
            if !u.is_empty() && !g2d.contains(&u) {
                g2d.push(u);
            }
        };
        if back {
            for sd in &slugs {
                push_g(if shiny {
                    format!("https://play.pokemonshowdown.com/sprites/gen5ani-back-shiny/{}.gif", sd)
                } else {
                    format!("https://play.pokemonshowdown.com/sprites/gen5ani-back/{}.gif", sd)
                });
            }
        } else {
            for sd in &slugs {
                push_g(if shiny {
                    format!("https://play.pokemonshowdown.com/sprites/gen5ani-shiny/{}.gif", sd)
                } else {
                    format!("https://play.pokemonshowdown.com/sprites/gen5ani/{}.gif", sd)
                });
            }
            if !shiny {
                if let Some(u) = data["animated_sprite"].as_str().filter(|s| !s.is_empty()) {
                    push_g(u.to_string());
                }
            }
        }
        for url in g2d {
            if let Some(bytes) = fetch_cached_bytes(&url) {
                let frames = decode_gif_hq(&bytes, max_frames);
                if frames.len() > 1 {
                    return frames;
                }
            }
        }

        let mut s2d: Vec<String> = Vec::new();
        let mut push_s = |u: String| {
            if !u.is_empty() && !s2d.contains(&u) {
                s2d.push(u);
            }
        };
        if back {
            for sd in &slugs {
                push_s(if shiny {
                    format!("https://play.pokemonshowdown.com/sprites/gen5-back-shiny/{}.png", sd)
                } else {
                    format!("https://play.pokemonshowdown.com/sprites/gen5-back/{}.png", sd)
                });
            }
            push_s(if shiny {
                format!("https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/back/shiny/{}.png", form_id)
            } else {
                format!("https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/back/{}.png", form_id)
            });
            if let Some(img) = fetch_first_image(&s2d) {
                return synthesize_idle_anim(img);
            }
            let mut front_2d: Vec<String> = Vec::new();
            for sd in &slugs {
                front_2d.push(if shiny {
                    format!("https://play.pokemonshowdown.com/sprites/gen5-shiny/{}.png", sd)
                } else {
                    format!("https://play.pokemonshowdown.com/sprites/gen5/{}.png", sd)
                });
            }
            if let Some(u) = data[if shiny { "shiny_sprite" } else { "normal_sprite" }]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                front_2d.push(u.to_string());
            }
            if let Some(img) = fetch_first_image(&front_2d) {
                return synthesize_idle_anim(img.fliph());
            }
        } else {
            for sd in &slugs {
                push_s(if shiny {
                    format!("https://play.pokemonshowdown.com/sprites/gen5-shiny/{}.png", sd)
                } else {
                    format!("https://play.pokemonshowdown.com/sprites/gen5/{}.png", sd)
                });
            }
            if let Some(u) = data[if shiny { "shiny_sprite" } else { "normal_sprite" }]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                push_s(u.to_string());
            }
            if let Some(img) = fetch_first_image(&s2d) {
                return synthesize_idle_anim(img);
            }
        }
    }

    let mut gif_urls: Vec<String> = Vec::new();
    let mut push_g = |u: String| {
        if !u.is_empty() && !gif_urls.contains(&u) {
            gif_urls.push(u);
        }
    };
    if back {
        if shiny {
            for sd in &slugs {
                push_g(format!("https://play.pokemonshowdown.com/sprites/gen5ani-back-shiny/{}.gif", sd));
            }
            for sd in &slugs {
                push_g(format!("https://play.pokemonshowdown.com/sprites/ani-back-shiny/{}.gif", sd));
            }
        } else {
            for sd in &slugs {
                push_g(format!("https://play.pokemonshowdown.com/sprites/gen5ani-back/{}.gif", sd));
            }
            for sd in &slugs {
                push_g(format!("https://play.pokemonshowdown.com/sprites/ani-back/{}.gif", sd));
            }
        }
    }
    if shiny {
        for sd in &slugs {
            push_g(format!("https://play.pokemonshowdown.com/sprites/gen5ani-shiny/{}.gif", sd));
        }
        for sd in &slugs {
            push_g(format!("https://play.pokemonshowdown.com/sprites/ani-shiny/{}.gif", sd));
        }
    } else {
        for sd in &slugs {
            push_g(format!("https://play.pokemonshowdown.com/sprites/gen5ani/{}.gif", sd));
        }
        if !back {
            if let Some(u) = data["animated_sprite"].as_str().filter(|s| !s.is_empty()) {
                push_g(u.to_string());
            }
        }
        for sd in &slugs {
            push_g(format!("https://play.pokemonshowdown.com/sprites/ani/{}.gif", sd));
        }
    }

    for url in gif_urls {
        if let Some(bytes) = fetch_cached_bytes(&url) {
            let frames = decode_gif_hq(&bytes, max_frames);
            if frames.len() > 1 {
                return frames;
            }
        }
    }

    let mut static_urls: Vec<String> = Vec::new();
    let mut push_s = |u: String| {
        if !u.is_empty() && !static_urls.contains(&u) {
            static_urls.push(u);
        }
    };
    if back {
        if shiny {
            for sd in &slugs {
                push_s(format!("https://play.pokemonshowdown.com/sprites/gen5-back-shiny/{}.png", sd));
            }
            push_s(format!(
                "https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/back/shiny/{}.png",
                form_id
            ));
        } else {
            for sd in &slugs {
                push_s(format!("https://play.pokemonshowdown.com/sprites/gen5-back/{}.png", sd));
            }
            push_s(format!(
                "https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/back/{}.png",
                form_id
            ));
        }
    }
    if shiny {
        for sd in &slugs {
            push_s(format!("https://play.pokemonshowdown.com/sprites/gen5-shiny/{}.png", sd));
        }
        if let Some(u) = data["shiny_sprite"].as_str() {
            push_s(u.to_string());
        }
        if let Some(u) = data["hd_artwork_shiny"].as_str() {
            push_s(u.to_string());
        }
    } else {
        for sd in &slugs {
            push_s(format!("https://play.pokemonshowdown.com/sprites/gen5/{}.png", sd));
        }
        if let Some(u) = data["normal_sprite"].as_str() {
            push_s(u.to_string());
        }
        if let Some(u) = data["hd_artwork"].as_str() {
            push_s(u.to_string());
        }
    }

    if let Some(img) = fetch_first_image(&static_urls) {
        return synthesize_idle_anim(img);
    }
    vec![]
}

pub fn fetch_animated_form_frames(
    data: &Value,
    back: bool,
    shiny: bool,
    max_frames: usize,
) -> Vec<(DynamicImage, u64)> {
    // Always prioritize crisp 2D Nintendo Gen 5 pixel sprites for authentic retro game feel
    fetch_battle_frames_unified(data, back, shiny, max_frames, true)
}

pub fn vs_emblem(max_w: usize, max_h: usize) -> (usize, Vec<&'static str>) {
    if max_w >= 17 && max_h >= 11 {
        (
            15,
            vec![
                "██   ██  ██████",
                "██   ██ ██     ",
                "██   ██ ██     ",
                "██   ██  █████ ",
                " ██ ██       ██",
                "  ███        ██",
                "   █    ██████ ",
            ],
        )
    } else if max_w >= 13 && max_h >= 7 {
        (
            11,
            vec![
                "█   █ █████",
                "█   █ █    ",
                "█   █ █████",
                " █ █      █",
                "  █   █████",
            ],
        )
    } else if max_w >= 10 && max_h >= 3 {
        (
            10,
            vec![
                "█   █ █▀▀▀",
                "▀▄ ▄▀ ▀▀▀█",
                " ▀▄▀  ▄▄▄█",
            ],
        )
    } else {
        (6, vec!["◄ VS ►"])
    }
}

#[allow(dead_code)]
pub fn print_sprite_grid(sprites: &[(String, usize, Vec<String>)], theme: Theme) {
    if sprites.is_empty() {
        return;
    }
    let tw = term_width();
    let max_sprite_w = sprites
        .iter()
        .map(|(l, w, _)| (*w).max(l.chars().count()))
        .max()
        .unwrap_or(32);
    let cell_w = max_sprite_w.min(tw.saturating_sub(4)).max(24);
    let gap = if tw >= 120 { 6 } else { 4 };
    let cols = if tw < 96 {
        1
    } else {
        ((tw.saturating_sub(4)) / (cell_w + gap)).max(1)
    };

    if cols == 1 {
        for (i, (label, sw, lines)) in sprites.iter().enumerate() {
            let c = if i % 2 == 0 { theme.primary } else { theme.secondary };
            println!("{}\n", center_str(label, tw).truecolor(c.0, c.1, c.2).bold());
            let left_p = " ".repeat(tw.saturating_sub(*sw) / 2);
            for line in lines {
                println!("{}{}", left_p, line);
            }
            println!();
        }
        return;
    }

    for chunk in sprites.chunks(cols) {
        let row_w = chunk.len() * cell_w + chunk.len().saturating_sub(1) * gap;
        let margin = " ".repeat(tw.saturating_sub(row_w) / 2);
        print!("{}", margin);
        for (i, (label, _, _)) in chunk.iter().enumerate() {
            let c = if i % 2 == 0 { theme.primary } else { theme.secondary };
            print!("{}", center_str(label, cell_w).truecolor(c.0, c.1, c.2).bold());
            if i + 1 < chunk.len() {
                print!("{}", " ".repeat(gap));
            }
        }
        println!("\n");
        let max_h = chunk.iter().map(|(_, _, lines)| lines.len()).max().unwrap_or(0);
        for row_i in 0..max_h {
            print!("{}", margin);
            for (ci, (_, sw, lines)) in chunk.iter().enumerate() {
                let top_pad = max_h - lines.len();
                if row_i < top_pad {
                    print!("{}", " ".repeat(cell_w));
                } else {
                    let lp = (cell_w.saturating_sub(*sw)) / 2;
                    print!(
                        "{}{}{}",
                        " ".repeat(lp),
                        lines[row_i - top_pad],
                        " ".repeat(cell_w.saturating_sub(*sw + lp))
                    );
                }
                if ci + 1 < chunk.len() {
                    print!("{}", " ".repeat(gap));
                }
            }
            println!();
        }
        println!();
    }
}

#[allow(dead_code)]
pub fn print_vs_sprites(
    l1: &str,
    w1: usize,
    lines1: &[String],
    c1: Rgb,
    l2: &str,
    w2: usize,
    lines2: &[String],
    c2: Rgb,
) {
    let tw = term_width();
    let gold = (255, 215, 70);
    let cell1 = w1.max(l1.chars().count()).max(18);
    let cell2 = w2.max(l2.chars().count()).max(18);
    let max_sp_h = lines1.len().max(lines2.len());
    let avail_mid = tw.saturating_sub(cell1 + cell2 + 6);
    let (vs_w, vs_badge) = vs_emblem(avail_mid, max_sp_h);

    if cell1 + cell2 + vs_w + 6 <= tw {
        let total_w = cell1 + vs_w + cell2 + 4;
        let margin = " ".repeat(tw.saturating_sub(total_w) / 2);
        println!(
            "{}{}  {}  {}\n",
            margin,
            center_str(l1, cell1).truecolor(c1.0, c1.1, c1.2).bold(),
            " ".repeat(vs_w),
            center_str(l2, cell2).truecolor(c2.0, c2.1, c2.2).bold()
        );
        let max_h = max_sp_h.max(vs_badge.len());
        let vs_start = (max_h.saturating_sub(vs_badge.len())) / 2;
        for r in 0..max_h {
            let (p1_top, p2_top) = (max_h - lines1.len(), max_h - lines2.len());
            let s1 = if r < p1_top {
                " ".repeat(cell1)
            } else {
                let lp = (cell1.saturating_sub(w1)) / 2;
                format!("{}{}{}", " ".repeat(lp), lines1[r - p1_top], " ".repeat(cell1.saturating_sub(w1 + lp)))
            };
            let s2 = if r < p2_top {
                " ".repeat(cell2)
            } else {
                let lp = (cell2.saturating_sub(w2)) / 2;
                format!("{}{}{}", " ".repeat(lp), lines2[r - p2_top], " ".repeat(cell2.saturating_sub(w2 + lp)))
            };
            let mid = if r >= vs_start && r < vs_start + vs_badge.len() {
                vs_badge[r - vs_start].truecolor(gold.0, gold.1, gold.2).bold().to_string()
            } else {
                " ".repeat(vs_w)
            };
            println!("{}{}  {}  {}", margin, s1, mid, s2);
        }
        println!();
    } else {
        let (_, stack_badge) = vs_emblem(tw.saturating_sub(4), 7);
        println!("{}\n", center_str(l1, tw).truecolor(c1.0, c1.1, c1.2).bold());
        let lp1 = " ".repeat(tw.saturating_sub(w1) / 2);
        for l in lines1 {
            println!("{}{}", lp1, l);
        }
        println!();
        for row in stack_badge {
            println!("{}", center_str(row, tw).truecolor(gold.0, gold.1, gold.2).bold());
        }
        println!();
        println!("{}\n", center_str(l2, tw).truecolor(c2.0, c2.1, c2.2).bold());
        let lp2 = " ".repeat(tw.saturating_sub(w2) / 2);
        for l in lines2 {
            println!("{}{}", lp2, l);
        }
        println!();
    }
}

struct AnimGuard {
    used_stty: bool,
}

impl AnimGuard {
    fn enter() -> Self {
        #[allow(unused_mut)]
        let mut used_stty = false;
        if enable_raw_mode().is_err() {
            #[cfg(unix)]
            {
                use std::process::{Command, Stdio};
                used_stty = Command::new("stty")
                    .args(["-icanon", "-echo", "min", "1", "time", "0"])
                    .stdin(Stdio::inherit())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
            }
        }
        let mut out = io::stdout();
        let _ = write!(out, "\x1b[?1049h\x1b[?25l\x1b[2J");
        let _ = out.flush();
        Self { used_stty }
    }
}

impl Drop for AnimGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        if self.used_stty {
            #[cfg(unix)]
            {
                use std::process::{Command, Stdio};
                let _ = Command::new("stty")
                    .arg("sane")
                    .stdin(Stdio::inherit())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let mut out = io::stdout();
        let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
    }
}

fn encode_sixel_core(img: &RgbaImage, opaque_bg: Option<Rgb>) -> String {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return String::new();
    }
    let h_enc = if opaque_bg.is_some() { ((h + 5) / 6) * 6 } else { h };

    let mut sums = vec![(0u64, 0u64, 0u64, 0u32); 32768];
    for p in img.pixels() {
        if p[3] < 40 {
            continue;
        }
        let idx = (((p[0] as usize) >> 3) << 10) | (((p[1] as usize) >> 3) << 5) | ((p[2] as usize) >> 3);
        let e = &mut sums[idx];
        e.0 += p[0] as u64;
        e.1 += p[1] as u64;
        e.2 += p[2] as u64;
        e.3 += 1;
    }

    let mut initial: Vec<(u8, u8, u8, u32)> = Vec::new();
    for &(rs, gs, bs, c) in &sums {
        if c > 0 {
            initial.push(((rs / c as u64) as u8, (gs / c as u64) as u8, (bs / c as u64) as u8, c));
        }
    }
    if initial.is_empty() && opaque_bg.is_none() {
        return String::new();
    }

    let max_fg = if opaque_bg.is_some() { 254usize } else { 255usize };
    let mut boxes: Vec<Vec<(u8, u8, u8, u32)>> = if initial.is_empty() { vec![] } else { vec![initial] };
    while boxes.len() < max_fg {
        let (mut best_bi, mut best_score, mut best_ch) = (None, 0u64, 0u8);
        for (bi, b) in boxes.iter().enumerate() {
            if b.len() <= 1 {
                continue;
            }
            let (mut r0, mut r1, mut g0, mut g1, mut b0, mut b1) = (255u8, 0u8, 255u8, 0u8, 255u8, 0u8);
            let mut tot = 0u64;
            for &(r, g, bl, c) in b {
                r0 = r0.min(r);
                r1 = r1.max(r);
                g0 = g0.min(g);
                g1 = g1.max(g);
                b0 = b0.min(bl);
                b1 = b1.max(bl);
                tot += c as u64;
            }
            let (dr, dg, db) = ((r1 - r0) as u64, (g1 - g0) as u64, (b1 - b0) as u64);
            let (max_d, ch) = if dr >= dg && dr >= db {
                (dr, 0)
            } else if dg >= db {
                (dg, 1)
            } else {
                (db, 2)
            };
            if max_d == 0 {
                continue;
            }
            let score = max_d * (tot + 32);
            if score > best_score {
                best_score = score;
                best_bi = Some(bi);
                best_ch = ch;
            }
        }
        let Some(bi) = best_bi else { break; };
        let b = &mut boxes[bi];
        match best_ch {
            0 => b.sort_unstable_by_key(|x| x.0),
            1 => b.sort_unstable_by_key(|x| x.1),
            _ => b.sort_unstable_by_key(|x| x.2),
        }
        let half: u64 = b.iter().map(|x| x.3 as u64).sum::<u64>() / 2;
        let (mut acc, mut mid) = (0u64, 1usize);
        for (i, x) in b.iter().enumerate() {
            acc += x.3 as u64;
            if acc >= half {
                mid = (i + 1).clamp(1, b.len() - 1);
                break;
            }
        }
        let right = b.split_off(mid);
        boxes.push(right);
    }

    let mut palette: Vec<(u8, u8, u8)> = Vec::with_capacity(boxes.len() + 1);
    let fg_offset: usize = if let Some(bg) = opaque_bg {
        palette.push(bg);
        1
    } else {
        0
    };
    for b in &boxes {
        let (mut rs, mut gs, mut bs, mut tot) = (0u64, 0u64, 0u64, 0u64);
        for &(r, g, bl, c) in b {
            let cw = c as u64;
            rs += r as u64 * cw;
            gs += g as u64 * cw;
            bs += bl as u64 * cw;
            tot += cw;
        }
        if tot > 0 {
            palette.push(((rs / tot) as u8, (gs / tot) as u8, (bs / tot) as u8));
        }
    }
    if palette.is_empty() {
        return String::new();
    }

    let mut lut = vec![0u8; 32768];
    for (idx, &(rs, gs, bs, c)) in sums.iter().enumerate() {
        if c == 0 {
            continue;
        }
        let (r, g, b) = ((rs / c as u64) as i32, (gs / c as u64) as i32, (bs / c as u64) as i32);
        let (mut best_i, mut best_d) = (fg_offset as u8, i32::MAX);
        for (pi, &(pr, pg, pb)) in palette.iter().enumerate().skip(fg_offset) {
            let (dr, dg, db) = (r - pr as i32, g - pg as i32, b - pb as i32);
            let d = dr * dr + dg * dg + db * db;
            if d < best_d {
                best_d = d;
                best_i = pi as u8;
            }
        }
        lut[idx] = best_i;
    }

    let n_col = palette.len();
    let mut out = String::with_capacity((w * h_enc / 2) as usize);
    out.push_str(&format!("\x1bP0;1q\"1;1;{};{}", w, h_enc));
    for (i, &(r, g, b)) in palette.iter().enumerate() {
        out.push_str(&format!(
            "#{};2;{};{};{}",
            i,
            (r as u32 * 100 + 127) / 255,
            (g as u32 * 100 + 127) / 255,
            (b as u32 * 100 + 127) / 255
        ));
    }

    for band_y in (0..h_enc).step_by(6) {
        let mut used = vec![false; n_col];
        let mut rows: Vec<Vec<(u32, u8)>> = vec![Vec::new(); n_col];
        for x in 0..w {
            let mut col_entries = [(0usize, 0u8); 6];
            let mut col_len = 0usize;
            for bit in 0..6u32 {
                let y = band_y + bit;
                if y >= h_enc {
                    break;
                }
                let ci_opt = if y < h {
                    let p = img.get_pixel(x, y);
                    if p[3] < 40 {
                        if opaque_bg.is_some() { Some(0usize) } else { None }
                    } else {
                        let cell = (((p[0] as usize) >> 3) << 10)
                            | (((p[1] as usize) >> 3) << 5)
                            | ((p[2] as usize) >> 3);
                        Some(lut[cell] as usize)
                    }
                } else if opaque_bg.is_some() {
                    Some(0usize)
                } else {
                    None
                };
                let Some(ci) = ci_opt else { continue; };
                let mask = 1u8 << bit;
                let mut found = false;
                for e in col_entries[..col_len].iter_mut() {
                    if e.0 == ci {
                        e.1 |= mask;
                        found = true;
                        break;
                    }
                }
                if !found {
                    col_entries[col_len] = (ci, mask);
                    col_len += 1;
                }
            }
            for &(ci, mask) in &col_entries[..col_len] {
                used[ci] = true;
                rows[ci].push((x, mask));
            }
        }
        let mut first = true;
        for c in 0..n_col {
            if !used[c] {
                continue;
            }
            if !first {
                out.push('$');
            }
            first = false;
            out.push_str(&format!("#{}", c));
            let rlist = &rows[c];
            let (mut cx, mut idx_r) = (0u32, 0usize);
            while idx_r < rlist.len() {
                let (x, mask) = rlist[idx_r];
                if x > cx {
                    let gap = x - cx;
                    if gap > 3 {
                        out.push_str(&format!("!{}?", gap));
                    } else {
                        for _ in 0..gap {
                            out.push('?');
                        }
                    }
                }
                let mut run = 1u32;
                while idx_r + (run as usize) < rlist.len()
                    && rlist[idx_r + (run as usize)].0 == x + run
                    && rlist[idx_r + (run as usize)].1 == mask
                {
                    run += 1;
                }
                let ch = (63 + mask) as char;
                if run > 3 {
                    out.push_str(&format!("!{}{}", run, ch));
                } else {
                    for _ in 0..run {
                        out.push(ch);
                    }
                }
                cx = x + run;
                idx_r += run as usize;
            }
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    out
}

pub fn encode_sixel_image(img: &RgbaImage) -> String {
    encode_sixel_core(img, None)
}

#[allow(dead_code)]
pub fn encode_sixel_opaque(img: &RgbaImage, bg: Rgb) -> String {
    encode_sixel_core(img, Some(bg))
}

pub fn bake_gfx_anim_frames(
    frames: &[(DynamicImage, u64)],
    max_cols: usize,
    max_rows: usize,
    is_kitty: bool,
    is_sixel: bool,
    pixel_art: bool,
) -> (usize, usize, Vec<(String, u64)>) {
    if frames.is_empty() || (!is_kitty && !is_sixel) {
        return (1, 1, vec![]);
    }
    let safe_cols = max_cols.saturating_sub(2).max(6);
    let safe_rows = max_rows.saturating_sub(1).max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let max_px_w = (safe_cols as u32) * cell_w;
    let max_px_h = (safe_rows as u32) * cell_h;

    let first_r = if pixel_art {
        scale_pixel_art_for_gfx(&frames[0].0, max_px_w, max_px_h)
    } else {
        let (iw, ih) = frames[0].0.dimensions();
        if iw <= 128 && ih <= 128 {
            scale_pixel_art_for_gfx(&frames[0].0, max_px_w, max_px_h)
        } else {
            apply_gb_filter_rgba(&frames[0].0.resize(max_px_w, max_px_h, FilterType::Lanczos3).to_rgba8())
        }
    };
    let (rw, rh) = first_r.dimensions();
    let used_cols = if is_kitty {
        ((rw + cell_w - 1) / cell_w).clamp(1, safe_cols as u32) as usize
    } else {
        ((rw + 8) / 9).clamp(1, safe_cols as u32) as usize
    };
    let used_rows = if is_kitty {
        ((rh + cell_h - 1) / cell_h).clamp(1, safe_rows as u32) as usize
    } else {
        ((rh + 17) / 18).clamp(1, safe_rows as u32) as usize
    };

    let bg: Rgb = if env::var("WT_SESSION").is_ok() { (12, 12, 12) } else { (0, 0, 0) };
    let encoded: Vec<(String, u64)> = thread::scope(|s| {
        let hs: Vec<_> = frames
            .iter()
            .map(|(im, delay)| {
                let d = *delay;
                s.spawn(move || {
                    let mut resized = if pixel_art {
                        scale_pixel_art_for_gfx(im, max_px_w, max_px_h)
                    } else {
                        let (iw, ih) = im.dimensions();
                        if iw <= 128 && ih <= 128 {
                            scale_pixel_art_for_gfx(im, max_px_w, max_px_h)
                        } else {
                            apply_gb_filter_rgba(&im.resize(max_px_w, max_px_h, FilterType::Lanczos3).to_rgba8())
                        }
                    };
                    if resized.width() != rw || resized.height() != rh {
                        resized = DynamicImage::ImageRgba8(resized)
                            .resize_exact(rw, rh, if pixel_art { FilterType::Nearest } else { FilterType::Lanczos3 })
                            .to_rgba8();
                    }
                    let payload = if is_kitty {
                        let mut png_buf = Vec::new();
                        let mut out = String::new();
                        if DynamicImage::ImageRgba8(resized)
                            .write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
                            .is_ok()
                        {
                            let b64 = STANDARD.encode(&png_buf);
                            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
                            out.push_str("\x1b_Ga=d,d=i,i=77,q=2\x1b\\");
                            for (i, ch) in chunks.iter().enumerate() {
                                let more = usize::from(i + 1 < chunks.len());
                                let st = std::str::from_utf8(ch).unwrap_or("");
                                if i == 0 {
                                    out.push_str(&format!(
                                        "\x1b_Ga=T,f=100,i=77,q=2,c={},r={},m={};{}\x1b\\",
                                        used_cols, used_rows, more, st
                                    ));
                                } else {
                                    out.push_str(&format!("\x1b_Gm={};{}\x1b\\", more, st));
                                }
                            }
                        }
                        out
                    } else {
                        encode_sixel_opaque(&resized, bg)
                    };
                    (payload, d)
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok()).filter(|(p, _)| !p.is_empty()).collect()
    });
    (used_cols, used_rows, encoded)
}

pub fn play_animated_sprite(data: &Value, infinite: bool, shiny: bool) {
    let name = data["name"].as_str().unwrap_or("UNKNOWN");
    let height_m = data["height"].as_f64().unwrap_or(1.5) as f32;
    let cropped_frames = fetch_animated_form_frames(data, false, shiny, 40);
    if cropped_frames.is_empty() {
        eprintln!("  {}", "No sprite available for this Pokemon form.".yellow());
        return;
    }

    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let theme = if shiny {
        Theme { primary: (255, 215, 70), secondary: (255, 120, 220) }
    } else {
        theme_for_types(&types)
    };
    let shiny_lbl = if shiny { " [SHINY]" } else { "" };
    let header_txt = if infinite {
        format!("{}{} (INFINITE | Q or Ctrl+C)", name, shiny_lbl)
    } else {
        format!("{}{} (10s | Q or Ctrl+C)", name, shiny_lbl)
    };

    if let Some((is_kitty, is_sixel)) = detect_terminal_gfx() {
        let _guard = AnimGuard::enter();
        let mut stdout = io::stdout();
        let (mut tw, mut th) = current_term_dims();
        let (mut uc, mut ur, mut baked) =
            bake_gfx_anim_frames(&cropped_frames, tw.saturating_sub(4), th.saturating_sub(4), is_kitty, is_sixel, true);
        let mut header_line = center_str(&header_txt, tw)
            .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
            .bold()
            .to_string();
        let _ = write!(stdout, "\x1b[2J\x1b[1;1H{}\x1b[K", header_line);
        let _ = stdout.flush();

        let (start, limit) = (Instant::now(), Duration::from_secs(10));
        let mut idx = 0usize;
        'gfx_anim: loop {
            if !infinite && start.elapsed() >= limit {
                break;
            }
            let (cur_tw, cur_th) = current_term_dims();
            if cur_tw != tw || cur_th != th {
                tw = cur_tw;
                th = cur_th;
                (uc, ur, baked) =
                    bake_gfx_anim_frames(&cropped_frames, tw.saturating_sub(4), th.saturating_sub(4), is_kitty, is_sixel, true);
                header_line = center_str(&header_txt, tw)
                    .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                    .bold()
                    .to_string();
                let _ = write!(stdout, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[1;1H{}\x1b[K", header_line);
                let _ = stdout.flush();
            }
            if baked.is_empty() {
                break;
            }
            let (payload, delay) = &baked[idx % baked.len()];
            let cx = tw.saturating_sub(uc) / 2 + 1;
            let cy = 2 + th.saturating_sub(ur + 2) / 2;
            let _ = write!(stdout, "\x1b[?2026h\x1b[{};{}H{}\x1b[?2026l", cy, cx, payload);
            let _ = stdout.flush();

            let frame_start = Instant::now();
            let frame_dur = Duration::from_millis(*delay);
            while frame_start.elapsed() < frame_dur {
                if !infinite && start.elapsed() >= limit {
                    break 'gfx_anim;
                }
                if event::poll(Duration::from_millis(16)).unwrap_or(false) {
                    if let Ok(Event::Key(k)) = event::read() {
                        if k.kind == KeyEventKind::Press
                            && ((k.modifiers.contains(KeyModifiers::CONTROL)
                                && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                                || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc))
                        {
                            break 'gfx_anim;
                        }
                    }
                }
            }
            idx = idx.wrapping_add(1);
        }
        return;
    }

    let (crop_w, crop_h) = cropped_frames[0].0.dimensions();
    let build_for_size = |tw: usize, th: usize| -> (Vec<(Vec<String>, u64)>, String, usize, String) {
        let max_cols = tw.saturating_sub(4).clamp(16, 120);
        let max_rows = th.saturating_sub(4).clamp(8, 48);
        let (px_w, px_h) = fit_pixel_box(crop_w, crop_h, max_cols, max_rows, height_m);
        let rendered: Vec<(Vec<String>, u64)> = cropped_frames
            .iter()
            .map(|(img, d)| {
                let (_, lines) = render_image_seamless(&resize_pixel_crisp(img, px_w, px_h), false);
                (lines, *d)
            })
            .collect();
        let sprite_rows = rendered.first().map(|(l, _)| l.len()).unwrap_or(0);
        let sprite_cols = px_w as usize;
        let left_pad = " ".repeat(tw.saturating_sub(sprite_cols) / 2);
        let top_pad = th.saturating_sub(sprite_rows + 3) / 2;
        let header_line = center_str(&header_txt, tw)
            .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
            .bold()
            .to_string();
        (rendered, left_pad, top_pad, header_line)
    };

    let (mut tw, mut th) = current_term_dims();
    let (mut rendered, mut left_pad, mut top_pad, mut header_line) = build_for_size(tw, th);
    let _guard = AnimGuard::enter();
    let mut stdout = io::stdout();

    let (start, limit) = (Instant::now(), Duration::from_secs(10));
    let mut idx = 0usize;

    'anim: loop {
        if !infinite && start.elapsed() >= limit {
            break;
        }
        let (cur_tw, cur_th) = current_term_dims();
        if cur_tw != tw || cur_th != th {
            tw = cur_tw;
            th = cur_th;
            (rendered, left_pad, top_pad, header_line) = build_for_size(tw, th);
        }
        let (lines, delay) = &rendered[idx % rendered.len()];
        let mut buf = String::with_capacity(16384);
        buf.push_str("\x1b[?2026h\x1b[H");
        buf.push_str(&header_line);
        buf.push_str("\x1b[K\r\n");
        for _ in 0..top_pad {
            buf.push_str("\x1b[K\r\n");
        }
        for line in lines {
            buf.push_str(&left_pad);
            buf.push_str(line);
            buf.push_str("\x1b[K\r\n");
        }
        buf.push_str("\x1b[J\x1b[?2026l");
        let _ = stdout.write_all(buf.as_bytes());
        let _ = stdout.flush();

        let frame_start = Instant::now();
        let frame_dur = Duration::from_millis(*delay);
        while frame_start.elapsed() < frame_dur {
            if !infinite && start.elapsed() >= limit {
                break 'anim;
            }
            if event::poll(Duration::from_millis(16)).unwrap_or(false) {
                if let Ok(Event::Key(k)) = event::read() {
                    if k.kind == KeyEventKind::Press
                        && ((k.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc))
                    {
                        break 'anim;
                    }
                }
            }
        }
        idx = idx.wrapping_add(1);
    }
}

fn emit_gfx_image(comp: &RgbaImage, is_kitty: bool, is_sixel: bool, tw: usize) {
    let (w, h) = comp.dimensions();
    let row_cols = ((w + 9) / 10).max(1) as usize;
    let row_rows = ((h + 19) / 20).max(1) as usize;
    let left_pad = " ".repeat(tw.saturating_sub(row_cols) / 2);

    if is_kitty {
        let mut png_buf = Vec::new();
        if DynamicImage::ImageRgba8(comp.clone())
            .write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
            .is_ok()
        {
            let b64 = STANDARD.encode(&png_buf);
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            for (i, ch) in chunks.iter().enumerate() {
                let more = usize::from(i + 1 < chunks.len());
                let s = std::str::from_utf8(ch).unwrap_or("");
                if i == 0 {
                    print!(
                        "{}\x1b_Ga=T,f=100,c={},r={},m={};{}\x1b\\",
                        left_pad, row_cols, row_rows, more, s
                    );
                } else {
                    print!("\x1b_Gm={};{}\x1b\\", more, s);
                }
            }
            println!("\n");
        }
    } else if is_sixel {
        let six = encode_sixel_image(comp);
        if !six.is_empty() {
            print!("{}{}\n\n", left_pad, six);
            let _ = io::stdout().flush();
        }
    }
}

fn render_gfx_gallery(
    data: &Value,
    shiny_only: bool,
    gold_theme: bool,
    target_cols: usize,
    pixel_art: bool,
) -> bool {
    let Some((is_kitty, is_sixel)) = detect_terminal_gfx() else { return false; };

    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let theme = if shiny_only || gold_theme {
        Theme { primary: (255, 215, 70), secondary: (255, 120, 220) }
    } else {
        theme_for_types(&types)
    };
    let base_slug = data["raw_slug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| data["name"].as_str())
        .unwrap_or("");

    let mut jobs: Vec<(String, Vec<String>)> = Vec::new();
    let norm_sp = data["normal_sprite"].as_str().unwrap_or("");
    let shiny_sp = data["shiny_sprite"].as_str().unwrap_or("");
    let norm_hd = data["hd_artwork"].as_str().unwrap_or("");
    let shiny_hd = data["hd_artwork_shiny"].as_str().unwrap_or("");

    let base_norm_urls = if pixel_art {
        pixel_sprite_candidates(base_slug, norm_sp, norm_hd, false)
    } else {
        vec![norm_hd.to_string(), norm_sp.to_string()]
    };
    let base_shiny_urls = if pixel_art {
        pixel_sprite_candidates(base_slug, shiny_sp, shiny_hd, true)
    } else {
        vec![shiny_hd.to_string(), shiny_sp.to_string(), norm_hd.to_string()]
    };

    if shiny_only {
        if !base_shiny_urls.is_empty() {
            jobs.push(("SHINY".into(), base_shiny_urls));
        }
    } else {
        if !base_norm_urls.is_empty() {
            jobs.push(("NORMAL".into(), base_norm_urls));
        }
        if !base_shiny_urls.is_empty() {
            jobs.push(("SHINY".into(), base_shiny_urls));
        }
    }

    if let Some(gal) = data["forms_gallery"].as_array() {
        for item in gal {
            let lbl = item["label"].as_str().unwrap_or("FORM");
            let fslug = item["slug"].as_str().unwrap_or(lbl);
            let fp = item["pixel"].as_str().unwrap_or("");
            let fps = item["pixel_shiny"].as_str().unwrap_or("");
            let fhd = item["hd"].as_str().unwrap_or("");
            let fhds = item["hd_shiny"].as_str().unwrap_or("");

            let urls = if shiny_only {
                if pixel_art {
                    let mut u = pixel_sprite_candidates(fslug, fps, fhds, true);
                    if !fp.is_empty() {
                        u.push(fp.to_string());
                    }
                    if !fhd.is_empty() {
                        u.push(fhd.to_string());
                    }
                    u
                } else {
                    vec![fhds.to_string(), fhd.to_string(), fps.to_string(), fp.to_string()]
                }
            } else if pixel_art {
                pixel_sprite_candidates(fslug, fp, fhd, false)
            } else {
                vec![fhd.to_string(), fp.to_string()]
            };

            if urls.iter().any(|u| !u.is_empty()) {
                let tag = if shiny_only { format!("{} SHINY", lbl) } else { lbl.to_string() };
                jobs.push((tag, urls));
            }
        }
    }
    if jobs.is_empty() {
        return false;
    }

    let mut loaded: Vec<(String, DynamicImage)> = Vec::new();
    for chunk in jobs.chunks(8) {
        let batch: Vec<(String, DynamicImage)> = thread::scope(|s| {
            let hs: Vec<_> = chunk
                .iter()
                .map(|(l, us)| {
                    let (l, us) = (l.clone(), us.clone());
                    s.spawn(move || fetch_first_image(&us).map(|img| (l, img)))
                })
                .collect();
            hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
        });
        loaded.extend(batch);
    }
    if loaded.is_empty() {
        return false;
    }

    let (tw, th) = current_term_dims();
    let usable_cols = target_cols.min(tw.saturating_sub(2)).max(40);
    let target_px_w = (usable_cols as u32) * 10;
    let per_row = if loaded.len() <= 2 {
        loaded.len()
    } else if usable_cols >= 120 {
        4
    } else if usable_cols >= 84 {
        3
    } else if usable_cols >= 56 {
        2
    } else {
        1
    };

    let gap: u32 = if usable_cols >= 120 { 36 } else { 24 };
    let max_h: u32 = (((th as u32) * 20 * 48) / 100).clamp(240, 440);
    let cols_u = per_row as u32;
    let max_w_per_tile = (target_px_w.saturating_sub(gap * cols_u.saturating_sub(1))) / cols_u.max(1);
    let unit_px = max_w_per_tile.min(max_h).clamp(180, 440);
    let lbl_scale: u32 = if unit_px >= 300 { 3 } else { 2 };
    let header_h: u32 = if lbl_scale == 3 { 42 } else { 30 };

    for (row_idx, chunk) in loaded.chunks(per_row).enumerate() {
        let cols = chunk.len() as u32;
        let canvas_w = cols * unit_px + cols.saturating_sub(1) * gap;
        let mut tiles: Vec<(String, RgbaImage)> = Vec::with_capacity(chunk.len());
        let mut row_art_h = 140u32;
        for (label, img) in chunk {
            let r = if pixel_art {
                scale_pixel_art_for_gfx(img, unit_px, unit_px)
            } else {
                let (iw, ih) = img.dimensions();
                if iw <= 128 && ih <= 128 {
                    scale_pixel_art_for_gfx(img, unit_px, unit_px)
                } else {
                    apply_gb_filter_rgba(&img.resize(unit_px, unit_px, FilterType::Lanczos3).to_rgba8())
                }
            };
            row_art_h = row_art_h.max(r.height());
            tiles.push((label.clone(), r));
        }

        let canvas_h = header_h + row_art_h;
        let mut comp = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([0, 0, 0, 0]));
        for (ci, (label, resized)) in tiles.iter().enumerate() {
            let cell_x = ci as u32 * (unit_px + gap);
            let col = if (row_idx * per_row + ci) % 2 == 0 { theme.primary } else { theme.secondary };
            let max_chars = (unit_px / (6 * lbl_scale)).max(1) as usize;
            let short_lbl: String = label.chars().take(max_chars).collect();
            let txt_w = short_lbl.chars().count() as u32 * 6 * lbl_scale;
            let tx = cell_x + unit_px.saturating_sub(txt_w) / 2;
            draw_text(&mut comp, &short_lbl, tx, 8, lbl_scale, col);

            let ox = cell_x + (unit_px - resized.width()) / 2;
            let oy = header_h + (row_art_h - resized.height());
            for (px, py, p) in resized.enumerate_pixels() {
                if p[3] > 25 && ox + px < canvas_w && oy + py < canvas_h {
                    comp.put_pixel(ox + px, oy + py, *p);
                }
            }
        }
        emit_gfx_image(&comp, is_kitty, is_sixel, tw);
    }
    true
}

#[allow(dead_code)]
pub fn render_pixel_gallery(data: &Value, shiny_only: bool, gold_theme: bool, target_cols: usize) -> bool {
    render_gfx_gallery(data, shiny_only, gold_theme, target_cols, true)
}

#[allow(dead_code)]
pub fn render_hd_artwork(data: &Value, shiny_only: bool, target_cols: usize) -> bool {
    render_gfx_gallery(data, shiny_only, false, target_cols, false)
}

#[allow(clippy::too_many_arguments)]
fn render_vs_gfx(
    d1: &Value,
    l1: &str,
    c1: Rgb,
    h1: f32,
    d2: &Value,
    l2: &str,
    c2: Rgb,
    h2: f32,
    shiny: bool,
    target_cols: usize,
    pixel_art: bool,
) -> bool {
    let Some((is_kitty, is_sixel)) = detect_terminal_gfx() else { return false; };
    let build_urls = |d: &Value| -> Vec<String> {
        let slug = d["raw_slug"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| d["name"].as_str())
            .unwrap_or("");
        let n_sp = d["normal_sprite"].as_str().unwrap_or("");
        let s_sp = d["shiny_sprite"].as_str().unwrap_or("");
        let n_hd = d["hd_artwork"].as_str().unwrap_or("");
        let s_hd = d["hd_artwork_shiny"].as_str().unwrap_or("");
        if pixel_art {
            if shiny {
                let mut u = pixel_sprite_candidates(slug, s_sp, s_hd, true);
                if !n_sp.is_empty() {
                    u.push(n_sp.to_string());
                }
                if !n_hd.is_empty() {
                    u.push(n_hd.to_string());
                }
                u
            } else {
                pixel_sprite_candidates(slug, n_sp, n_hd, false)
            }
        } else if shiny {
            vec![s_hd.to_string(), s_sp.to_string(), n_hd.to_string(), n_sp.to_string()]
        } else {
            vec![n_hd.to_string(), n_sp.to_string()]
        }
    };
    let (u1, u2) = (build_urls(d1), build_urls(d2));
    let (i1, i2) = thread::scope(|s| {
        let j1 = s.spawn(|| fetch_first_image(&u1));
        let j2 = s.spawn(|| fetch_first_image(&u2));
        (j1.join().ok().flatten(), j2.join().ok().flatten())
    });
    let (Some(img1), Some(img2)) = (i1, i2) else { return false; };

    let (tw, th) = current_term_dims();
    let max_canvas_w = ((target_cols.min(tw.saturating_sub(2)) as u32) * 10).clamp(440, 1680);
    let vs_gap: u32 = if max_canvas_w >= 1100 { 220 } else { 140 };
    let slot_w = (max_canvas_w.saturating_sub(vs_gap) / 2).clamp(150, 540);
    let max_h = (((th as u32) * 20 * 46) / 100).clamp(220, 440);
    let unit = slot_w.min(max_h);

    let (mw1, mh1) = fit_visual_box(img1.width(), img1.height(), slot_w, unit, h1);
    let (mw2, mh2) = fit_visual_box(img2.width(), img2.height(), slot_w, unit, h2);

    let r1 = if pixel_art {
        scale_pixel_art_for_gfx(&img1, mw1, mh1)
    } else if img1.width() <= 128 && img1.height() <= 128 {
        scale_pixel_art_for_gfx(&img1, mw1, mh1)
    } else {
        apply_gb_filter_rgba(&img1.resize(mw1, mh1, FilterType::Lanczos3).to_rgba8())
    };
    let r2 = if pixel_art {
        scale_pixel_art_for_gfx(&img2, mw2, mh2)
    } else if img2.width() <= 128 && img2.height() <= 128 {
        scale_pixel_art_for_gfx(&img2, mw2, mh2)
    } else {
        apply_gb_filter_rgba(&img2.resize(mw2, mh2, FilterType::Lanczos3).to_rgba8())
    };

    let lbl_scale: u32 = if slot_w >= 320 { 3 } else { 2 };
    let header_h: u32 = if lbl_scale == 3 { 42 } else { 30 };
    let art_h = r1.height().max(r2.height());
    let canvas_w = slot_w * 2 + vs_gap;
    let canvas_h = header_h + art_h;
    let mut comp = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([0, 0, 0, 0]));

    let draw_centered = |img: &mut RgbaImage, txt: &str, x0: u32, w: u32, y: u32, sc: u32, col: Rgb| {
        let max_ch = (w / (6 * sc)).max(1) as usize;
        let cut: String = txt.chars().take(max_ch).collect();
        let tw_px = cut.chars().count() as u32 * 6 * sc;
        draw_text(img, &cut, x0 + w.saturating_sub(tw_px) / 2, y, sc, col);
    };
    draw_centered(&mut comp, l1, 0, slot_w, 8, lbl_scale, c1);
    draw_centered(&mut comp, l2, slot_w + vs_gap, slot_w, 8, lbl_scale, c2);

    let (ox1, oy1) = ((slot_w - r1.width()) / 2, header_h + art_h - r1.height());
    for (px, py, p) in r1.enumerate_pixels() {
        if p[3] > 25 {
            comp.put_pixel(ox1 + px, oy1 + py, *p);
        }
    }
    let (ox2, oy2) = (slot_w + vs_gap + (slot_w - r2.width()) / 2, header_h + art_h - r2.height());
    for (px, py, p) in r2.enumerate_pixels() {
        if p[3] > 25 {
            comp.put_pixel(ox2 + px, oy2 + py, *p);
        }
    }

    let vs_sc: u32 = if vs_gap >= 190 { 9 } else { 6 };
    let vs_w_px = 12 * vs_sc;
    let vs_h_px = 7 * vs_sc;
    let vs_x = slot_w + vs_gap.saturating_sub(vs_w_px) / 2;
    let vs_y = header_h + art_h.saturating_sub(vs_h_px) / 2;
    draw_text(&mut comp, "VS", vs_x, vs_y, vs_sc, (255, 215, 70));

    emit_gfx_image(&comp, is_kitty, is_sixel, tw);
    true
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn render_vs_pixel_artwork(
    d1: &Value,
    l1: &str,
    c1: Rgb,
    h1: f32,
    d2: &Value,
    l2: &str,
    c2: Rgb,
    h2: f32,
    shiny: bool,
    target_cols: usize,
) -> bool {
    render_vs_gfx(d1, l1, c1, h1, d2, l2, c2, h2, shiny, target_cols, true)
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn render_vs_hd_artwork(
    d1: &Value,
    l1: &str,
    c1: Rgb,
    h1: f32,
    d2: &Value,
    l2: &str,
    c2: Rgb,
    h2: f32,
    shiny: bool,
    target_cols: usize,
) -> bool {
    render_vs_gfx(d1, l1, c1, h1, d2, l2, c2, h2, shiny, target_cols, false)
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E,0x11,0x11,0x1F,0x11,0x11,0x11], 'B' => [0x1E,0x11,0x11,0x1E,0x11,0x11,0x1E], 'C' => [0x0E,0x11,0x10,0x10,0x10,0x11,0x0E],
        'D' => [0x1C,0x12,0x11,0x11,0x11,0x12,0x1C], 'E' => [0x1F,0x10,0x10,0x1E,0x10,0x10,0x1F], 'F' => [0x1F,0x10,0x10,0x1E,0x10,0x10,0x10],
        'G' => [0x0E,0x11,0x10,0x17,0x11,0x11,0x0E], 'H' => [0x11,0x11,0x11,0x1F,0x11,0x11,0x11], 'I' => [0x0E,0x04,0x04,0x04,0x04,0x04,0x0E],
        'J' => [0x07,0x02,0x02,0x02,0x12,0x12,0x0C], 'K' => [0x11,0x12,0x14,0x18,0x14,0x12,0x11], 'L' => [0x10,0x10,0x10,0x10,0x10,0x10,0x1F],
        'M' => [0x11,0x1B,0x15,0x15,0x11,0x11,0x11], 'N' => [0x11,0x19,0x15,0x13,0x11,0x11,0x11], 'O' => [0x0E,0x11,0x11,0x11,0x11,0x11,0x0E],
        'P' => [0x1E,0x11,0x11,0x1E,0x10,0x10,0x10], 'Q' => [0x0E,0x11,0x11,0x11,0x15,0x12,0x0D], 'R' => [0x1E,0x11,0x11,0x1E,0x14,0x12,0x11],
        'S' => [0x0F,0x10,0x10,0x0E,0x01,0x01,0x1E], 'T' => [0x1F,0x04,0x04,0x04,0x04,0x04,0x04], 'U' => [0x11,0x11,0x11,0x11,0x11,0x11,0x0E],
        'V' => [0x11,0x11,0x11,0x11,0x11,0x0A,0x04], 'W' => [0x11,0x11,0x11,0x15,0x15,0x1B,0x11], 'X' => [0x11,0x11,0x0A,0x04,0x0A,0x11,0x11],
        'Y' => [0x11,0x11,0x0A,0x04,0x04,0x04,0x04], 'Z' => [0x1F,0x01,0x02,0x04,0x08,0x10,0x1F], '0' => [0x0E,0x11,0x13,0x15,0x19,0x11,0x0E],
        '1' => [0x04,0x0C,0x04,0x04,0x04,0x04,0x0E], '2' => [0x0E,0x11,0x01,0x02,0x04,0x08,0x1F], '3' => [0x1E,0x01,0x01,0x0E,0x01,0x01,0x1E],
        '4' => [0x02,0x06,0x0A,0x12,0x1F,0x02,0x02], '5' => [0x1F,0x10,0x1E,0x01,0x01,0x11,0x0E], '6' => [0x0E,0x10,0x10,0x1E,0x11,0x11,0x0E],
        '7' => [0x1F,0x01,0x02,0x04,0x08,0x08,0x08], '8' => [0x0E,0x11,0x11,0x0E,0x11,0x11,0x0E], '9' => [0x0E,0x11,0x11,0x0F,0x01,0x01,0x0E],
        '#' => [0x0A,0x1F,0x0A,0x0A,0x1F,0x0A,0x00], ':' => [0x00,0x04,0x04,0x00,0x04,0x04,0x00], '/' => [0x01,0x02,0x02,0x04,0x08,0x08,0x10],
        '-' => [0x00,0x00,0x00,0x1F,0x00,0x00,0x00], '.' => [0x00,0x00,0x00,0x00,0x00,0x0C,0x0C], ',' => [0x00,0x00,0x00,0x00,0x04,0x04,0x08],
        '(' => [0x02,0x04,0x08,0x08,0x08,0x04,0x02], ')' => [0x08,0x04,0x02,0x02,0x02,0x04,0x08], '%' => [0x18,0x19,0x02,0x04,0x08,0x13,0x03],
        '[' => [0x0E,0x08,0x08,0x08,0x08,0x08,0x0E], ']' => [0x0E,0x02,0x02,0x02,0x02,0x02,0x0E],
        '!' => [0x04,0x04,0x04,0x04,0x04,0x00,0x04], '?' => [0x0E,0x11,0x01,0x06,0x04,0x00,0x04], '|' => [0x04,0x04,0x04,0x04,0x04,0x04,0x04],
        _   => [0x00; 7],
    }
}

fn draw_text(img: &mut RgbaImage, text: &str, x: u32, y: u32, scale: u32, col: Rgb) {
    let mut cx = x;
    let rgba = Rgba([col.0, col.1, col.2, 255]);
    for ch in text.chars() {
        for (ry, &bits) in glyph_5x7(ch).iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let (px, py) = (cx + rx * scale + sx, y + (ry as u32) * scale + sy);
                            if px < img.width() && py < img.height() {
                                img.put_pixel(px, py, rgba);
                            }
                        }
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, col: Rgb) {
    let rgba = Rgba([col.0, col.1, col.2, 255]);
    for py in y..(y + h).min(img.height()) {
        for px in x..(x + w).min(img.width()) {
            img.put_pixel(px, py, rgba);
        }
    }
}

fn resolve_export_path(default_filename: &str, preset: Option<&str>) -> PathBuf {
    let raw_input = if let Some(p) = preset {
        p.trim().to_string()
    } else {
        print!("  Save card to (folder or .png path, Enter for current dir): ");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
        buf.trim().trim_matches('"').trim_matches('\'').to_string()
    };
    if raw_input.is_empty() {
        return env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(default_filename);
    }
    let expanded = if raw_input == "~" {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
    } else if let Some(rest) = raw_input.strip_prefix("~/").or_else(|| raw_input.strip_prefix("~\\")) {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(rest)
    } else {
        PathBuf::from(&raw_input)
    };
    let looks_png = expanded
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("png"))
        .unwrap_or(false);
    if expanded.is_dir() || raw_input.ends_with('/') || raw_input.ends_with('\\') || !looks_png {
        let _ = fs::create_dir_all(&expanded);
        expanded.join(default_filename)
    } else {
        if let Some(parent) = expanded.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        expanded
    }
}

pub fn export_pokemon_card(data: &Value, preset_dest: Option<&str>) {
    let name = data["name"].as_str().unwrap_or("POKEMON");
    let id = data["id"].as_i64().unwrap_or(0);
    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let theme = theme_for_types(&types);
    let (w, h) = (960u32, 540u32);
    let mut canvas = RgbaImage::from_pixel(w, h, Rgba([16, 18, 26, 255]));
    fill_rect(&mut canvas, 0, 0, w, 6, theme.primary);
    fill_rect(&mut canvas, 0, h - 6, w, 6, theme.secondary);
    fill_rect(&mut canvas, 0, 0, 6, h, theme.primary);
    fill_rect(&mut canvas, w - 6, 0, 6, h, theme.secondary);
    fill_rect(&mut canvas, 20, 20, w - 40, 64, (24, 28, 40));
    draw_text(&mut canvas, &format!("#{:04} {} - {}", id, name, types.join(" / ")), 38, 38, 4, theme.primary);

    let art_url = data["hd_artwork"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| data["normal_sprite"].as_str())
        .unwrap_or("");
    if let Some(bytes) = fetch_cached_bytes(art_url) {
        if let Ok(art) = image::load_from_memory(&bytes) {
            let resized = art.resize(340, 340, FilterType::Lanczos3).to_rgba8();
            let (ox, oy) = (40 + (340 - resized.width()) / 2, 115 + (340 - resized.height()) / 2);
            for (px, py, p) in resized.enumerate_pixels() {
                if p[3] > 25 && ox + px < w && oy + py < h {
                    canvas.put_pixel(ox + px, oy + py, *p);
                }
            }
        }
    }

    let rx = 415u32;
    let evo_clean: String = data["evolution"].as_str().unwrap_or("").chars().take(36).collect();
    let hw = format!(
        "HT: {}M  WT: {}KG  GEN: {}",
        data["height"].as_f64().unwrap_or(0.0),
        data["weight"].as_f64().unwrap_or(0.0),
        data["generation"].as_str().unwrap_or("")
    );
    draw_text(&mut canvas, &hw, rx, 115, 2, (210, 215, 230));
    draw_text(&mut canvas, &format!("EVO: {}", evo_clean), rx, 145, 2, theme.secondary);

    let (mut sy, mut bst) = (190u32, 0i32);
    if let Some(stats) = data["stats"].as_array() {
        for s in stats {
            let (sname, val) = (s[0].as_str().unwrap_or(""), s[1].as_i64().unwrap_or(0) as i32);
            bst += val;
            draw_text(&mut canvas, &format!("{:<8} {:>3}", sname, val), rx, sy, 2, (235, 235, 240));
            let bar_fill = (((val as f32 / 255.0) * 330.0).round() as u32).min(330);
            fill_rect(&mut canvas, rx + 165, sy, 330, 14, (36, 40, 54));
            let col = if val >= 115 { (80, 240, 255) }
                else if val >= 90 { (90, 235, 115) }
                else if val >= 65 { (255, 210, 75) }
                else { (255, 95, 95) };
            fill_rect(&mut canvas, rx + 165, sy, bar_fill, 14, col);
            sy += 34;
        }
    }
    draw_text(&mut canvas, &format!("BASE STAT TOTAL: {}", bst), rx, sy + 14, 3, (255, 230, 110));

    let out_path = resolve_export_path(&format!("pokefact_{}.png", name.to_lowercase().replace(' ', "_")), preset_dest);
    match canvas.save(&out_path) {
        Ok(_) => {
            let full = fs::canonicalize(&out_path).unwrap_or(out_path);
            println!(
                "  {}\n",
                format!("Saved card to: {}", full.to_string_lossy().replace("\\\\?\\", ""))
                    .green()
                    .bold()
            );
        }
        Err(e) => eprintln!("  Failed to save PNG: {}", e),
    }
}
