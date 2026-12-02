use std::env;
use std::fs;
use std::io::{self, Cursor, Write};
use std::path::PathBuf;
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

fn current_term_dims() -> (usize, usize) {
    crossterm::terminal::size()
        .map(|(w, h)| ((w as usize).max(20), (h as usize).max(12)))
        .or_else(|_| {
            terminal_size::terminal_size()
                .map(|(terminal_size::Width(w), terminal_size::Height(h))| ((w as usize).max(20), (h as usize).max(12)))
                .ok_or(())
        })
        .unwrap_or((80, 24))
}

fn crop_transparent(img: &DynamicImage) -> DynamicImage {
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

pub fn resize_hq(img: &DynamicImage, target_w: u32, target_h: u32) -> DynamicImage {
    let (cw, ch) = img.dimensions();
    let (tw, th) = (target_w.max(2), target_h.max(2));
    if tw == cw && th == ch { return img.clone(); }
    if cw <= 128 && ch <= 128 { return img.resize_exact(tw, th, FilterType::Nearest); }

    let rgba = img.to_rgba8();
    let mut pm = RgbaImage::new(cw, ch);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        pm.put_pixel(x, y, Rgba([
            ((p[0] as u32 * a + 127) / 255) as u8,
            ((p[1] as u32 * a + 127) / 255) as u8,
            ((p[2] as u32 * a + 127) / 255) as u8,
            p[3],
        ]));
    }
    let filter = if tw >= 54 { FilterType::CatmullRom } else { FilterType::Triangle };
    let resized = DynamicImage::ImageRgba8(pm).resize_exact(tw, th, filter).to_rgba8();
    let boost = |v: u32| -> u8 { ((v as f32 - 128.0) * 1.10 + 128.0).clamp(0.0, 255.0).round() as u8 };

    let mut out = RgbaImage::new(tw, th);
    for (x, y, p) in resized.enumerate_pixels() {
        let a = p[3] as u32;
        if a >= 45 {
            let r = ((p[0] as u32 * 255 + a / 2) / a).min(255);
            let g = ((p[1] as u32 * 255 + a / 2) / a).min(255);
            let b = ((p[2] as u32 * 255 + a / 2) / a).min(255);
            out.put_pixel(x, y, Rgba([boost(r), boost(g), boost(b), 255]));
        } else {
            out.put_pixel(x, y, Rgba([0, 0, 0, 0]));
        }
    }
    DynamicImage::ImageRgba8(out)
}

pub fn render_image_halfblock(img: &DynamicImage, silhouette: bool) -> (usize, Vec<String>) {
    let (fw, fh) = img.dimensions();
    let mut rows = Vec::with_capacity(((fh + 1) / 2) as usize);
    for y in (0..fh).step_by(2) {
        let mut line = String::new();
        for x in 0..fw {
            let top = img.get_pixel(x, y);
            let bot = if y + 1 < fh { img.get_pixel(x, y + 1) } else { Rgba([0, 0, 0, 0]) };
            let (tr, tg, tb) = if silhouette { (45, 52, 70) } else { (top[0], top[1], top[2]) };
            let (br, bg, bb) = if silhouette { (45, 52, 70) } else { (bot[0], bot[1], bot[2]) };
            match (top[3] >= 45, bot[3] >= 45) {
                (false, false) => line.push(' '),
                (true, false) => line.push_str(&format!("\x1b[38;2;{};{};{}m▀\x1b[0m", tr, tg, tb)),
                (false, true) => line.push_str(&format!("\x1b[38;2;{};{};{}m▄\x1b[0m", br, bg, bb)),
                (true, true) => line.push_str(&format!("\x1b[38;2;{};{};{};48;2;{};{};{}m▀\x1b[0m", tr, tg, tb, br, bg, bb)),
            }
        }
        rows.push(line);
    }
    (fw as usize, rows)
}

fn render_rgba_lines(img: &DynamicImage, max_width: u32, silhouette: bool) -> (usize, Vec<String>) {
    let cropped = crop_transparent(img);
    let (cw, ch) = cropped.dimensions();
    let final_img = if cw > max_width {
        let raw_h = ((ch as f32 / cw.max(1) as f32) * max_width as f32).round().max(2.0) as u32;
        let new_h = if cw > 128 { ((raw_h + 1) / 2) * 2 } else { raw_h };
        resize_hq(&cropped, max_width, new_h)
    } else {
        cropped
    };
    render_image_halfblock(&final_img, silhouette)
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
                    if i % step != 0 { continue; }
                    let (num, den) = f.delay().numer_denom_ms();
                    let delay = if den == 0 { 80 } else { ((num / den) as u64).clamp(45, 190) };
                    let dyn_img = DynamicImage::ImageRgba8(f.into_buffer());
                    for (x, y, p) in dyn_img.pixels() {
                        if p[3] > 20 {
                            min_x = min_x.min(x); min_y = min_y.min(y);
                            max_x = max_x.max(x); max_y = max_y.max(y);
                        }
                    }
                    raw.push((dyn_img, delay));
                    if raw.len() >= max_frames { break; }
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
        return vec![(crop_transparent(&img), 160)];
    }
    vec![]
}

pub fn fetch_animated_form_frames(data: &Value, back: bool, shiny: bool, max_frames: usize) -> Vec<(DynamicImage, u64)> {
    let raw_slug = data["raw_slug"].as_str().filter(|s| !s.is_empty()).or_else(|| data["name"].as_str()).unwrap_or("");
    let sd = showdown_slug(raw_slug);
    let form_id = data["form_id"].as_i64().unwrap_or(data["id"].as_i64().unwrap_or(0));

    let mut urls: Vec<String> = Vec::new();
    if back {
        if shiny {
            urls.push(format!("https://play.pokemonshowdown.com/sprites/gen5ani-back-shiny/{}.gif", sd));
            urls.push(format!("https://play.pokemonshowdown.com/sprites/ani-back-shiny/{}.gif", sd));
            urls.push(format!("https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/back/shiny/{}.png", form_id));
        } else {
            urls.push(format!("https://play.pokemonshowdown.com/sprites/gen5ani-back/{}.gif", sd));
            urls.push(format!("https://play.pokemonshowdown.com/sprites/ani-back/{}.gif", sd));
            urls.push(format!("https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/back/{}.png", form_id));
        }
    }
    if shiny {
        urls.push(format!("https://play.pokemonshowdown.com/sprites/gen5ani-shiny/{}.gif", sd));
        urls.push(format!("https://play.pokemonshowdown.com/sprites/ani-shiny/{}.gif", sd));
        if let Some(u) = data["shiny_sprite"].as_str().filter(|s| !s.is_empty()) { urls.push(u.to_string()); }
        if let Some(u) = data["hd_artwork_shiny"].as_str().filter(|s| !s.is_empty()) { urls.push(u.to_string()); }
    } else {
        if !back {
            if let Some(u) = data["animated_sprite"].as_str().filter(|s| !s.is_empty()) { urls.push(u.to_string()); }
        }
        urls.push(format!("https://play.pokemonshowdown.com/sprites/gen5ani/{}.gif", sd));
        urls.push(format!("https://play.pokemonshowdown.com/sprites/ani/{}.gif", sd));
        if let Some(u) = data["normal_sprite"].as_str().filter(|s| !s.is_empty()) { urls.push(u.to_string()); }
        if let Some(u) = data["hd_artwork"].as_str().filter(|s| !s.is_empty()) { urls.push(u.to_string()); }
    }

    for url in urls {
        if let Some(bytes) = fetch_bytes(&url) {
            let frames = decode_gif_hq(&bytes, max_frames);
            if !frames.is_empty() { return frames; }
        }
    }
    vec![]
}

pub fn vs_emblem(max_w: usize, max_h: usize) -> (usize, Vec<&'static str>) {
    if max_w >= 17 && max_h >= 11 {
        (15, vec![
            "██   ██  ██████",
            "██   ██ ██     ",
            "██   ██ ██     ",
            "██   ██  █████ ",
            " ██ ██       ██",
            "  ███        ██",
            "   █    ██████ ",
        ])
    } else if max_w >= 13 && max_h >= 7 {
        (11, vec![
            "█   █ █████",
            "█   █ █    ",
            "█   █ █████",
            " █ █      █",
            "  █   █████",
        ])
    } else if max_w >= 10 && max_h >= 3 {
        (10, vec![
            "█   █ █▀▀▀",
            "▀▄ ▄▀ ▀▀▀█",
            " ▀▄▀  ▄▄▄█",
        ])
    } else {
        (6, vec!["◄ VS ►"])
    }
}

pub fn print_sprite_grid(sprites: &[(String, usize, Vec<String>)], theme: Theme) {
    if sprites.is_empty() { return; }
    let tw = term_width();
    let max_sprite_w = sprites.iter().map(|(l, w, _)| (*w).max(l.chars().count())).max().unwrap_or(32);
    let cell_w = max_sprite_w.min(tw.saturating_sub(4)).max(24);
    let gap = if tw >= 120 { 6 } else { 4 };
    let cols = ((tw.saturating_sub(4)) / (cell_w + gap)).max(1);

    if cols == 1 {
        for (i, (label, sw, lines)) in sprites.iter().enumerate() {
            let c = if i % 2 == 0 { theme.primary } else { theme.secondary };
            println!("{}\n", center_str(label, tw).truecolor(c.0, c.1, c.2).bold());
            let left_p = " ".repeat(tw.saturating_sub(*sw) / 2);
            for line in lines { println!("{}{}", left_p, line); }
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
            if i + 1 < chunk.len() { print!("{}", " ".repeat(gap)); }
        }
        println!("\n");
        let max_h = chunk.iter().map(|(_, _, lines)| lines.len()).max().unwrap_or(0);
        for row_i in 0..max_h {
            print!("{}", margin);
            for (ci, (_, sw, lines)) in chunk.iter().enumerate() {
                let top_pad = max_h - lines.len();
                if row_i < top_pad { print!("{}", " ".repeat(cell_w)); }
                else {
                    let lp = (cell_w.saturating_sub(*sw)) / 2;
                    print!("{}{}{}", " ".repeat(lp), lines[row_i - top_pad], " ".repeat(cell_w.saturating_sub(*sw + lp)));
                }
                if ci + 1 < chunk.len() { print!("{}", " ".repeat(gap)); }
            }
            println!();
        }
        println!();
    }
}

pub fn print_vs_sprites(
    l1: &str, w1: usize, lines1: &[String], c1: Rgb,
    l2: &str, w2: usize, lines2: &[String], c2: Rgb,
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
            let s1 = if r < p1_top { " ".repeat(cell1) } else {
                let lp = (cell1.saturating_sub(w1)) / 2;
                format!("{}{}{}", " ".repeat(lp), lines1[r - p1_top], " ".repeat(cell1.saturating_sub(w1 + lp)))
            };
            let s2 = if r < p2_top { " ".repeat(cell2) } else {
                let lp = (cell2.saturating_sub(w2)) / 2;
                format!("{}{}{}", " ".repeat(lp), lines2[r - p2_top], " ".repeat(cell2.saturating_sub(w2 + lp)))
            };
            let mid = if r >= vs_start && r < vs_start + vs_badge.len() {
                vs_badge[r - vs_start].truecolor(gold.0, gold.1, gold.2).bold().to_string()
            } else { " ".repeat(vs_w) };
            println!("{}{}  {}  {}", margin, s1, mid, s2);
        }
        println!();
    } else {
        let (_, stack_badge) = vs_emblem(tw.saturating_sub(4), 7);
        println!("{}\n", center_str(l1, tw).truecolor(c1.0, c1.1, c1.2).bold());
        let lp1 = " ".repeat(tw.saturating_sub(w1) / 2);
        for l in lines1 { println!("{}{}", lp1, l); }
        println!();
        for row in stack_badge { println!("{}", center_str(row, tw).truecolor(gold.0, gold.1, gold.2).bold()); }
        println!();
        println!("{}\n", center_str(l2, tw).truecolor(c2.0, c2.1, c2.2).bold());
        let lp2 = " ".repeat(tw.saturating_sub(w2) / 2);
        for l in lines2 { println!("{}{}", lp2, l); }
        println!();
    }
}

struct AnimGuard { used_stty: bool }

impl AnimGuard {
    fn enter() -> Self {
        let mut used_stty = false;
        if enable_raw_mode().is_err() {
            #[cfg(unix)]
            {
                use std::process::{Command, Stdio};
                used_stty = Command::new("stty").args(["-icanon", "-echo", "min", "1", "time", "0"])
                    .stdin(Stdio::inherit()).stdout(Stdio::null()).stderr(Stdio::null())
                    .status().map(|s| s.success()).unwrap_or(false);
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
                let _ = Command::new("stty").arg("sane").stdin(Stdio::inherit()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            }
        }
        let mut out = io::stdout();
        let _ = write!(out, "\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
    }
}

pub fn play_animated_sprite(data: &Value, infinite: bool, shiny: bool) {
    let name = data["name"].as_str().unwrap_or("UNKNOWN");
    let cropped_frames = fetch_animated_form_frames(data, false, shiny, 60);
    if cropped_frames.is_empty() {
        eprintln!("  {}", "No sprite available for this Pokemon form.".yellow());
        return;
    }

    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let theme = if shiny { Theme { primary: (255, 215, 70), secondary: (255, 120, 220) } } else { theme_for_types(&types) };
    let (crop_w, crop_h) = cropped_frames[0].0.dimensions();
    let shiny_lbl = if shiny { " [SHINY]" } else { "" };
    let header_txt = if infinite { format!("{}{} (INFINITE | Q or Ctrl+C)", name, shiny_lbl) } else { format!("{}{} (10s | Q or Ctrl+C)", name, shiny_lbl) };

    let build_for_size = |tw: usize, th: usize| -> (Vec<(Vec<String>, u64)>, String, usize, String) {
        let max_cols = tw.saturating_sub(4).clamp(16, 160) as u32;
        let max_px_h = th.saturating_sub(4).clamp(8, 76) as u32 * 2;
        let max_upscale = if tw >= 120 && th >= 32 { 2.5f32 } else if tw >= 85 && th >= 26 { 1.75 } else { 1.15 };
        let scale = (max_cols as f32 / crop_w.max(1) as f32).min(max_px_h as f32 / crop_h.max(1) as f32).min(max_upscale);
        let (target_w, target_h) = (((crop_w as f32 * scale).round() as u32).clamp(2, max_cols), ((crop_h as f32 * scale).round() as u32).clamp(2, max_px_h));
        let rendered: Vec<(Vec<String>, u64)> = cropped_frames.iter().map(|(img, d)| {
            let (_, lines) = render_image_halfblock(&resize_hq(img, target_w, target_h), false);
            (lines, *d)
        }).collect();
        let sprite_rows = rendered.first().map(|(l, _)| l.len()).unwrap_or(0);
        let left_pad = " ".repeat(tw.saturating_sub(target_w as usize) / 2);
        let top_pad = th.saturating_sub(sprite_rows + 4) / 2;
        let header_line = center_str(&header_txt, tw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold().to_string();
        (rendered, left_pad, top_pad, header_line)
    };

    let (mut tw, mut th) = current_term_dims();
    let (mut rendered, mut left_pad, mut top_pad, mut header_line) = build_for_size(tw, th);
    let _guard = AnimGuard::enter();
    let mut stdout = io::stdout();

    let (start, limit, is_single) = (Instant::now(), Duration::from_secs(10), rendered.len() == 1);
    let mut idx = 0usize;

    'anim: loop {
        if !infinite && start.elapsed() >= limit { break; }
        let (cur_tw, cur_th) = current_term_dims();
        if cur_tw != tw || cur_th != th {
            tw = cur_tw; th = cur_th;
            (rendered, left_pad, top_pad, header_line) = build_for_size(tw, th);
        }
        let (lines, delay) = &rendered[idx % rendered.len()];
        let bob = if is_single && ((start.elapsed().as_millis() / 420) % 2 == 1) { 1usize } else { 0 };
        let mut buf = String::with_capacity(12288);
        buf.push_str("\x1b[?2026h\x1b[H");
        buf.push_str(&header_line);
        buf.push_str("\x1b[K\r\n");
        for _ in 0..top_pad.saturating_sub(bob) { buf.push_str("\x1b[K\r\n"); }
        for line in lines { buf.push_str(&left_pad); buf.push_str(line); buf.push_str("\x1b[K\r\n"); }
        buf.push_str("\x1b[J\x1b[?2026l");
        let _ = stdout.write_all(buf.as_bytes());
        let _ = stdout.flush();

        let frame_start = Instant::now();
        let frame_dur = Duration::from_millis(if is_single { 120 } else { *delay });
        while frame_start.elapsed() < frame_dur {
            if !infinite && start.elapsed() >= limit { break 'anim; }
            if event::poll(Duration::from_millis(16)).unwrap_or(false) {
                if let Ok(Event::Key(k)) = event::read() {
                    if k.kind == KeyEventKind::Press
                        && ((k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc))
                    { break 'anim; }
                }
            }
        }
        idx = idx.wrapping_add(1);
    }
}

pub fn render_hd_artwork(data: &Value) -> bool {
    let term = env::var("TERM").unwrap_or_default().to_lowercase();
    let term_prog = env::var("TERM_PROGRAM").unwrap_or_default().to_lowercase();
    let is_kitty = env::var("KITTY_WINDOW_ID").is_ok() || env::var("WEZTERM_EXECUTABLE").is_ok()
        || term.contains("kitty") || term_prog.contains("wezterm") || term_prog.contains("ghostty");
    let is_sixel = env::var("WT_SESSION").is_ok() || term.contains("sixel") || term.contains("foot")
        || term_prog.contains("iterm") || term_prog.contains("mintty");
    if !is_kitty && !is_sixel { return false; }

    let (tw, th) = current_term_dims();
    let u_norm = data["hd_artwork"].as_str().filter(|s| !s.is_empty()).or_else(|| data["normal_sprite"].as_str()).unwrap_or("").to_string();
    let u_shiny = if tw >= 100 {
        data["hd_artwork_shiny"].as_str().filter(|s| !s.is_empty()).or_else(|| data["shiny_sprite"].as_str()).unwrap_or("").to_string()
    } else { String::new() };

    let (b1, b2) = thread::scope(|s| {
        let h1 = s.spawn(|| fetch_bytes(&u_norm));
        let h2 = s.spawn(|| if u_shiny.is_empty() || u_shiny == u_norm { None } else { fetch_bytes(&u_shiny) });
        (h1.join().ok().flatten(), h2.join().ok().flatten())
    });

    let Some(bytes1) = b1 else { return false; };
    let Ok(img1) = image::load_from_memory(&bytes1) else { return false; };
    let img2_opt = b2.and_then(|b| image::load_from_memory(&b).ok());

    let unit_px = if is_kitty { ((th as u32) * 12).clamp(320, 440) } else { ((th as u32) * 10).clamp(260, 360) };
    let final_rgba: RgbaImage = if let Some(img2) = img2_opt {
        let r1 = img1.resize(unit_px, unit_px, FilterType::Lanczos3).to_rgba8();
        let r2 = img2.resize(unit_px, unit_px, FilterType::Lanczos3).to_rgba8();
        let gap = 40u32;
        let ch = r1.height().max(r2.height());
        let cw = r1.width() + gap + r2.width();
        let mut comp = RgbaImage::from_pixel(cw, ch, Rgba([0, 0, 0, 0]));
        let (y1, y2) = ((ch - r1.height()) / 2, (ch - r2.height()) / 2);
        for (x, y, p) in r1.enumerate_pixels() { if p[3] > 20 { comp.put_pixel(x, y1 + y, *p); } }
        let ox2 = r1.width() + gap;
        for (x, y, p) in r2.enumerate_pixels() { if p[3] > 20 { comp.put_pixel(ox2 + x, y2 + y, *p); } }
        comp
    } else {
        img1.resize(unit_px, unit_px, FilterType::Lanczos3).to_rgba8()
    };

    if is_kitty {
        let mut png_buf = Vec::new();
        if DynamicImage::ImageRgba8(final_rgba.clone()).write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png).is_ok() {
            let b64 = STANDARD.encode(&png_buf);
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            for (i, chunk) in chunks.iter().enumerate() {
                let more = if i + 1 < chunks.len() { 1 } else { 0 };
                let s = std::str::from_utf8(chunk).unwrap_or("");
                if i == 0 { print!("  \x1b_Ga=T,f=100,m={};{}\x1b\\", more, s); }
                else { print!("\x1b_Gm={};{}\x1b\\", more, s); }
            }
            println!("\n");
            return true;
        }
    }

    if is_sixel {
        let (w, h) = final_rgba.dimensions();
        let mut out = String::with_capacity((w * h) as usize);
        out.push_str("\x1bPq");
        for r in 0..6u32 { for g in 0..6u32 { for b in 0..6u32 { out.push_str(&format!("#{};2;{};{};{}", r * 36 + g * 6 + b, r * 20, g * 20, b * 20)); } } }
        for band_y in (0..h).step_by(6) {
            let mut used = [false; 216];
            let mut rows: Vec<Vec<(u32, u8)>> = vec![Vec::new(); 216];
            for x in 0..w {
                let mut masks = [0u8; 216];
                for bit in 0..6u32 {
                    let y = band_y + bit;
                    if y >= h { break; }
                    let p = final_rgba.get_pixel(x, y);
                    if p[3] < 40 { continue; }
                    let idx = (((p[0] as u32 * 5 + 127) / 255) * 36 + ((p[1] as u32 * 5 + 127) / 255) * 6 + ((p[2] as u32 * 5 + 127) / 255)) as usize;
                    masks[idx] |= 1 << bit;
                    used[idx] = true;
                }
                for c in 0..216 { if masks[c] != 0 { rows[c].push((x, masks[c])); } }
            }
            let mut first = true;
            for c in 0..216 {
                if !used[c] { continue; }
                if !first { out.push('$'); }
                first = false;
                out.push_str(&format!("#{}", c));
                let mut cx = 0u32;
                for &(x, mask) in &rows[c] {
                    if x > cx {
                        let gap = x - cx;
                        if gap > 3 { out.push_str(&format!("!{}?", gap)); } else { for _ in 0..gap { out.push('?'); } }
                    }
                    out.push((63 + mask) as char);
                    cx = x + 1;
                }
            }
            out.push('-');
        }
        out.push_str("\x1b\\");
        print!("  {}\n\n", out);
        let _ = io::stdout().flush();
        return true;
    }
    false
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
        '!' => [0x04,0x04,0x04,0x04,0x04,0x00,0x04], '|' => [0x04,0x04,0x04,0x04,0x04,0x04,0x04], _   => [0x00; 7],
    }
}

fn draw_text(img: &mut RgbaImage, text: &str, x: u32, y: u32, scale: u32, col: Rgb) {
    let mut cx = x;
    let rgba = Rgba([col.0, col.1, col.2, 255]);
    for ch in text.chars() {
        for (ry, &bits) in glyph_5x7(ch).iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale { for sx in 0..scale {
                        let (px, py) = (cx + rx * scale + sx, y + (ry as u32) * scale + sy);
                        if px < img.width() && py < img.height() { img.put_pixel(px, py, rgba); }
                    }}
                }
            }
        }
        cx += 6 * scale;
    }
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, col: Rgb) {
    let rgba = Rgba([col.0, col.1, col.2, 255]);
    for py in y..(y + h).min(img.height()) { for px in x..(x + w).min(img.width()) { img.put_pixel(px, py, rgba); } }
}

fn resolve_export_path(default_filename: &str, preset: Option<&str>) -> PathBuf {
    let raw_input = if let Some(p) = preset { p.trim().to_string() } else {
        print!("  Save card to (folder or .png path, Enter for current dir): ");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
        buf.trim().trim_matches('"').trim_matches('\'').to_string()
    };
    if raw_input.is_empty() { return env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(default_filename); }
    let expanded = if raw_input == "~" { dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")) }
        else if let Some(rest) = raw_input.strip_prefix("~/").or_else(|| raw_input.strip_prefix("~\\")) { dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(rest) }
        else { PathBuf::from(&raw_input) };
    let looks_png = expanded.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("png")).unwrap_or(false);
    if expanded.is_dir() || raw_input.ends_with('/') || raw_input.ends_with('\\') || !looks_png {
        let _ = fs::create_dir_all(&expanded);
        expanded.join(default_filename)
    } else {
        if let Some(parent) = expanded.parent() { if !parent.as_os_str().is_empty() { let _ = fs::create_dir_all(parent); } }
        expanded
    }
}

pub fn export_pokemon_card(data: &Value, preset_dest: Option<&str>) {
    let name = data["name"].as_str().unwrap_or("POKEMON");
    let id = data["id"].as_i64().unwrap_or(0);
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let theme = theme_for_types(&types);
    let (w, h) = (960u32, 540u32);
    let mut canvas = RgbaImage::from_pixel(w, h, Rgba([16, 18, 26, 255]));
    fill_rect(&mut canvas, 0, 0, w, 6, theme.primary);
    fill_rect(&mut canvas, 0, h - 6, w, 6, theme.secondary);
    fill_rect(&mut canvas, 0, 0, 6, h, theme.primary);
    fill_rect(&mut canvas, w - 6, 0, 6, h, theme.secondary);
    fill_rect(&mut canvas, 20, 20, w - 40, 64, (24, 28, 40));
    draw_text(&mut canvas, &format!("#{:04} {} - {}", id, name, types.join(" / ")), 38, 38, 4, theme.primary);

    let art_url = data["hd_artwork"].as_str().filter(|s| !s.is_empty()).or_else(|| data["normal_sprite"].as_str()).unwrap_or("");
    if let Some(bytes) = fetch_bytes(art_url) {
        if let Ok(art) = image::load_from_memory(&bytes) {
            let resized = art.resize(340, 340, FilterType::Lanczos3).to_rgba8();
            let (ox, oy) = (40 + (340 - resized.width()) / 2, 115 + (340 - resized.height()) / 2);
            for (px, py, p) in resized.enumerate_pixels() {
                if p[3] > 25 && ox + px < w && oy + py < h { canvas.put_pixel(ox + px, oy + py, *p); }
            }
        }
    }

    let rx = 415u32;
    let evo_clean: String = data["evolution"].as_str().unwrap_or("").chars().take(36).collect();
    let hw = format!("HT: {}M  WT: {}KG  GEN: {}", data["height"].as_f64().unwrap_or(0.0), data["weight"].as_f64().unwrap_or(0.0), data["generation"].as_str().unwrap_or(""));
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
            let col = if val >= 115 { (80, 240, 255) } else if val >= 90 { (90, 235, 115) } else if val >= 65 { (255, 210, 75) } else { (255, 95, 95) };
            fill_rect(&mut canvas, rx + 165, sy, bar_fill, 14, col);
            sy += 34;
        }
    }
    draw_text(&mut canvas, &format!("BASE STAT TOTAL: {}", bst), rx, sy + 14, 3, (255, 230, 110));

    let out_path = resolve_export_path(&format!("pokefact_{}.png", name.to_lowercase().replace(' ', "_")), preset_dest);
    match canvas.save(&out_path) {
        Ok(_) => {
            let full = fs::canonicalize(&out_path).unwrap_or(out_path);
            println!("  {}\n", format!("Saved card to: {}", full.to_string_lossy().replace("\\\\?\\", "")).green().bold());
        }
        Err(e) => eprintln!("  Failed to save PNG: {}", e),
    }
}
