use std::io::{self, Cursor, Write};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::audio::{auto_select_track, BgmPlayer, BgmTrack};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_image, fetch_animated_form_frames, fetch_first_image,
    pixel_sprite_candidates, render_image_halfblock, resize_hq, scale_pixel_art_for_gfx,
};
use crate::{
    center_str, detect_archetype, fetch_pokemon, pad_right, rand_seed, spawn_play_cry, term_dims,
    theme_for_types, wrap_text, Rgb, Theme,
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
    data: Value,
    id: i64,
    name: String,
    raw_slug: String,
    genus: String,
    generation: String,
    category_tag: String,
    height: f64,
    weight: f64,
    types: Vec<String>,
    abilities: Vec<String>,
    stats: Vec<(String, i32)>,
    bst: i32,
    lore: Vec<String>,
    cry_url: String,
    form_slugs: Vec<String>,
    pixel_img: Option<DynamicImage>,
    hd_img: Option<DynamicImage>,
    raw_frames: Vec<(DynamicImage, u64)>,
}

impl ShowcaseMon {
    fn ensure_pixel_img(&mut self, shiny: bool) {
        if self.pixel_img.is_some() { return; }
        let n_sp = self.data["normal_sprite"].as_str().unwrap_or("");
        let s_sp = self.data["shiny_sprite"].as_str().unwrap_or("");
        let n_hd = self.data["hd_artwork"].as_str().unwrap_or("");
        let s_hd = self.data["hd_artwork_shiny"].as_str().unwrap_or("");
        let urls = if shiny {
            let mut u = pixel_sprite_candidates(&self.raw_slug, s_sp, s_hd, true);
            if !n_sp.is_empty() { u.push(n_sp.to_string()); }
            if !n_hd.is_empty() { u.push(n_hd.to_string()); }
            u
        } else {
            pixel_sprite_candidates(&self.raw_slug, n_sp, n_hd, false)
        };
        self.pixel_img = fetch_first_image(&urls);
    }

    fn ensure_hd_img(&mut self, shiny: bool) {
        if self.hd_img.is_some() { return; }
        let n_sp = self.data["normal_sprite"].as_str().unwrap_or("");
        let s_sp = self.data["shiny_sprite"].as_str().unwrap_or("");
        let n_hd = self.data["hd_artwork"].as_str().unwrap_or("");
        let s_hd = self.data["hd_artwork_shiny"].as_str().unwrap_or("");
        let urls = if shiny {
            vec![s_hd.to_string(), s_sp.to_string(), n_hd.to_string(), n_sp.to_string()]
        } else {
            vec![n_hd.to_string(), n_sp.to_string()]
        };
        self.hd_img = fetch_first_image(&urls);
    }

    fn ensure_anim_frames(&mut self, shiny: bool) {
        if !self.raw_frames.is_empty() { return; }
        self.raw_frames = fetch_animated_form_frames(&self.data, false, shiny, 36);
    }

    fn active_gfx(&self, hd_mode: bool) -> Option<&DynamicImage> {
        if hd_mode {
            self.hd_img.as_ref().or(self.pixel_img.as_ref())
        } else {
            self.pixel_img.as_ref().or(self.hd_img.as_ref())
        }
    }
}

fn load_showcase_mon(query: &str, shiny: bool, want_hd: bool, want_anim: bool) -> Option<ShowcaseMon> {
    let data = fetch_pokemon(query, false)?;
    let id = data["id"].as_i64().unwrap_or(0);
    let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
    let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
    let genus = data["genus"].as_str().unwrap_or("").to_string();
    let generation = data["generation"].as_str().unwrap_or("").to_string();
    let category_tag = data["category_tag"].as_str().unwrap_or("").to_string();
    let height = data["height"].as_f64().unwrap_or(0.0);
    let weight = data["weight"].as_f64().unwrap_or(0.0);
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let abilities: Vec<String> = data["abilities"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
    let bst: i32 = stats.iter().map(|(_, v)| *v).sum();
    let lore: Vec<String> = data["lore"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();

    let mut form_slugs: Vec<String> = data["form_slugs"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if !form_slugs.iter().any(|s| s.eq_ignore_ascii_case(&raw_slug)) {
        form_slugs.insert(0, raw_slug.clone());
    }

    let mut mon = ShowcaseMon {
        data, id, name, raw_slug, genus, generation, category_tag, height, weight,
        types, abilities, stats, bst, lore, cry_url, form_slugs,
        pixel_img: None, hd_img: None, raw_frames: Vec::new(),
    };

    if want_anim {
        mon.ensure_anim_frames(shiny);
    } else if want_hd {
        mon.ensure_hd_img(shiny);
    } else {
        mon.ensure_pixel_img(shiny);
    }
    Some(mon)
}

fn emit_gfx_at(
    out: &mut io::Stdout,
    img: &DynamicImage,
    col_1: usize,
    row_1: usize,
    max_cols: usize,
    max_rows: usize,
    is_kitty: bool,
    is_sixel: bool,
    pixel_art: bool,
) {
    let safe_cols = max_cols.saturating_sub(2).max(6);
    let safe_rows = max_rows.saturating_sub(1).max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let max_px_w = (safe_cols as u32) * cell_w;
    let max_px_h = (safe_rows as u32) * cell_h;

    let resized = if pixel_art {
        scale_pixel_art_for_gfx(img, max_px_w, max_px_h)
    } else {
        let (iw, ih) = img.dimensions();
        if iw <= 128 && ih <= 128 {
            scale_pixel_art_for_gfx(img, max_px_w, max_px_h)
        } else {
            img.resize(max_px_w, max_px_h, FilterType::Lanczos3).to_rgba8()
        }
    };

    let (rw, rh) = resized.dimensions();
    if is_kitty {
        let used_cols = ((rw + cell_w - 1) / cell_w).clamp(1, safe_cols as u32) as usize;
        let used_rows = ((rh + cell_h - 1) / cell_h).clamp(1, safe_rows as u32) as usize;
        let cx = col_1 + max_cols.saturating_sub(used_cols) / 2;
        let cy = row_1 + max_rows.saturating_sub(used_rows) / 2;
        let mut png_buf = Vec::new();
        if DynamicImage::ImageRgba8(resized).write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png).is_ok() {
            let b64 = STANDARD.encode(&png_buf);
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            let _ = write!(out, "\x1b[{};{}H", cy, cx);
            for (i, ch) in chunks.iter().enumerate() {
                let more = usize::from(i + 1 < chunks.len());
                let s = std::str::from_utf8(ch).unwrap_or("");
                if i == 0 {
                    let _ = write!(out, "\x1b_Ga=T,f=100,c={},r={},m={};{}\x1b\\", used_cols, used_rows, more, s);
                } else {
                    let _ = write!(out, "\x1b_Gm={};{}\x1b\\", more, s);
                }
            }
            let _ = out.flush();
        }
    } else if is_sixel {
        let est_cols = ((rw + 8) / 9).clamp(1, safe_cols as u32) as usize;
        let est_rows = ((rh + 17) / 18).clamp(1, safe_rows as u32) as usize;
        let cx = col_1 + max_cols.saturating_sub(est_cols) / 2;
        let cy = row_1 + max_rows.saturating_sub(est_rows) / 2;
        let six = encode_sixel_image(&resized);
        if !six.is_empty() {
            let _ = write!(out, "\x1b[{};{}H{}", cy, cx, six);
            let _ = out.flush();
        }
    }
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
    let wrap_w = width.saturating_sub(2).max(12);
    for (i, entry) in lore.iter().enumerate() {
        for (li, l) in wrap_text(entry, wrap_w).into_iter().enumerate() {
            lines.push(format!("{}{}", if li == 0 { "✦ " } else { "  " }, l));
        }
        if i + 1 < lore.len() { lines.push(String::new()); }
    }
    if lines.is_empty() { lines.push("✦ No Pokedex entries recorded for this specimen.".into()); }
    lines
}

fn build_info_rows(
    mon: &ShowcaseMon,
    theme: Theme,
    shiny: bool,
    mode_tag: &str,
    form_pos: usize,
    form_total: usize,
    right_cw: usize,
    total_rows: usize,
    lore_lines: &[String],
    lore_offset: usize,
    paused: bool,
) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let shiny_tag = if shiny { " ★SHINY★" } else { "" };
    let cat_tag = if mon.category_tag.is_empty() { String::new() } else { format!(" [{}]", mon.category_tag.to_uppercase()) };
    rows.push(pad_right(&format!("#{:04} {}{}", mon.id, mon.name, shiny_tag), right_cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold().to_string());
    rows.push(pad_right(&format!("{} [{}]{} [{}]", mon.genus, mon.generation, cat_tag, mode_tag), right_cw).truecolor(200, 210, 225).to_string());
    if form_total > 1 {
        rows.push(pad_right(&format!("FORM {}/{}: {}  ([F]/[←/→] Switch)", form_pos + 1, form_total, mon.raw_slug), right_cw).truecolor(255, 215, 105).bold().to_string());
    }
    rows.push("─".repeat(right_cw).truecolor(theme.secondary.0 / 2 + 30, theme.secondary.1 / 2 + 30, theme.secondary.2 / 2 + 30).to_string());
    rows.push(pad_right(&format!("TYPE: {}  |  ROLE: {}", mon.types.join(" / "), detect_archetype(&mon.stats)), right_cw).truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2).bold().to_string());
    rows.push(pad_right(&format!("SIZE: {:.1}m / {:.1}kg  |  BST: {}", mon.height, mon.weight, mon.bst), right_cw).truecolor(225, 230, 240).to_string());
    rows.push(pad_right(&format!("ABIL: {}", mon.abilities.join(", ")), right_cw).truecolor(185, 200, 220).to_string());
    rows.push("─".repeat(right_cw).truecolor(theme.primary.0 / 2 + 25, theme.primary.1 / 2 + 25, theme.primary.2 / 2 + 25).to_string());

    let bar_w = right_cw.saturating_sub(12).clamp(6, 40);
    for (sn, val) in &mon.stats {
        let short = match sn.as_str() { "Sp. Atk" => "SP.ATK", "Sp. Def" => "SP.DEF", "Attack" => "ATK", "Defense" => "DEF", "Speed" => "SPEED", _ => "HP" };
        let line = format!("{} {:>3} {}", pad_right(short, 6).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(), format!("{:>3}", val).truecolor(255, 230, 120).bold(), stat_bar(*val, bar_w));
        let vis_len = 11 + bar_w;
        rows.push(format!("{}{}", line, " ".repeat(right_cw.saturating_sub(vis_len))));
    }

    if rows.len() + 2 <= total_rows {
        rows.push("─".repeat(right_cw).truecolor(theme.secondary.0 / 2 + 30, theme.secondary.1 / 2 + 30, theme.secondary.2 / 2 + 30).to_string());
        let l_hdr = if paused { "POKEDEX LORE & TRIVIA [PAUSED]" } else { "POKEDEX LORE & TRIVIA [SCROLLING]" };
        rows.push(pad_right(l_hdr, right_cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold().to_string());

        let rem = total_rows.saturating_sub(rows.len());
        let n_lore = lore_lines.len().max(1);
        for i in 0..rem {
            let line = &lore_lines[(lore_offset + i) % n_lore];
            rows.push(pad_right(line, right_cw).truecolor(210, 220, 235).to_string());
        }
    }
    rows.truncate(total_rows);
    while rows.len() < total_rows { rows.push(" ".repeat(right_cw)); }
    rows
}

fn bake_halfblock_frames(mon: &ShowcaseMon, max_w: u32, max_px_h: u32) -> Vec<(usize, Vec<String>)> {
    let mut out = Vec::new();
    if let Some((first, _)) = mon.raw_frames.first() {
        let (cw, ch) = first.dimensions();
        let (fw, fh) = if cw <= max_w && ch <= max_px_h {
            let k = (max_w / cw.max(1)).min(max_px_h / ch.max(1)).clamp(1, 3);
            (cw * k, (((ch * k) + 1) / 2) * 2)
        } else {
            let sc = (max_w as f32 / cw.max(1) as f32).min(max_px_h as f32 / ch.max(1) as f32);
            let w = ((cw as f32 * sc).round() as u32).clamp(4, max_w);
            let raw_h = ((ch as f32 * sc).round() as u32).clamp(4, max_px_h);
            (w, (((raw_h + 1) / 2) * 2).clamp(4, max_px_h))
        };
        for (im, _) in &mon.raw_frames {
            out.push(render_image_halfblock(&resize_hq(im, fw, fh), false));
        }
    }
    if out.is_empty() { out.push((8, vec!["[Sprite]".into()])); }
    out
}

pub fn run_showcase_mode(query: Option<&str>, mut shiny: bool, mut hd_mode: bool, play_cry: bool, bgm_override: Option<BgmTrack>) {
    let mut cur_query = query.map(String::from).unwrap_or_else(|| ((rand_seed() % 1025) + 1).to_string());
    let gfx_proto = detect_terminal_gfx();
    let mut anim_mode = gfx_proto.is_none();

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Launching Showcase for '{msg}'...").unwrap());
    pb.set_message(cur_query.clone());
    pb.enable_steady_tick(Duration::from_millis(80));
    let Some(mut mon) = load_showcase_mon(&cur_query, shiny, hd_mode && !anim_mode, anim_mode) else {
        pb.finish_and_clear();
        eprintln!("  {}", format!("Could not load Pokemon '{}'.", cur_query).red().bold());
        return;
    };
    pb.finish_and_clear();

    let mut forms: Vec<String> = mon.form_slugs.clone();
    let mut form_idx: usize = forms.iter().position(|s| s.eq_ignore_ascii_case(&mon.raw_slug)).unwrap_or(0);

    let _guard = ShowcaseGuard::enter();
    let mut out = io::stdout();

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&mon.types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, true);
    if play_cry { let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone()); }

    let start = Instant::now();
    let mut last_lore_step = Instant::now();
    let mut lore_offset: usize = 0;
    let mut paused = false;
    let mut cache_key = (0usize, 0usize, String::new(), false, false, false);
    let mut cached_frames: Vec<(usize, Vec<String>)> = Vec::new();
    let mut cached_lore: Vec<String> = Vec::new();
    let mut gfx_needs_emit = true;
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
                            KeyCode::Char('h') | KeyCode::Char('H') => {
                                if gfx_proto.is_some() {
                                    if anim_mode { anim_mode = false; hd_mode = true; }
                                    else { hd_mode = !hd_mode; }
                                    if hd_mode { mon.ensure_hd_img(shiny); } else { mon.ensure_pixel_img(shiny); }
                                    gfx_needs_emit = true;
                                    last_draw = Instant::now() - Duration::from_secs(1);
                                }
                            }
                            KeyCode::Char('a') | KeyCode::Char('A') => {
                                if gfx_proto.is_some() {
                                    anim_mode = !anim_mode;
                                    if anim_mode {
                                        mon.ensure_anim_frames(shiny);
                                        let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
                                        let _ = out.flush();
                                    } else if hd_mode {
                                        mon.ensure_hd_img(shiny);
                                    } else {
                                        mon.ensure_pixel_img(shiny);
                                    }
                                    cache_key = (0, 0, String::new(), false, false, false);
                                    gfx_needs_emit = true;
                                    last_draw = Instant::now() - Duration::from_secs(1);
                                }
                            }
                            KeyCode::Char('s') | KeyCode::Char('S') => {
                                shiny = !shiny;
                                if let Some(reloaded) = load_showcase_mon(&cur_query, shiny, hd_mode && !anim_mode, anim_mode) {
                                    mon = reloaded;
                                    cache_key = (0, 0, String::new(), false, false, false);
                                    gfx_needs_emit = true;
                                    last_draw = Instant::now() - Duration::from_secs(1);
                                }
                            }
                            KeyCode::Char('f') | KeyCode::Char('F') | KeyCode::Right => {
                                if forms.len() > 1 {
                                    form_idx = (form_idx + 1) % forms.len();
                                    let target = forms[form_idx].clone();
                                    if let Some(next_form) = load_showcase_mon(&target, shiny, hd_mode && !anim_mode, anim_mode) {
                                        cur_query = target;
                                        mon = next_form;
                                        cache_key = (0, 0, String::new(), false, false, false);
                                        gfx_needs_emit = true;
                                        if play_cry { let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone()); }
                                        last_draw = Instant::now() - Duration::from_secs(1);
                                    }
                                }
                            }
                            KeyCode::Left => {
                                if forms.len() > 1 {
                                    form_idx = (form_idx + forms.len() - 1) % forms.len();
                                    let target = forms[form_idx].clone();
                                    if let Some(prev_form) = load_showcase_mon(&target, shiny, hd_mode && !anim_mode, anim_mode) {
                                        cur_query = target;
                                        mon = prev_form;
                                        cache_key = (0, 0, String::new(), false, false, false);
                                        gfx_needs_emit = true;
                                        if play_cry { let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone()); }
                                        last_draw = Instant::now() - Duration::from_secs(1);
                                    }
                                }
                            }
                            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('r') | KeyCode::Char('R') => {
                                let next_id = ((rand_seed() % 1025) + 1).to_string();
                                if let Some(next_mon) = load_showcase_mon(&next_id, shiny, hd_mode && !anim_mode, anim_mode) {
                                    cur_query = next_id;
                                    forms = next_mon.form_slugs.clone();
                                    form_idx = forms.iter().position(|s| s.eq_ignore_ascii_case(&next_mon.raw_slug)).unwrap_or(0);
                                    mon = next_mon;
                                    lore_offset = 0;
                                    cache_key = (0, 0, String::new(), false, false, false);
                                    gfx_needs_emit = true;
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
                        cache_key = (0, 0, String::new(), false, false, false);
                        gfx_needs_emit = true;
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

        let is_split = tw >= 84 && th >= 20;
        let box_w = tw.saturating_sub(2).clamp(32, 196).min(tw);
        let box_h = th.clamp(14, 70).min(th);
        let col0 = tw.saturating_sub(box_w) / 2 + 1;
        let row0 = th.saturating_sub(box_h) / 2 + 1;

        let mode_tag = if anim_mode { "ANIM" } else if hd_mode { "HD" } else { "PIXEL" };
        let bgm_tag = if bgm.is_muted() { "BGM:OFF" } else { track.name() };
        let form_hint = if forms.len() > 1 { format!("[F] Form({}/{})  ", form_idx + 1, forms.len()) } else { String::new() };
        let gfx_hint = if gfx_proto.is_some() { "[H] HD/Px  [A] Anim  " } else { "" };
        let footer_txt = if box_w >= 96 {
            format!("{}[S] Shiny  {}[N] Random  [C] Cry  [SPC] Lore  [M] {}  [B] Track  [Q] Quit", form_hint, gfx_hint, bgm_tag)
        } else if box_w >= 62 {
            format!("{}[S]Shiny [H]HD [A]Anim [N]Next [C]Cry [M]BGM [Q]Quit", if forms.len() > 1 { "[F]Form " } else { "" })
        } else {
            "[F]Frm [S]Shn [H]HD [N]Nxt [Q]Quit".into()
        };

        let use_gfx = gfx_proto.is_some() && !anim_mode && mon.active_gfx(hd_mode).is_some();

        if is_split {
            let inner_h = box_h.saturating_sub(4).max(8);
            let left_in = ((box_w.saturating_sub(3)) * 52 / 100).clamp(24, (box_w.saturating_sub(3)).saturating_sub(26).max(24));
            let right_in = box_w.saturating_sub(left_in + 3).max(24);
            let left_cw = left_in.saturating_sub(2);
            let right_cw = right_in.saturating_sub(2);

            let key = (tw, th, mon.raw_slug.clone(), shiny, hd_mode, anim_mode);
            if cache_key != key {
                cache_key = key;
                cached_lore = build_lore_feed(&mon.lore, right_cw);
                if !use_gfx {
                    mon.ensure_anim_frames(shiny);
                    cached_frames = bake_halfblock_frames(&mon, left_cw.max(8) as u32, (inner_h.saturating_sub(1).max(4) * 2) as u32);
                }
            }

            let right_rows = build_info_rows(&mon, theme, shiny, mode_tag, form_idx, forms.len(), right_cw, inner_h, &cached_lore, lore_offset, paused);
            let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(right_in)).truecolor(bcol.0, bcol.1, bcol.2);
            let sep = format!("├{}┴{}┤", "─".repeat(left_in), "─".repeat(right_in)).truecolor(bcol.0, bcol.1, bcol.2);
            let bot = format!("╰{}╯", "─".repeat(box_w.saturating_sub(2))).truecolor(bcol.0, bcol.1, bcol.2);
            let mid_col = col0 + 1 + left_in;
            let sep_row = row0 + 1 + inner_h;

            if use_gfx {
                let (is_kitty, is_sixel) = gfx_proto.unwrap();
                if gfx_needs_emit {
                    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
                    let _ = out.flush();
                }

                let mut buf = String::with_capacity(8192);
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[{};{}H{}", row0, col0, top));
                for (ri, rline) in right_rows.iter().enumerate() {
                    let r1 = row0 + 1 + ri;
                    buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, mid_col, bv, rline, bv));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", sep_row, col0, sep));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", sep_row + 1, col0, bv, center_str(&footer_txt, box_w.saturating_sub(4)).truecolor(175, 205, 235), bv));
                buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", sep_row + 2, col0, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();

                if gfx_needs_emit {
                    if let Some(img) = mon.active_gfx(hd_mode) {
                        emit_gfx_at(&mut out, img, col0 + 2, row0 + 1, left_cw, inner_h, is_kitty, is_sixel, !hd_mode);
                    }
                    gfx_needs_emit = false;
                }
            } else {
                let tick = (start.elapsed().as_millis() / 160) as usize;
                let (sw, slines) = &cached_frames[tick % cached_frames.len()];
                let top_sp = inner_h.saturating_sub(slines.len()) / 2;
                let lp = left_cw.saturating_sub(*sw) / 2;
                let rp = left_cw.saturating_sub(*sw + lp);

                let mut buf = String::with_capacity(20480);
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[{};{}H{}", row0, col0, top));
                for (ri, rline) in right_rows.iter().enumerate() {
                    let r1 = row0 + 1 + ri;
                    let l_cell = if ri >= top_sp && ri < top_sp + slines.len() {
                        format!("{}{}{}", " ".repeat(lp), slines[ri - top_sp], " ".repeat(rp))
                    } else { " ".repeat(left_cw) };
                    buf.push_str(&format!("\x1b[{};{}H{} {} {} {} {}", r1, col0, bv, l_cell, bv, rline, bv));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", sep_row, col0, sep));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", sep_row + 1, col0, bv, center_str(&footer_txt, box_w.saturating_sub(4)).truecolor(175, 205, 235), bv));
                buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", sep_row + 2, col0, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
            }
        } else {
            let inner = box_w.saturating_sub(2);
            let cw = box_w.saturating_sub(4).max(12);
            let lore_rows: usize = if box_h >= 20 { 3 } else { 2 };
            let art_h = box_h.saturating_sub(lore_rows + 7).max(4);
            let can_stack_gfx = use_gfx && art_h >= 6;

            let key = (tw, th, mon.raw_slug.clone(), shiny, hd_mode, anim_mode);
            if cache_key != key {
                cache_key = key;
                cached_lore = build_lore_feed(&mon.lore, cw);
                if !can_stack_gfx {
                    mon.ensure_anim_frames(shiny);
                    cached_frames = bake_halfblock_frames(&mon, cw.max(8) as u32, (art_h * 2) as u32);
                }
            }

            let form_s = if forms.len() > 1 { format!(" ({}/{})", form_idx + 1, forms.len()) } else { String::new() };
            let hdr = format!("#{:04} {}{} [{}]{} [{}]", mon.id, mon.name, form_s, mon.types.join("/"), if shiny { " ★" } else { "" }, mode_tag);
            let top = format!("╭{}╮", "─".repeat(inner)).truecolor(bcol.0, bcol.1, bcol.2);
            let sep = format!("├{}┤", "─".repeat(inner)).truecolor(bcol.0, bcol.1, bcol.2);
            let bot = format!("╰{}╯", "─".repeat(inner)).truecolor(bcol.0, bcol.1, bcol.2);
            let n_l = cached_lore.len().max(1);
            let lore_start_r = row0 + 4 + art_h;
            let foot_sep_r = lore_start_r + lore_rows;

            if can_stack_gfx {
                let (is_kitty, is_sixel) = gfx_proto.unwrap();
                if gfx_needs_emit {
                    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
                    let _ = out.flush();
                }

                let mut buf = String::with_capacity(8192);
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[{};{}H{}", row0, col0, top));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", row0 + 1, col0, bv, center_str(&hdr, cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(), bv));
                buf.push_str(&format!("\x1b[{};{}H{}", row0 + 2, col0, sep));
                for ri in 0..art_h {
                    let r1 = row0 + 3 + ri;
                    buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                    buf.push_str(&format!("\x1b[{};{}H{}", r1, col0 + box_w - 1, bv));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", row0 + 3 + art_h, col0, sep));
                for i in 0..lore_rows {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", lore_start_r + i, col0, bv, pad_right(&cached_lore[(lore_offset + i) % n_l], cw).truecolor(210, 220, 235), bv));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", foot_sep_r, col0, sep));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", foot_sep_r + 1, col0, bv, center_str(&footer_txt, cw).truecolor(175, 205, 235), bv));
                buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", foot_sep_r + 2, col0, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();

                if gfx_needs_emit {
                    if let Some(img) = mon.active_gfx(hd_mode) {
                        emit_gfx_at(&mut out, img, col0 + 2, row0 + 3, cw, art_h, is_kitty, is_sixel, !hd_mode);
                    }
                    gfx_needs_emit = false;
                }
            } else {
                let tick = (start.elapsed().as_millis() / 160) as usize;
                let (sw, slines) = &cached_frames[tick % cached_frames.len()];
                let top_sp = art_h.saturating_sub(slines.len()) / 2;
                let lp = cw.saturating_sub(*sw) / 2;
                let rp = cw.saturating_sub(*sw + lp);

                let mut buf = String::with_capacity(14336);
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[{};{}H{}", row0, col0, top));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", row0 + 1, col0, bv, center_str(&hdr, cw).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(), bv));
                buf.push_str(&format!("\x1b[{};{}H{}", row0 + 2, col0, sep));
                for ri in 0..art_h {
                    let l_cell = if ri >= top_sp && ri < top_sp + slines.len() {
                        format!("{}{}{}", " ".repeat(lp), slines[ri - top_sp], " ".repeat(rp))
                    } else { " ".repeat(cw) };
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", row0 + 3 + ri, col0, bv, l_cell, bv));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", row0 + 3 + art_h, col0, sep));
                for i in 0..lore_rows {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", lore_start_r + i, col0, bv, pad_right(&cached_lore[(lore_offset + i) % n_l], cw).truecolor(210, 220, 235), bv));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", foot_sep_r, col0, sep));
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", foot_sep_r + 1, col0, bv, center_str(&footer_txt, cw).truecolor(175, 205, 235), bv));
                buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", foot_sep_r + 2, col0, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
            }
        }
    }
}
