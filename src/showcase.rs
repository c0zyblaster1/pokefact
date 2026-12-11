use std::io::{self, Cursor, Write};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::audio::{auto_select_track, play_sfx, BgmPlayer, BgmTrack, SfxKind};
use crate::graphics::{
    bake_gfx_anim_frames, detect_terminal_gfx, encode_sixel_image, fetch_animated_form_frames,
    fetch_first_image, fit_quadrant_box, pixel_sprite_candidates, render_image_quadrant,
    resize_pixel_crisp, scale_pixel_art_for_gfx,
};
use crate::{
    center_str, detect_archetype, display_width, fetch_pokemon, pad_right, rand_seed,
    spawn_play_cry, term_dims, theme_for_types, wrap_text, Rgb, Theme,
};

struct ShowcaseGuard {
    used_stty: bool,
}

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

impl Drop for ShowcaseGuard {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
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
    fn from_data(data: Value, shiny: bool, want_hd: bool) -> Self {
        let id = data["id"].as_i64().unwrap_or(0);
        let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
        let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
        let genus = data["genus"].as_str().unwrap_or("").to_string();
        let generation = data["generation"].as_str().unwrap_or("").to_string();
        let category_tag = data["category_tag"].as_str().unwrap_or("").to_string();
        let height = data["height"].as_f64().unwrap_or(1.0);
        let weight = data["weight"].as_f64().unwrap_or(0.0);
        let types: Vec<String> = data["types"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let abilities: Vec<String> = data["abilities"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let stats: Vec<(String, i32)> = data["stats"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32)))
            .collect();
        let bst: i32 = stats.iter().map(|(_, v)| *v).sum();
        let lore: Vec<String> = data["lore"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();

        let mut form_slugs: Vec<String> = data["form_slugs"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if !form_slugs.iter().any(|s| s.eq_ignore_ascii_case(&raw_slug)) {
            form_slugs.insert(0, raw_slug.clone());
        }

        let mut mon = Self {
            data,
            id,
            name,
            raw_slug,
            genus,
            generation,
            category_tag,
            height,
            weight,
            types,
            abilities,
            stats,
            bst,
            lore,
            cry_url,
            form_slugs,
            pixel_img: None,
            hd_img: None,
            raw_frames: Vec::new(),
        };

        if want_hd {
            mon.ensure_hd_img(shiny);
        } else {
            mon.ensure_anim_frames(shiny);
        }
        mon
    }

    fn ensure_pixel_img(&mut self, shiny: bool) {
        if self.pixel_img.is_some() {
            return;
        }
        let n_sp = self.data["normal_sprite"].as_str().unwrap_or("");
        let s_sp = self.data["shiny_sprite"].as_str().unwrap_or("");
        let n_hd = self.data["hd_artwork"].as_str().unwrap_or("");
        let s_hd = self.data["hd_artwork_shiny"].as_str().unwrap_or("");
        let urls = if shiny {
            let mut u = pixel_sprite_candidates(&self.raw_slug, s_sp, s_hd, true);
            if !n_sp.is_empty() {
                u.push(n_sp.to_string());
            }
            if !n_hd.is_empty() {
                u.push(n_hd.to_string());
            }
            u
        } else {
            pixel_sprite_candidates(&self.raw_slug, n_sp, n_hd, false)
        };
        self.pixel_img = fetch_first_image(&urls);
    }

    fn ensure_hd_img(&mut self, shiny: bool) {
        if self.hd_img.is_some() {
            return;
        }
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
        if !self.raw_frames.is_empty() {
            return;
        }
        self.raw_frames = fetch_animated_form_frames(&self.data, false, shiny, 36);
        if self.raw_frames.is_empty() {
            self.ensure_pixel_img(shiny);
            if let Some(im) = self.pixel_img.clone() {
                self.raw_frames.push((im, 160));
            }
        }
    }

    fn hd_or_fallback(&self) -> Option<&DynamicImage> {
        self.hd_img
            .as_ref()
            .or(self.pixel_img.as_ref())
            .or_else(|| self.raw_frames.first().map(|(im, _)| im))
    }
}

fn load_showcase_mon(
    query: &str,
    base_data: Option<&Value>,
    shiny: bool,
    want_hd: bool,
) -> Option<ShowcaseMon> {
    if let Some(data) = fetch_pokemon(query, false) {
        return Some(ShowcaseMon::from_data(data, shiny, want_hd));
    }
    let base = base_data?;
    let gal = base["forms_gallery"].as_array()?;
    let entry = gal.iter().find(|it| {
        it["slug"]
            .as_str()
            .map(|s| s.eq_ignore_ascii_case(query))
            .unwrap_or(false)
    })?;
    let mut patched = base.clone();
    if let Some(obj) = patched.as_object_mut() {
        let slug = entry["slug"].as_str().unwrap_or(query).to_string();
        let label = entry["label"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| slug.replace('-', " ").to_uppercase());
        obj.insert("raw_slug".into(), Value::String(slug));
        obj.insert("name".into(), Value::String(label));
        obj.insert("animated_sprite".into(), Value::String(String::new()));
        if let Some(v) = entry["pixel"].as_str().filter(|s| !s.is_empty()) {
            obj.insert("normal_sprite".into(), Value::String(v.to_string()));
        }
        if let Some(v) = entry["pixel_shiny"].as_str().filter(|s| !s.is_empty()) {
            obj.insert("shiny_sprite".into(), Value::String(v.to_string()));
        }
        if let Some(v) = entry["hd"].as_str().filter(|s| !s.is_empty()) {
            obj.insert("hd_artwork".into(), Value::String(v.to_string()));
        }
        if let Some(v) = entry["hd_shiny"].as_str().filter(|s| !s.is_empty()) {
            obj.insert("hd_artwork_shiny".into(), Value::String(v.to_string()));
        }
    }
    Some(ShowcaseMon::from_data(patched, shiny, want_hd))
}

#[allow(clippy::too_many_arguments)]
fn emit_static_gfx_at(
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
        if DynamicImage::ImageRgba8(resized)
            .write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
            .is_ok()
        {
            let b64 = STANDARD.encode(&png_buf);
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            let _ = write!(out, "\x1b[{};{}H\x1b_Ga=d,d=i,i=77,q=2\x1b\\", cy, cx);
            for (i, ch) in chunks.iter().enumerate() {
                let more = usize::from(i + 1 < chunks.len());
                let s = std::str::from_utf8(ch).unwrap_or("");
                if i == 0 {
                    let _ = write!(
                        out,
                        "\x1b_Ga=T,f=100,i=77,q=2,c={},r={},m={};{}\x1b\\",
                        used_cols, used_rows, more, s
                    );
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
    let mix = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8
    };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn stat_bar(val: i32, w: usize) -> String {
    let filled = ((val as f32 / 255.0) * w as f32).round().min(w as f32) as usize;
    let (r, g, b) = if val >= 120 {
        (80, 240, 255)
    } else if val >= 95 {
        (90, 235, 115)
    } else if val >= 65 {
        (255, 210, 75)
    } else {
        (255, 95, 95)
    };
    format!(
        "{}{}",
        "█".repeat(filled).truecolor(r, g, b),
        "░".repeat(w - filled).truecolor(55, 58, 70)
    )
}

fn build_lore_feed(lore: &[String], width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let wrap_w = width.saturating_sub(2).max(12);
    for (i, entry) in lore.iter().enumerate() {
        for (li, l) in wrap_text(entry, wrap_w).into_iter().enumerate() {
            lines.push(format!("{}{}", if li == 0 { "✦ " } else { "  " }, l));
        }
        if i + 1 < lore.len() {
            lines.push(String::new());
        }
    }
    if lines.is_empty() {
        lines.push("✦ No Pokedex entries recorded for this specimen.".into());
    }
    lines
}

#[allow(clippy::too_many_arguments)]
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
    lore_paused: bool,
) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let shiny_tag = if shiny { " ★SHINY★" } else { "" };
    let cat_tag = if mon.category_tag.is_empty() {
        String::new()
    } else {
        format!(" [{}]", mon.category_tag.to_uppercase())
    };
    rows.push(
        pad_right(&format!("#{:04} {}{}", mon.id, mon.name, shiny_tag), right_cw)
            .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
            .bold()
            .to_string(),
    );
    rows.push(
        pad_right(
            &format!("{} [{}]{} [{}]", mon.genus, mon.generation, cat_tag, mode_tag),
            right_cw,
        )
        .truecolor(200, 210, 225)
        .to_string(),
    );
    if form_total > 1 {
        rows.push(
            pad_right(
                &format!(
                    "FORM {}/{}: {}  ([F]/[←/→] Switch)",
                    form_pos + 1,
                    form_total,
                    mon.raw_slug
                ),
                right_cw,
            )
            .truecolor(255, 215, 105)
            .bold()
            .to_string(),
        );
    }
    rows.push(
        "─"
            .repeat(right_cw)
            .truecolor(
                theme.secondary.0 / 2 + 30,
                theme.secondary.1 / 2 + 30,
                theme.secondary.2 / 2 + 30,
            )
            .to_string(),
    );
    rows.push(
        pad_right(
            &format!(
                "TYPE: {}  |  ROLE: {}",
                mon.types.join(" / "),
                detect_archetype(&mon.stats)
            ),
            right_cw,
        )
        .truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2)
        .bold()
        .to_string(),
    );
    rows.push(
        pad_right(
            &format!("SIZE: {:.1}m / {:.1}kg  |  BST: {}", mon.height, mon.weight, mon.bst),
            right_cw,
        )
        .truecolor(225, 230, 240)
        .to_string(),
    );
    rows.push(
        pad_right(&format!("ABIL: {}", mon.abilities.join(", ")), right_cw)
            .truecolor(185, 200, 220)
            .to_string(),
    );
    rows.push(
        "─"
            .repeat(right_cw)
            .truecolor(
                theme.primary.0 / 2 + 25,
                theme.primary.1 / 2 + 25,
                theme.primary.2 / 2 + 25,
            )
            .to_string(),
    );

    let bar_w = right_cw.saturating_sub(12).clamp(6, 40);
    for (sn, val) in &mon.stats {
        let short = match sn.as_str() {
            "Sp. Atk" => "SP.ATK",
            "Sp. Def" => "SP.DEF",
            "Attack" => "ATK",
            "Defense" => "DEF",
            "Speed" => "SPEED",
            _ => "HP",
        };
        let line = format!(
            "{} {:>3} {}",
            pad_right(short, 6)
                .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                .bold(),
            format!("{:>3}", val).truecolor(255, 230, 120).bold(),
            stat_bar(*val, bar_w)
        );
        let vis_len = 11 + bar_w;
        rows.push(format!("{}{}", line, " ".repeat(right_cw.saturating_sub(vis_len))));
    }

    if rows.len() + 2 <= total_rows {
        rows.push(
            "─"
                .repeat(right_cw)
                .truecolor(
                    theme.secondary.0 / 2 + 30,
                    theme.secondary.1 / 2 + 30,
                    theme.secondary.2 / 2 + 30,
                )
                .to_string(),
        );
        let l_hdr = if lore_paused {
            "POKEDEX LORE & TRIVIA [PAUSED]"
        } else {
            "POKEDEX LORE & TRIVIA [SCROLLING]"
        };
        rows.push(
            pad_right(l_hdr, right_cw)
                .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                .bold()
                .to_string(),
        );

        let rem = total_rows.saturating_sub(rows.len());
        let n_lore = lore_lines.len().max(1);
        for i in 0..rem {
            let line = &lore_lines[(lore_offset + i) % n_lore];
            rows.push(pad_right(line, right_cw).truecolor(210, 220, 235).to_string());
        }
    }
    rows.truncate(total_rows);
    while rows.len() < total_rows {
        rows.push(" ".repeat(right_cw));
    }
    rows
}

fn bake_quadrant_frames(
    frames: &[(DynamicImage, u64)],
    height_m: f32,
    max_cols: usize,
    max_rows: usize,
) -> Vec<(usize, Vec<String>, u64)> {
    let mut out = Vec::new();
    if let Some((first, _)) = frames.first() {
        let (cw, ch) = first.dimensions();
        let (fw, fh) = fit_quadrant_box(cw, ch, max_cols.max(8), max_rows.max(4), height_m);
        for (im, d) in frames {
            let (sw, rows) = render_image_quadrant(&resize_pixel_crisp(im, fw, fh), false);
            out.push((sw, rows, *d));
        }
    }
    if out.is_empty() {
        out.push((8, vec!["[Sprite]".into()], 160));
    }
    out
}

fn show_loading_banner(out: &mut io::Stdout, label: &str) {
    let (tw, th) = term_dims();
    let msg = center_str(&format!("Loading {}...", label), tw)
        .truecolor(80, 240, 255)
        .bold()
        .to_string();
    let _ = write!(out, "\x1b[{};1H{}\x1b[K", th.saturating_sub(1).max(1), msg);
    let _ = out.flush();
}

enum ScAction {
    None,
    Quit,
    ToggleLore,
    Cry,
    Mute,
    NextTrack,
    PlayPause,
    ToggleHd,
    ToggleShiny,
    NextForm,
    PrevForm,
    RandomMon,
}

pub fn run_showcase_mode(
    query: Option<&str>,
    mut shiny: bool,
    mut hd_mode: bool,
    play_cry: bool,
    bgm_override: Option<BgmTrack>,
) {
    let mut cur_query = query
        .map(String::from)
        .unwrap_or_else(|| ((rand_seed() % 1025) + 1).to_string());
    let gfx_proto = detect_terminal_gfx();

    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.cyan} Loading Showcase for '{msg}'...")
            .unwrap(),
    );
    pb.set_message(cur_query.clone());
    pb.enable_steady_tick(Duration::from_millis(80));
    let Some(mut mon) = load_showcase_mon(&cur_query, None, shiny, hd_mode) else {
        pb.finish_and_clear();
        eprintln!(
            "  {}",
            format!("Could not load Pokemon '{}'.", cur_query).red().bold()
        );
        return;
    };
    pb.finish_and_clear();

    let mut base_data: Value = mon.data.clone();
    let mut forms: Vec<String> = mon.form_slugs.clone();
    let mut form_idx: usize = forms
        .iter()
        .position(|s| s.eq_ignore_ascii_case(&mon.raw_slug))
        .unwrap_or(0);

    let _guard = ShowcaseGuard::enter();
    let mut out = io::stdout();

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&mon.types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, bgm_override.is_none());
    if play_cry {
        let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone());
    }

    let start = Instant::now();
    let mut last_lore_step = Instant::now();
    let mut lore_offset: usize = 0;
    let mut lore_paused = false;
    let mut anim_paused = false;

    let mut cache_key = (0usize, 0usize, String::new(), false, false);
    let mut cached_lore: Vec<String> = Vec::new();
    let mut quad_frames: Vec<(usize, Vec<String>, u64)> = Vec::new();
    let mut gfx_frames: Vec<(String, u64)> = Vec::new();
    let mut gfx_uc: usize = 1;
    let mut gfx_ur: usize = 1;

    let mut frame_idx: usize = 0;
    let mut next_frame_at = Instant::now();
    let mut clear_needed = true;
    let mut force_ui = true;
    let mut force_art = true;
    let mut last_ui_draw = Instant::now() - Duration::from_secs(1);

    loop {
        if !lore_paused && last_lore_step.elapsed() >= Duration::from_millis(1850) {
            lore_offset = lore_offset.wrapping_add(1);
            last_lore_step = Instant::now();
            force_ui = true;
        }

        let mut act = ScAction::None;
        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        {
                            act = ScAction::Quit;
                        } else {
                            act = match k.code {
                                KeyCode::Char(' ') => ScAction::ToggleLore,
                                KeyCode::Char('c') | KeyCode::Char('C') => ScAction::Cry,
                                KeyCode::Char('m') | KeyCode::Char('M') => ScAction::Mute,
                                KeyCode::Char('b') | KeyCode::Char('B') => ScAction::NextTrack,
                                KeyCode::Char('p')
                                | KeyCode::Char('P')
                                | KeyCode::Char('a')
                                | KeyCode::Char('A') => ScAction::PlayPause,
                                KeyCode::Char('h') | KeyCode::Char('H') => ScAction::ToggleHd,
                                KeyCode::Char('s') | KeyCode::Char('S') => ScAction::ToggleShiny,
                                KeyCode::Char('f') | KeyCode::Char('F') | KeyCode::Right => {
                                    ScAction::NextForm
                                }
                                KeyCode::Left => ScAction::PrevForm,
                                KeyCode::Char('n')
                                | KeyCode::Char('N')
                                | KeyCode::Char('r')
                                | KeyCode::Char('R') => ScAction::RandomMon,
                                _ => ScAction::None,
                            };
                        }
                    }
                    Event::Resize(_, _) => {
                        cache_key = (0, 0, String::new(), false, false);
                        clear_needed = true;
                        force_ui = true;
                        force_art = true;
                    }
                    _ => {}
                }
            }
        }

        match act {
            ScAction::None => {}
            ScAction::Quit => break,
            ScAction::ToggleLore => {
                lore_paused = !lore_paused;
                play_sfx(SfxKind::Cursor, bgm.is_muted());
                force_ui = true;
            }
            ScAction::Cry => {
                let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone());
            }
            ScAction::Mute => {
                bgm.toggle_mute();
                play_sfx(SfxKind::Cursor, bgm.is_muted());
                force_ui = true;
            }
            ScAction::NextTrack => {
                let was_m = bgm.is_muted();
                bgm.stop();
                track = track.next();
                bgm = BgmPlayer::start(track, was_m);
                play_sfx(SfxKind::Cursor, was_m);
                force_ui = true;
            }
            ScAction::PlayPause => {
                play_sfx(SfxKind::Cursor, bgm.is_muted());
                if hd_mode {
                    hd_mode = false;
                    anim_paused = false;
                    show_loading_banner(&mut out, &format!("{} animation", mon.name));
                    mon.ensure_anim_frames(shiny);
                    cache_key = (0, 0, String::new(), false, false);
                    frame_idx = 0;
                    next_frame_at = Instant::now();
                    clear_needed = true;
                    force_ui = true;
                    force_art = true;
                } else {
                    anim_paused = !anim_paused;
                    next_frame_at = Instant::now();
                    force_ui = true;
                }
            }
            ScAction::ToggleHd => {
                play_sfx(SfxKind::Cursor, bgm.is_muted());
                hd_mode = !hd_mode;
                if hd_mode {
                    show_loading_banner(&mut out, &format!("{} HD artwork", mon.name));
                    mon.ensure_hd_img(shiny);
                } else {
                    anim_paused = false;
                    show_loading_banner(&mut out, &format!("{} animation", mon.name));
                    mon.ensure_anim_frames(shiny);
                }
                cache_key = (0, 0, String::new(), false, false);
                frame_idx = 0;
                next_frame_at = Instant::now();
                clear_needed = true;
                force_ui = true;
                force_art = true;
            }
            ScAction::ToggleShiny => {
                shiny = !shiny;
                play_sfx(
                    if shiny { SfxKind::Tera } else { SfxKind::Cursor },
                    bgm.is_muted(),
                );
                show_loading_banner(
                    &mut out,
                    &format!("{} {}", mon.name, if shiny { "Shiny" } else { "Normal" }),
                );
                if let Some(reloaded) = load_showcase_mon(&cur_query, Some(&base_data), shiny, hd_mode) {
                    mon = reloaded;
                    cache_key = (0, 0, String::new(), false, false);
                    frame_idx = 0;
                    next_frame_at = Instant::now();
                    clear_needed = true;
                    force_ui = true;
                    force_art = true;
                }
            }
            ScAction::NextForm => {
                if forms.len() > 1 {
                    form_idx = (form_idx + 1) % forms.len();
                    let target = forms[form_idx].clone();
                    play_sfx(SfxKind::Confirm, bgm.is_muted());
                    show_loading_banner(&mut out, &target);
                    if let Some(next_form) = load_showcase_mon(&target, Some(&base_data), shiny, hd_mode) {
                        cur_query = target;
                        mon = next_form;
                        cache_key = (0, 0, String::new(), false, false);
                        frame_idx = 0;
                        next_frame_at = Instant::now();
                        clear_needed = true;
                        force_ui = true;
                        force_art = true;
                        if play_cry {
                            let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone());
                        }
                    }
                }
            }
            ScAction::PrevForm => {
                if forms.len() > 1 {
                    form_idx = (form_idx + forms.len() - 1) % forms.len();
                    let target = forms[form_idx].clone();
                    play_sfx(SfxKind::Confirm, bgm.is_muted());
                    show_loading_banner(&mut out, &target);
                    if let Some(prev_form) = load_showcase_mon(&target, Some(&base_data), shiny, hd_mode) {
                        cur_query = target;
                        mon = prev_form;
                        cache_key = (0, 0, String::new(), false, false);
                        frame_idx = 0;
                        next_frame_at = Instant::now();
                        clear_needed = true;
                        force_ui = true;
                        force_art = true;
                        if play_cry {
                            let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone());
                        }
                    }
                }
            }
            ScAction::RandomMon => {
                let next_id = ((rand_seed() % 1025) + 1).to_string();
                play_sfx(SfxKind::Confirm, bgm.is_muted());
                show_loading_banner(&mut out, &format!("Pokemon #{}", next_id));
                if let Some(next_mon) = load_showcase_mon(&next_id, None, shiny, hd_mode) {
                    cur_query = next_id;
                    base_data = next_mon.data.clone();
                    forms = next_mon.form_slugs.clone();
                    form_idx = forms
                        .iter()
                        .position(|s| s.eq_ignore_ascii_case(&next_mon.raw_slug))
                        .unwrap_or(0);
                    mon = next_mon;
                    lore_offset = 0;
                    cache_key = (0, 0, String::new(), false, false);
                    frame_idx = 0;
                    next_frame_at = Instant::now();
                    clear_needed = true;
                    force_ui = true;
                    force_art = true;
                    if bgm_override.is_none() {
                        let auto_t = auto_select_track(&mon.types, 0, false, false);
                        if auto_t != track {
                            let was_m = bgm.is_muted();
                            bgm.stop();
                            track = auto_t;
                            bgm = BgmPlayer::start(track, was_m);
                        }
                    }
                    if play_cry {
                        let _ = spawn_play_cry(mon.id, mon.raw_slug.clone(), mon.cry_url.clone());
                    }
                }
            }
        }

        let now = Instant::now();
        let (tw, th) = term_dims();
        let is_split = tw >= 84 && th >= 20;
        let box_w = tw.saturating_sub(2).clamp(32, 196).min(tw);
        let box_h = th.clamp(14, 70).min(th);
        let col0 = tw.saturating_sub(box_w) / 2 + 1;
        let row0 = th.saturating_sub(box_h) / 2 + 1;

        let (art_col, art_row, art_cols, art_rows, lore_w) = if is_split {
            let inner_h = box_h.saturating_sub(4).max(8);
            let left_in = ((box_w.saturating_sub(3)) * 52 / 100)
                .clamp(24, (box_w.saturating_sub(3)).saturating_sub(26).max(24));
            let right_in = box_w.saturating_sub(left_in + 3).max(24);
            (col0 + 2, row0 + 1, left_in.saturating_sub(2), inner_h, right_in.saturating_sub(2))
        } else {
            let cw = box_w.saturating_sub(4).max(12);
            let lore_rows: usize = if box_h >= 22 { 3 } else { 2 };
            let art_h = box_h.saturating_sub(lore_rows + 7).max(4);
            (col0 + 2, row0 + 3, cw, art_h, cw)
        };

        let can_use_gfx = gfx_proto.is_some() && art_rows >= 6 && art_cols >= 16;
        let key = (tw, th, mon.raw_slug.clone(), shiny, hd_mode);
        if cache_key != key {
            cache_key = key;
            cached_lore = build_lore_feed(&mon.lore, lore_w);
            gfx_frames.clear();
            quad_frames.clear();
            let h_m = mon.height as f32;
            if hd_mode {
                mon.ensure_hd_img(shiny);
                if !can_use_gfx {
                    if let Some(img) = mon.hd_or_fallback() {
                        quad_frames = bake_quadrant_frames(
                            &[(img.clone(), 200)],
                            h_m,
                            art_cols.max(8),
                            art_rows.saturating_sub(1).max(4),
                        );
                    }
                }
            } else {
                mon.ensure_anim_frames(shiny);
                if can_use_gfx {
                    let (is_kitty, is_sixel) = gfx_proto.unwrap();
                    let (uc, ur, baked) = bake_gfx_anim_frames(
                        &mon.raw_frames,
                        art_cols,
                        art_rows,
                        is_kitty,
                        is_sixel,
                        true,
                    );
                    gfx_uc = uc;
                    gfx_ur = ur;
                    gfx_frames = baked;
                } else {
                    quad_frames = bake_quadrant_frames(
                        &mon.raw_frames,
                        h_m,
                        art_cols.max(8),
                        art_rows.saturating_sub(1).max(4),
                    );
                }
            }
            frame_idx = 0;
            next_frame_at = now;
            clear_needed = true;
            force_ui = true;
            force_art = true;
        }

        let anim_step_due = !hd_mode
            && !anim_paused
            && now >= next_frame_at
            && ((can_use_gfx && gfx_frames.len() > 1) || (!can_use_gfx && quad_frames.len() > 1));
        if anim_step_due {
            let len = if can_use_gfx { gfx_frames.len() } else { quad_frames.len() };
            frame_idx = (frame_idx + 1) % len.max(1);
            let delay = if can_use_gfx {
                gfx_frames[frame_idx].1
            } else {
                quad_frames[frame_idx].2
            };
            next_frame_at = now + Duration::from_millis(delay.clamp(40, 260));
            force_art = true;
            if !can_use_gfx {
                force_ui = true;
            }
        }

        let ui_due = force_ui || last_ui_draw.elapsed() >= Duration::from_millis(140);
        if !ui_due && !force_art && !clear_needed {
            continue;
        }

        if clear_needed {
            let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
            let _ = out.flush();
            clear_needed = false;
            force_ui = true;
            force_art = true;
        }

        let theme = if shiny {
            Theme { primary: (255, 215, 70), secondary: (255, 120, 220) }
        } else {
            theme_for_types(&mon.types)
        };
        let pulse = ((start.elapsed().as_secs_f32() * 1.4).sin() * 0.5) + 0.5;
        let bcol = lerp_rgb(theme.primary, theme.secondary, pulse);
        let bv = "│".truecolor(bcol.0, bcol.1, bcol.2).to_string();

        let mode_tag = if hd_mode {
            "HD"
        } else if anim_paused {
            "PAUSED"
        } else {
            "ANIM"
        };
        let bgm_tag = if bgm.is_muted() { "BGM:OFF" } else { track.name() };
        let form_hint = if forms.len() > 1 {
            format!("[F] Form({}/{})  ", form_idx + 1, forms.len())
        } else {
            String::new()
        };
        let play_hint = if hd_mode {
            "[P] Anim  "
        } else if anim_paused {
            "[P] Play  "
        } else {
            "[P] Pause  "
        };
        let footer_txt = if box_w >= 100 {
            format!(
                "{}[S] Shiny  {}[H] HD/Anim  [N] Random  [C] Cry  [SPC] Lore  [M] {}  [B] Track  [Q] Quit",
                form_hint, play_hint, bgm_tag
            )
        } else if box_w >= 62 {
            format!(
                "{}[S]Shiny [H]HD [N]Next [C]Cry [M]BGM [Q]Quit",
                if forms.len() > 1 { "[F]Form " } else { "" }
            )
        } else {
            "[F]Frm [S]Shn [H]HD [N]Nxt [M]BGM [Q]Quit".into()
        };

        if ui_due || force_ui {
            last_ui_draw = now;
            force_ui = false;

            if is_split {
                let inner_h = box_h.saturating_sub(4).max(8);
                let left_in = ((box_w.saturating_sub(3)) * 52 / 100)
                    .clamp(24, (box_w.saturating_sub(3)).saturating_sub(26).max(24));
                let right_in = box_w.saturating_sub(left_in + 3).max(24);
                let left_cw = left_in.saturating_sub(2);
                let right_cw = right_in.saturating_sub(2);
                let right_rows = build_info_rows(
                    &mon,
                    theme,
                    shiny,
                    mode_tag,
                    form_idx,
                    forms.len(),
                    right_cw,
                    inner_h,
                    &cached_lore,
                    lore_offset,
                    lore_paused,
                );
                let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(right_in))
                    .truecolor(bcol.0, bcol.1, bcol.2);
                let sep = format!("├{}┴{}┤", "─".repeat(left_in), "─".repeat(right_in))
                    .truecolor(bcol.0, bcol.1, bcol.2);
                let bot = format!("╰{}╯", "─".repeat(box_w.saturating_sub(2)))
                    .truecolor(bcol.0, bcol.1, bcol.2);
                let mid_col = col0 + 1 + left_in;
                let sep_row = row0 + 1 + inner_h;

                let mut buf = String::with_capacity(if can_use_gfx { 8192 } else { 24576 });
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[{};{}H{}", row0, col0, top));
                if can_use_gfx {
                    for (ri, rline) in right_rows.iter().enumerate() {
                        let r1 = row0 + 1 + ri;
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, mid_col, bv, rline, bv));
                    }
                } else {
                    let (sw, slines, _) = &quad_frames[frame_idx % quad_frames.len().max(1)];
                    let top_sp = inner_h.saturating_sub(slines.len()) / 2;
                    let lp = left_cw.saturating_sub(*sw) / 2;
                    let rp = left_cw.saturating_sub(*sw + lp);
                    for (ri, rline) in right_rows.iter().enumerate() {
                        let r1 = row0 + 1 + ri;
                        let l_cell = if ri >= top_sp && ri < top_sp + slines.len() {
                            format!(
                                "{}{}{}",
                                " ".repeat(lp),
                                slines[ri - top_sp],
                                " ".repeat(rp)
                            )
                        } else {
                            " ".repeat(left_cw)
                        };
                        buf.push_str(&format!(
                            "\x1b[{};{}H{} {} {} {} {}",
                            r1, col0, bv, l_cell, bv, rline, bv
                        ));
                    }
                    force_art = false;
                }
                buf.push_str(&format!("\x1b[{};{}H{}", sep_row, col0, sep));
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {}",
                    sep_row + 1,
                    col0,
                    bv,
                    center_str(&footer_txt, box_w.saturating_sub(4))
                        .truecolor(175, 205, 235),
                    bv
                ));
                buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", sep_row + 2, col0, bot));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
            } else {
                let inner = box_w.saturating_sub(2);
                let cw = box_w.saturating_sub(4).max(12);
                let lore_rows: usize = if box_h >= 22 { 3 } else { 2 };
                let art_h = box_h.saturating_sub(lore_rows + 7).max(4);
                let form_s = if forms.len() > 1 {
                    format!(" ({}/{})", form_idx + 1, forms.len())
                } else {
                    String::new()
                };
                let hdr = format!(
                    "#{:04} {}{} [{}]{} [{}]",
                    mon.id,
                    mon.name,
                    form_s,
                    mon.types.join("/"),
                    if shiny { " ★" } else { "" },
                    mode_tag
                );
                let top = format!("╭{}╮", "─".repeat(inner)).truecolor(bcol.0, bcol.1, bcol.2);
                let sep = format!("├{}┤", "─".repeat(inner)).truecolor(bcol.0, bcol.1, bcol.2);
                let bot = format!("╰{}╯", "─".repeat(inner)).truecolor(bcol.0, bcol.1, bcol.2);
                let n_l = cached_lore.len().max(1);
                let lore_start_r = row0 + 4 + art_h;
                let foot_sep_r = lore_start_r + lore_rows;

                let mut buf = String::with_capacity(18432);
                buf.push_str("\x1b[?2026h");
                buf.push_str(&format!("\x1b[{};{}H{}", row0, col0, top));
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {}",
                    row0 + 1,
                    col0,
                    bv,
                    center_str(&hdr, cw)
                        .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                        .bold(),
                    bv
                ));
                buf.push_str(&format!("\x1b[{};{}H{}", row0 + 2, col0, sep));
                if can_use_gfx {
                    for ri in 0..art_h {
                        let r1 = row0 + 3 + ri;
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, col0 + box_w - 1, bv));
                    }
                } else {
                    let (sw, slines, _) = &quad_frames[frame_idx % quad_frames.len().max(1)];
                    let top_sp = art_h.saturating_sub(slines.len()) / 2;
                    let lp = cw.saturating_sub(*sw) / 2;
                    let rp = cw.saturating_sub(*sw + lp);
                    for ri in 0..art_h {
                        let l_cell = if ri >= top_sp && ri < top_sp + slines.len() {
                            format!(
                                "{}{}{}",
                                " ".repeat(lp),
                                slines[ri - top_sp],
                                " ".repeat(rp)
                            )
                        } else {
                            " ".repeat(cw)
                        };
                        buf.push_str(&format!("\x1b[{};{}H{} {} {}", row0 + 3 + ri, col0, bv, l_cell, bv));
                    }
                    force_art = false;
                }
                buf.push_str(&format!("\x1b[{};{}H{}", row0 + 3 + art_h, col0, sep));
                for i in 0..lore_rows {
                    buf.push_str(&format!(
                        "\x1b[{};{}H{} {} {}",
                        lore_start_r + i,
                        col0,
                        bv,
                        pad_right(&cached_lore[(lore_offset + i) % n_l], cw)
                            .truecolor(210, 220, 235),
                        bv
                    ));
                }
                buf.push_str(&format!("\x1b[{};{}H{}", foot_sep_r, col0, sep));
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {}",
                    foot_sep_r + 1,
                    col0,
                    bv,
                    center_str(&footer_txt, cw).truecolor(175, 205, 235),
                    bv
                ));
                buf.push_str(&format!(
                    "\x1b[{};{}H{}\x1b[?2026l",
                    foot_sep_r + 2,
                    col0,
                    bot
                ));
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
            }
        }

        if force_art && can_use_gfx {
            force_art = false;
            let (is_kitty, is_sixel) = gfx_proto.unwrap();
            if hd_mode {
                if let Some(img) = mon.hd_or_fallback() {
                    emit_static_gfx_at(
                        &mut out,
                        img,
                        art_col,
                        art_row,
                        art_cols,
                        art_rows,
                        is_kitty,
                        is_sixel,
                        false,
                    );
                }
            } else if !gfx_frames.is_empty() {
                let (payload, _) = &gfx_frames[frame_idx % gfx_frames.len()];
                let cx = art_col + art_cols.saturating_sub(gfx_uc) / 2;
                let cy = art_row + art_rows.saturating_sub(gfx_ur) / 2;
                let _ = write!(out, "\x1b[?2026h\x1b[{};{}H{}\x1b[?2026l", cy, cx, payload);
                let _ = out.flush();
            }
        }
        let _ = display_width("");
    }
}
