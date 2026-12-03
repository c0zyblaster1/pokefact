use std::env;
use std::io::{self, Cursor, Write};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{imageops::FilterType, DynamicImage, GenericImageView, RgbaImage};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::audio::{auto_select_track, BgmPlayer, BgmTrack};
use crate::graphics::{fetch_animated_form_frames, render_image_halfblock, resize_hq};
use crate::{
    center_str, detect_archetype, fetch_bytes, fetch_pokemon, pad_right, rand_seed, spawn_play_cry,
    term_dims, theme_for_types, wrap_text, Rgb, Theme,
};

struct ShowcaseGuard { used_stty: bool }

impl ShowcaseGuard {
    fn enter() -> Self {
        #[allow(unused_mut)]
        let mut used_stty = false;
        if enable_raw_mode().is_err() {
            #[cfg(unix)]
            {
                use std::process::{Command, Stdio};
                used_stty = Command::new("stty")
                    .args(["-icanon", "-echo", "min", "1", "time", "0"])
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

impl Drop for ShowcaseGuard {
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
        let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
    }
}

struct ShowcaseMon {
    id: i64,
    name: String,
    raw_slug: String,
    genus: String,
    generation: String,
    height: f64,
    weight: f64,
    types: Vec<String>,
    abilities: Vec<String>,
    stats: Vec<(String, i32)>,
    bst: i32,
    lore: Vec<String>,
    cry_url: String,
    raw_frames: Vec<(DynamicImage, u64)>,
    hd_img: Option<DynamicImage>,
}

fn crop_img(img: &DynamicImage) -> DynamicImage {
    let (w, h) = img.dimensions();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0, 0);
    for (x, y, p) in img.pixels() {
        if p[3] > 20 {
            min_x = min_x.min(x); min_y = min_y.min(y);
            max_x = max_x.max(x); max_y = max_y.max(y);
        }
    }
    if max_x >= min_x && max_y >= min_y {
        img.crop_imm(min_x, min_y, (max_x - min_x) + 1, (max_y - min_y) + 1)
    } else {
        img.clone()
    }
}

fn detect_gfx() -> Option<(bool, bool)> {
    let term = env::var("TERM").unwrap_or_default().to_lowercase();
    let term_prog = env::var("TERM_PROGRAM").unwrap_or_default().to_lowercase();
    let is_kitty = env::var("KITTY_WINDOW_ID").is_ok() || env::var("WEZTERM_EXECUTABLE").is_ok()
        || term.contains("kitty") || term_prog.contains("wezterm") || term_prog.contains("ghostty");
    let is_sixel = env::var("WT_SESSION").is_ok() || term.contains("sixel") || term.contains("foot")
        || term_prog.contains("iterm") || term_prog.contains("mintty");
    if is_kitty || is_sixel { Some((is_kitty, is_sixel)) } else { None }
}

fn encode_sixel_single(img: &RgbaImage) -> String {
    let (w, h) = img.dimensions();
    let mut sums = vec![(0u64, 0u64, 0u64, 0u32); 32768];
    for p in img.pixels() {
        if p[3] < 40 { continue; }
        let idx = (((p[0] as usize) >> 3) << 10) | (((p[1] as usize) >> 3) << 5) | ((p[2] as usize) >> 3);
        let e = &mut sums[idx];
        e.0 += p[0] as u64; e.1 += p[1] as u64; e.2 += p[2] as u64; e.3 += 1;
    }
    let mut initial: Vec<(u8, u8, u8, u32)> = Vec::new();
    for &(rs, gs, bs, c) in &sums {
        if c > 0 { initial.push(((rs / c as u64) as u8, (gs / c as u64) as u8, (bs / c as u64) as u8, c)); }
    }
    if initial.is_empty() { return String::new(); }

    let mut boxes: Vec<Vec<(u8, u8, u8, u32)>> = vec![initial];
    while boxes.len() < 255 {
        let (mut best_bi, mut best_score, mut best_ch) = (None, 0u64, 0u8);
        for (bi, b) in boxes.iter().enumerate() {
            if b.len() <= 1 { continue; }
            let (mut r0, mut r1, mut g0, mut g1, mut b0, mut b1) = (255u8, 0u8, 255u8, 0u8, 255u8, 0u8);
            let mut tot = 0u64;
            for &(r, g, bl, c) in b {
                r0 = r0.min(r); r1 = r1.max(r); g0 = g0.min(g); g1 = g1.max(g);
                b0 = b0.min(bl); b1 = b1.max(bl); tot += c as u64;
            }
            let (dr, dg, db) = ((r1 - r0) as u64, (g1 - g0) as u64, (b1 - b0) as u64);
            let (max_d, ch) = if dr >= dg && dr >= db { (dr, 0) } else if dg >= db { (dg, 1) } else { (db, 2) };
            if max_d == 0 { continue; }
            let score = max_d * (tot + 32);
            if score > best_score { best_score = score; best_bi = Some(bi); best_ch = ch; }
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
            if acc >= half { mid = (i + 1).clamp(1, b.len() - 1); break; }
        }
        let right = b.split_off(mid);
        boxes.push(right);
    }

    let mut palette: Vec<(u8, u8, u8)> = Vec::with_capacity(boxes.len());
    for b in &boxes {
        let (mut rs, mut gs, mut bs, mut tot) = (0u64, 0u64, 0u64, 0u64);
        for &(r, g, bl, c) in b {
            let cw = c as u64;
            rs += r as u64 * cw; gs += g as u64 * cw; bs += bl as u64 * cw; tot += cw;
        }
        if tot > 0 { palette.push(((rs / tot) as u8, (gs / tot) as u8, (bs / tot) as u8)); }
    }
    if palette.is_empty() { return String::new(); }

    let mut lut = vec![0u8; 32768];
    for (idx, &(rs, gs, bs, c)) in sums.iter().enumerate() {
        if c == 0 { continue; }
        let (r, g, b) = ((rs / c as u64) as i32, (gs / c as u64) as i32, (bs / c as u64) as i32);
        let (mut best_i, mut best_d) = (0u8, i32::MAX);
        for (pi, &(pr, pg, pb)) in palette.iter().enumerate() {
            let (dr, dg, db) = (r - pr as i32, g - pg as i32, b - pb as i32);
            let d = dr * dr + dg * dg + db * db;
            if d < best_d { best_d = d; best_i = pi as u8; }
        }
        lut[idx] = best_i;
    }

    let n_col = palette.len();
    let mut out = String::with_capacity((w * h / 2) as usize);
    out.push_str(&format!("\x1bP0;1q\"1;1;{};{}", w, h));
    for (i, &(r, g, b)) in palette.iter().enumerate() {
        out.push_str(&format!("#{};2;{};{};{}", i, (r as u32 * 100 + 127) / 255, (g as u32 * 100 + 127) / 255, (b as u32 * 100 + 127) / 255));
    }
    for band_y in (0..h).step_by(6) {
        let mut used = vec![false; n_col];
        let mut rows: Vec<Vec<(u32, u8)>> = vec![Vec::new(); n_col];
        for x in 0..w {
            let mut col_entries = [(0usize, 0u8); 6];
            let mut col_len = 0usize;
            for bit in 0..6u32 {
                let y = band_y + bit;
                if y >= h { break; }
                let p = img.get_pixel(x, y);
                if p[3] < 40 { continue; }
                let cell = (((p[0] as usize) >> 3) << 10) | (((p[1] as usize) >> 3) << 5) | ((p[2] as usize) >> 3);
                let ci = lut[cell] as usize;
                let mask = 1u8 << bit;
                let mut found = false;
                for e in col_entries[..col_len].iter_mut() {
                    if e.0 == ci { e.1 |= mask; found = true; break; }
                }
                if !found { col_entries[col_len] = (ci, mask); col_len += 1; }
            }
            for &(ci, mask) in &col_entries[..col_len] { used[ci] = true; rows[ci].push((x, mask)); }
        }
        let mut first = true;
        for c in 0..n_col {
            if !used[c] { continue; }
            if !first { out.push('$'); }
            first = false;
            out.push_str(&format!("#{}", c));
            let rlist = &rows[c];
            let (mut cx, mut idx_r) = (0u32, 0usize);
            while idx_r < rlist.len() {
                let (x, mask) = rlist[idx_r];
                if x > cx {
                    let gap = x - cx;
                    if gap > 3 { out.push_str(&format!("!{}?", gap)); } else { for _ in 0..gap { out.push('?'); } }
                }
                let mut run = 1u32;
                while idx_r + (run as usize) < rlist.len()
                    && rlist[idx_r + (run as usize)].0 == x + run
                    && rlist[idx_r + (run as usize)].1 == mask
                { run += 1; }
                let ch = (63 + mask) as char;
                if run > 3 { out.push_str(&format!("!{}{}", run, ch)); } else { for _ in 0..run { out.push(ch); } }
                cx = x + run;
                idx_r += run as usize;
            }
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    out
}

fn emit_hd_at(out: &mut io::Stdout, img: &DynamicImage, col_1: usize, row_1: usize, max_cols: usize, max_rows: usize, is_kitty: bool, is_sixel: bool) {
    let max_px_w = (max_cols.max(8) as u32) * 10;
    let max_px_h = (max_rows.max(6) as u32) * 20;
    let (iw, ih) = img.dimensions();
    let filter = if iw <= 112 && ih <= 112 { FilterType::Nearest } else { FilterType::Lanczos3 };
    let resized = img.resize(max_px_w, max_px_h, filter).to_rgba8();
    let (rw, rh) = resized.dimensions();
    let used_cols = ((rw + 9) / 10).max(1) as usize;
    let used_rows = ((rh + 19) / 20).max(1) as usize;
    let cx = col_1 + max_cols.saturating_sub(used_cols) / 2;
    let cy = row_1 + max_rows.saturating_sub(used_rows) / 2;

    if is_kitty {
        let mut png_buf = Vec::new();
        if DynamicImage::ImageRgba8(resized).write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png).is_ok() {
            let b64 = STANDARD.encode(&png_buf);
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            let _ = write!(out, "\x1b[{};{}H", cy, cx);
            for (i, ch) in chunks.iter().enumerate() {
                let more = usize::from(i + 1 < chunks.len());
                let s = std::str::from_utf8(ch).unwrap_or("");
                if i == 0 { let _ = write!(out, "\x1b_Ga=T,f=100,c={},r={},m={};{}\x1b\\", used_cols, used_rows, more, s); }
                else { let _ = write!(out, "\x1b_Gm={};{}\x1b\\", more, s); }
            }
            let _ = out.flush();
        }
    } else if is_sixel {
        let six = encode_sixel_single(&resized);
        if !six.is_empty() {
            let _ = write!(out, "\x1b[{};{}H{}", cy, cx, six);
            let _ = out.flush();
        }
    }
}

fn load_showcase_mon(query: &str, shiny: bool, load_hd: bool) -> Option<ShowcaseMon> {
    let data = fetch_pokemon(query, false)?;
    let id = data["id"].as_i64().unwrap_or(0);
    let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
    let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
    let genus = data["genus"].as_str().unwrap_or("").to_string();
    let generation = data["generation"].as_str().unwrap_or("").to_string();
    let height = data["height"].as_f64().unwrap_or(0.0);
    let weight = data["weight"].as_f64().unwrap_or(0.0);
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let abilities: Vec<String> = data["abilities"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
    let bst: i32 = stats.iter().map(|(_, v)| *v).sum();
    let lore: Vec<String> = data["lore"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();

    let raw_frames = fetch_animated_form_frames(&data, false, shiny, 40);
    let hd_img = if load_hd {
        let url = if shiny {
            data["hd_artwork_shiny"].as_str().filter(|s| !s.is_empty())
                .or_else(|| data["shiny_sprite"].as_str().filter(|s| !s.is_empty()))
                .or_else(|| data["hd_artwork"].as_str())
                .unwrap_or("")
        } else {
            data["hd_artwork"].as_str().filter(|s| !s.is_empty())
                .or_else(|| data["normal_sprite"].as_str())
                .unwrap_or("")
        };
        fetch_bytes(url).and_then(|b| image::load_from_memory(&b).ok()).map(|im| crop_img(&im))
    } else { None };

    Some(ShowcaseMon {
        id, name, raw_slug, genus, generation, height, weight, types, abilities, stats, bst, lore,
        cry_url, raw_frames, hd_img,
    })
}

fn lerp_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8 };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn stat_bar(val: i32, w: usize) -> String {
    let filled = ((val as f32 / 255.0) * w as f32).round().min(w as f32) as usize;
    let (r, g, b) = if val >= 120 { (80, 240, 255) } else if val >= 95 { (90, 235, 115) } else if val >= 65 { (255, 210, 75) } else { (255, 95, 95) };
    format!("{}{}", "█".repeat(filled).truecolor(r, g, b), "░".repeat(w - filled).truecolor(55, 58, 70))
}

fn build_lore_feed(lore: &[String], width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for (i, entry) in lore.iter().enumerate() {
        for (li, l) in wrap_text(entry, width.saturating_sub(2)).into_iter().enumerate() {
            lines.push(format!("{}{}", if li == 0 { "✦ " } else { "  " }, l));
        }
        if i + 1 < lore.len() { lines.push(String::new()); }
    }
    if lines.is_empty() { lines.push("✦ No Pokedex entries recorded for this specimen.".into()); }
    lines
}

fn build_info_rows(mon: &ShowcaseMon, theme: Theme, shiny: bool, right_cw: usize, total_rows: usize, lore_lines: &[String], lore_offset: usize, paused: bool) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let shiny_tag = if shiny { " ★SHINY★" } else { "" };
    rows.push(pad_right(&format!("#{:04} {}{}", mon.id, mon.name, shiny_tag), right_cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold().to_string());
    rows.push(pad_right(&format!("{}  [{}]", mon.genus, mon.generation), right_cw).truecolor(200, 210, 225).to_string());
    rows.push("─".repeat(right_cw).truecolor(theme.secondary.0 / 2 + 30, theme.secondary.1 / 2 + 30, theme.secondary.2 / 2 + 30).to_string());
    rows.push(pad_right(&format!("TYPE: {}  |  ROLE: {}", mon.types.join(" / "), detect_archetype(&mon.stats)), right_cw).truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2).bold().to_string());
    rows.push(pad_right(&format!("SIZE: {:.1}m / {:.1}kg  |  BST: {}", mon.height, mon.weight, mon.bst), right_cw).truecolor(225, 230, 240).to_string());
    rows.push(pad_right(&format!("ABIL: {}", mon.abilities.join(", ")), right_cw).truecolor(185, 200, 220).to_string());
    rows.push("─".repeat(right_cw).truecolor(theme.primary.0 / 2 + 25, theme.primary.1 / 2 + 25, theme.primary.2 / 2 + 25).to_string());

    let bar_w = right_cw.saturating_sub(14).clamp(6, 40);
    for (sn, val) in &mon.stats {
        let short = match sn.as_str() { "Sp. Atk" => "SP.ATK", "Sp. Def" => "SP.DEF", "Attack" => "ATK", "Defense" => "DEF", "Speed" => "SPEED", _ => "HP" };
        let line = format!("{} {:>3} {}", pad_right(short, 6).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(), format!("{:>3}", val).truecolor(255, 230, 120).bold(), stat_bar(*val, bar_w));
        let vis_len = 6 + 1 + 3 + 1 + bar_w;
        rows.push(format!("{}{}", line, " ".repeat(right_cw.saturating_sub(vis_len))));
    }

    rows.push("─".repeat(right_cw).truecolor(theme.secondary.0 / 2 + 30, theme.secondary.1 / 2 + 30, theme.secondary.2 / 2 + 30).to_string());
    let l_hdr = if paused { "POKEDEX LORE & TRIVIA [PAUSED]" } else { "POKEDEX LORE & TRIVIA [SCROLLING]" };
    rows.push(pad_right(l_hdr, right_cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold().to_string());

    let rem = total_rows.saturating_sub(rows.len());
    let n_lore = lore_lines.len().max(1);
    for i in 0..rem {
        let line = &lore_lines[(lore_offset + i) % n_lore];
        rows.push(pad_right(line, right_cw).truecolor(210, 220, 235).to_string());
    }
    rows.truncate(total_rows);
    while rows.len() < total_rows { rows.push(" ".repeat(right_cw)); }
    rows
}

pub fn run_showcase_mode(query: Option<&str>, mut shiny: bool, hd_mode: bool, play_cry: bool, bgm_override: Option<BgmTrack>) {
    let mut cur_query = query.map(String::from).unwrap_or_else(|| ((rand_seed() % 1025) + 1).to_string());
    let gfx_proto = if hd_mode { detect_gfx() } else { None };
    let want_hd = gfx_proto.is_some();

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Launching Showcase for '{msg}'...").unwrap());
    pb.set_message(cur_query.clone());
    pb.enable_steady_tick(Duration::from_millis(80));
    let Some(mut mon) = load_showcase_mon(&cur_query, shiny, want_hd) else {
        pb.finish_and_clear();
        eprintln!("  {}", format!("Could not load Pokemon '{}'.", cur_query).red().bold());
        return;
    };
    pb.finish_and_clear();

    let _guard = ShowcaseGuard::enter();
    let mut out = io::stdout();

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&mon.types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, true);
    if play_cry { let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone()); }

    let start = Instant::now();
    let mut last_lore_step = Instant::now();
    let mut lore_offset: usize = 0;
    let mut paused = false;
    let mut cache_key = (0usize, 0usize, 0i64, false);
    let mut cached_frames: Vec<(usize, Vec<String>)> = Vec::new();
    let mut cached_lore: Vec<String> = Vec::new();
    let mut hd_needs_emit = true;
    let mut last_draw = Instant::now() - Duration::from_secs(1);

    loop {
        if !paused && last_lore_step.elapsed() >= Duration::from_millis(1850) {
            lore_offset = lore_offset.wrapping_add(1);
            last_lore_step = Instant::now();
        }

        if event::poll(Duration::from_millis(25)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        { break; }
                        match k.code {
                            KeyCode::Char(' ') => { paused = !paused; last_draw = Instant::now() - Duration::from_secs(1); }
                            KeyCode::Char('c') | KeyCode::Char('C') => {
                                let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone());
                            }
                            KeyCode::Char('m') | KeyCode::Char('M') => {
                                bgm.toggle_mute();
                                last_draw = Instant::now() - Duration::from_secs(1);
                            }
                            KeyCode::Char('b') | KeyCode::Char('B') => {
                                let was_m = bgm.is_muted();
                                bgm.stop();
                                track = track.next();
                                bgm = BgmPlayer::start(track, was_m);
                                last_draw = Instant::now() - Duration::from_secs(1);
                            }
                            KeyCode::Char('s') | KeyCode::Char('S') => {
                                shiny = !shiny;
                                if let Some(reloaded) = load_showcase_mon(&cur_query, shiny, want_hd) {
                                    mon = reloaded;
                                    cache_key = (0, 0, 0, false);
                                    hd_needs_emit = true;
                                    last_draw = Instant::now() - Duration::from_secs(1);
                                }
                            }
                            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('r') | KeyCode::Char('R') => {
                                let next_id = ((rand_seed() % 1025) + 1).to_string();
                                if let Some(next_mon) = load_showcase_mon(&next_id, shiny, want_hd) {
                                    cur_query = next_id;
                                    mon = next_mon;
                                    lore_offset = 0;
                                    cache_key = (0, 0, 0, false);
                                    hd_needs_emit = true;
                                    if bgm_override.is_none() {
                                        let auto_t = auto_select_track(&mon.types, 0, false, false);
                                        if auto_t != track {
                                            let was_m = bgm.is_muted();
                                            bgm.stop();
                                            track = auto_t;
                                            bgm = BgmPlayer::start(track, was_m);
                                        }
                                    }
                                    if play_cry { let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone()); }
                                    last_draw = Instant::now() - Duration::from_secs(1);
                                }
                            }
                            _ => {}
                        }
                    }
                    Event::Resize(_, _) => {
                        cache_key = (0, 0, 0, false);
                        hd_needs_emit = true;
                        last_draw = Instant::now() - Duration::from_secs(1);
                    }
                    _ => {}
                }
            }
        }

        if last_draw.elapsed() < Duration::from_millis(110) { continue; }
        last_draw = Instant::now();

        let (tw, th) = term_dims();
        let theme = if shiny { Theme { primary: (255, 215, 70), secondary: (255, 120, 220) } } else { theme_for_types(&mon.types) };
        let pulse = ((start.elapsed().as_secs_f32() * 1.4).sin() * 0.5) + 0.5;
        let bcol = lerp_rgb(theme.primary, theme.secondary, pulse);
        let bv = "│".truecolor(bcol.0, bcol.1, bcol.2).to_string();

        let is_split = tw >= 92 && th >= 22;
        let box_w = tw.saturating_sub(2).clamp(34, 196);
        let box_h = th.saturating_sub(1).clamp(14, 70);
        let pad_l = tw.saturating_sub(box_w) / 2;
        let margin = " ".repeat(pad_l);
        let inner_h = box_h.saturating_sub(4).max(6);

        let bgm_tag = if bgm.is_muted() { "BGM:OFF" } else { track.name() };
        let footer_txt = if box_w >= 86 {
            format!("[C] Cry  [S] Shiny  [N] Next Random  [SPACE] Scroll  [M] {}  [B] Track  [Q] Quit", bgm_tag)
        } else {
            "[C]Cry [S]Shiny [N]Next [SPC]Lore [M]BGM [Q]Quit".into()
        };

        if is_split {
            let left_in = ((box_w.saturating_sub(3)) * 54 / 100).max(28);
            let right_in = box_w.saturating_sub(left_in + 3).max(26);
            let left_cw = left_in.saturating_sub(2);
            let right_cw = right_in.saturating_sub(2);

            let key = (tw, th, mon.id, shiny);
            if cache_key != key {
                cache_key = key;
                cached_lore = build_lore_feed(&mon.lore, right_cw);
                cached_frames.clear();
                let max_up = if tw >= 160 && th >= 36 { 3.2f32 } else if tw >= 120 { 2.4 } else { 1.7 };
                let max_px_h = (inner_h.saturating_sub(1).max(4) * 2) as u32;
                let max_w = left_cw.max(8) as u32;
                if let Some((first, _)) = mon.raw_frames.first() {
                    let (cw, ch) = first.dimensions();
                    let sc = (max_w as f32 / cw.max(1) as f32).min(max_px_h as f32 / ch.max(1) as f32).min(max_up);
                    let (fw, fh) = (((cw as f32 * sc).round() as u32).clamp(4, max_w), ((ch as f32 * sc).round() as u32).clamp(4, max_px_h));
                    for (im, _) in &mon.raw_frames {
                        cached_frames.push(render_image_halfblock(&resize_hq(im, fw, fh), false));
                    }
                }
                if cached_frames.is_empty() { cached_frames.push((8, vec!["[Sprite]".into()])); }
            }

            let right_rows = build_info_rows(&mon, theme, shiny, right_cw, inner_h, &cached_lore, lore_offset, paused);
            let use_hd_split = gfx_proto.is_some() && mon.hd_img.is_some();

            if use_hd_split {
                let (is_kitty, is_sixel) = gfx_proto.unwrap();
                if hd_needs_emit {
                    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
                    let _ = out.flush();
                }
                let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(right_in)).truecolor(bcol.0, bcol.1, bcol.2);
                let sep = format!("├{}┴{}┤", "─".repeat(left_in), "─".repeat(right_in)).truecolor(bcol.0, bcol.1, bcol.2);
                let bot = format!("╰{}╯", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2);

                let mut buf = String::with_capacity(8192);
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[1;{}H{}", pad_l + 1, top));
                let mid_col = pad_l + 2 + left_in;
                for (ri, rline) in right_rows.iter().enumerate() {
                    let r1 = ri + 2;
                    buf.push_str(&format!("\x1b[{};{}H{}", r1, pad_l + 1, bv));
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, mid_col, bv, rline, bv));
                }
                let sep_row = inner_h + 2;
                buf.push_str(&format!("\x1b[{};{}H{}", sep_row, pad_l + 1, sep));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", sep_row + 1, pad_l + 1, bv, center_str(&footer_txt, box_w - 4).truecolor(175, 205, 235), bv));
                buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", sep_row + 2, pad_l + 1, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();

                if hd_needs_emit {
                    if let Some(ref hd) = mon.hd_img {
                        emit_hd_at(&mut out, hd, pad_l + 3, 2, left_cw, inner_h, is_kitty, is_sixel);
                    }
                    hd_needs_emit = false;
                }
            } else {
                let tick = (start.elapsed().as_millis() / 160) as usize;
                let (sw, slines) = &cached_frames[tick % cached_frames.len()];
                let top_sp = inner_h.saturating_sub(slines.len()) / 2;
                let lp = (left_cw.saturating_sub(*sw)) / 2;
                let rp = left_cw.saturating_sub(*sw + lp);

                let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(right_in)).truecolor(bcol.0, bcol.1, bcol.2);
                let sep = format!("├{}┴{}┤", "─".repeat(left_in), "─".repeat(right_in)).truecolor(bcol.0, bcol.1, bcol.2);
                let bot = format!("╰{}╯", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2);

                let mut buf = String::with_capacity(20480);
                buf.push_str("\x1b[?2026h\x1b[H");
                buf.push_str(&format!("{}{}\x1b[K\r\n", margin, top));
                for ri in 0..inner_h {
                    let l_cell = if ri >= top_sp && ri < top_sp + slines.len() {
                        format!("{}{}{}", " ".repeat(lp), slines[ri - top_sp], " ".repeat(rp))
                    } else { " ".repeat(left_cw) };
                    buf.push_str(&format!("{}{} {} {} {} {}\x1b[K\r\n", margin, bv, l_cell, bv, right_rows[ri], bv));
                }
                buf.push_str(&format!("{}{}\x1b[K\r\n", margin, sep));
                buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(&footer_txt, box_w - 4).truecolor(175, 205, 235), bv));
                buf.push_str(&format!("{}{}\x1b[K\r\n\x1b[J\x1b[?2026l", margin, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
            }
        } else {
            let cw = box_w.saturating_sub(4);
            let lore_rows = 3usize;
            let sp_rows = box_h.saturating_sub(lore_rows + 8).clamp(4, 16);
            let key = (tw, th, mon.id, shiny);
            if cache_key != key {
                cache_key = key;
                cached_lore = build_lore_feed(&mon.lore, cw);
                cached_frames.clear();
                let max_px_h = (sp_rows * 2) as u32;
                let max_w = cw.max(8) as u32;
                if let Some((first, _)) = mon.raw_frames.first() {
                    let (fcw, fch) = first.dimensions();
                    let sc = (max_w as f32 / fcw.max(1) as f32).min(max_px_h as f32 / fch.max(1) as f32).min(1.4);
                    let (fw, fh) = (((fcw as f32 * sc).round() as u32).clamp(4, max_w), ((fch as f32 * sc).round() as u32).clamp(4, max_px_h));
                    for (im, _) in &mon.raw_frames {
                        cached_frames.push(render_image_halfblock(&resize_hq(im, fw, fh), false));
                    }
                }
                if cached_frames.is_empty() { cached_frames.push((8, vec!["[Sprite]".into()])); }
            }

            let tick = (start.elapsed().as_millis() / 160) as usize;
            let (sw, slines) = &cached_frames[tick % cached_frames.len()];
            let top_sp = sp_rows.saturating_sub(slines.len()) / 2;
            let lp = (cw.saturating_sub(*sw)) / 2;
            let rp = cw.saturating_sub(*sw + lp);

            let mut buf = String::with_capacity(12288);
            buf.push_str("\x1b[?2026h\x1b[H");
            buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("╭{}╮", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2)));
            let hdr = format!("#{:04} {} [{}] {}", mon.id, mon.name, mon.types.join("/"), if shiny { "★" } else { "" });
            buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(&hdr, cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(), bv));
            buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2)));
            for ri in 0..sp_rows {
                let l_cell = if ri >= top_sp && ri < top_sp + slines.len() {
                    format!("{}{}{}", " ".repeat(lp), slines[ri - top_sp], " ".repeat(rp))
                } else { " ".repeat(cw) };
                buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, l_cell, bv));
            }
            buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2)));
            let n_l = cached_lore.len().max(1);
            for i in 0..lore_rows {
                buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, pad_right(&cached_lore[(lore_offset + i) % n_l], cw).truecolor(210, 220, 235), bv));
            }
            buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2)));
            buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(&footer_txt, cw).truecolor(175, 205, 235), bv));
            buf.push_str(&format!("{}{}\x1b[K\r\n\x1b[J\x1b[?2026l", margin, format!("╰{}╯", "─".repeat(box_w - 2)).truecolor(bcol.0, bcol.1, bcol.2)));
            let _ = out.write_all(buf.as_bytes());
            let _ = out.flush();
        }
    }
}
