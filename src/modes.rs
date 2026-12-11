use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Local;
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::{json, Value};
use sysinfo::System;

use crate::audio::{play_sfx, SfxKind};
use crate::battle::fetch_move_detail;
use crate::graphics::{
    fetch_cached_bytes, fetch_first_image, fit_quadrant_box, pixel_sprite_candidates,
    render_image_quadrant, render_sprite_lines, resize_pixel_crisp,
};
use crate::{
    center_str, defensive_multipliers, display_pokemon, fetch_pokemon, fuzzy_match, get_stat,
    normalize_form_query, pad_right, rand_seed, spawn_play_cry, term_dims, term_width,
    theme_for_types, type_matchups, type_rgb, wrap_text, Capitalize, Rgb,
};

const COMP_ITEMS: &[&str] = &[
    "Leftovers", "Life Orb", "Choice Band", "Choice Specs", "Choice Scarf",
    "Focus Sash", "Assault Vest", "Heavy-Duty Boots", "Rocky Helmet",
    "Air Balloon", "Sitrus Berry", "Expert Belt", "Weakness Policy",
];

const ALL_TYPES: &[&str] = &[
    "Normal", "Fire", "Water", "Electric", "Grass", "Ice", "Fighting", "Poison", "Ground",
    "Flying", "Psychic", "Bug", "Rock", "Ghost", "Dragon", "Dark", "Steel", "Fairy",
];

const NATURES: &[&str] = &[
    "Jolly (+Spe -SpA)", "Timid (+Spe -Atk)", "Adamant (+Atk -SpA)",
    "Modest (+SpA -Atk)", "Bold (+Def -Atk)", "Calm (+SpD -Atk)",
    "Impish (+Def -SpA)", "Careful (+SpD -SpA)", "Hasty (+Spe -Def)", "Naive (+Spe -SpD)",
];

const HYPHENATED_SPECIES: &[&str] = &[
    "ho-oh", "porygon-z", "mr-mime", "mr-rime", "mime-jr", "type-null",
    "nidoran-f", "nidoran-m", "jangmo-o", "hakamo-o", "kommo-o",
    "tapu-koko", "tapu-lele", "tapu-bulu", "tapu-fini",
    "great-tusk", "scream-tail", "brute-bonnet", "flutter-mane",
    "slither-wing", "sandy-shocks", "roaring-moon", "walking-wake",
    "gouging-fire", "raging-bolt", "iron-treads", "iron-bundle",
    "iron-hands", "iron-jugulis", "iron-moth", "iron-thorns",
    "iron-valiant", "iron-leaves", "iron-boulder", "iron-crown",
    "ting-lu", "chien-pao", "wo-chien", "chi-yu",
];

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct CustomMonSpec {
    pub slug: String,
    pub nickname: Option<String>,
    pub item: Option<String>,
    pub ability: Option<String>,
    pub nature: Option<String>,
    pub tera_type: Option<String>,
    pub shiny: bool,
    pub moves: Vec<String>,
}

/// Returns the canonical base species key for strict Species Clause enforcement
/// (e.g., `charizard-mega-x`, `charizard-gmax`, and `charizard` all map to `"charizard"`).
pub fn canonical_species_key(raw: &str) -> String {
    let norm = normalize_form_query(raw);
    if norm.is_empty() {
        return String::new();
    }
    for &sp in HYPHENATED_SPECIES {
        if norm == sp || norm.starts_with(&format!("{}-", sp)) {
            return sp.to_string();
        }
    }
    norm.split('-').next().unwrap_or(&norm).to_string()
}

fn box_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_box.json");
    d
}

fn teams_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_teams.json");
    d
}

fn streak_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_streak.json");
    d
}

fn read_box_entries() -> Vec<Value> {
    let Ok(raw) = fs::read_to_string(box_path()) else { return vec![]; };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else { return vec![]; };
    let Some(arr) = val.as_array() else { return vec![]; };
    arr.iter()
        .filter_map(|item| {
            if let Some(s) = item.as_str() {
                let slug = s.trim().to_lowercase().replace(' ', "-");
                Some(json!({
                    "id": 0, "name": s.to_uppercase(), "raw_slug": slug, "nickname": "",
                    "types": ["Normal"], "ball": "Poke Ball", "shiny": false,
                    "nature": "Jolly (+Spe -SpA)", "item": "Leftovers", "tera_type": "Normal",
                    "wins": 0, "losses": 0, "kos": 0, "caught_at": 0
                }))
            } else if item.is_object() {
                let mut obj = item.clone();
                if let Some(m) = obj.as_object_mut() {
                    let nm = m.get("name").and_then(|v| v.as_str()).unwrap_or("UNKNOWN").to_string();
                    let sl = m
                        .get("raw_slug")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| nm.to_lowercase().replace(' ', "-"));
                    let first_t = m
                        .get("types")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                        .unwrap_or("Normal")
                        .to_string();
                    m.entry("raw_slug").or_insert_with(|| Value::String(sl));
                    m.entry("nickname").or_insert_with(|| Value::String(String::new()));
                    m.entry("ball").or_insert_with(|| Value::String("Poke Ball".into()));
                    m.entry("shiny").or_insert_with(|| Value::Bool(false));
                    m.entry("nature").or_insert_with(|| Value::String("Jolly (+Spe -SpA)".into()));
                    m.entry("item").or_insert_with(|| Value::String("Leftovers".into()));
                    m.entry("tera_type").or_insert_with(|| Value::String(first_t));
                    m.entry("wins").or_insert_with(|| json!(0));
                    m.entry("losses").or_insert_with(|| json!(0));
                    m.entry("kos").or_insert_with(|| json!(0));
                    m.entry("caught_at").or_insert_with(|| json!(0));
                }
                Some(obj)
            } else {
                None
            }
        })
        .collect()
}

fn write_box_entries(list: &[Value]) {
    let _ = fs::write(box_path(), serde_json::to_string_pretty(list).unwrap_or_default());
}

pub fn load_box_names() -> Vec<String> {
    read_box_entries()
        .into_iter()
        .filter_map(|v| {
            v["raw_slug"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| v["name"].as_str().map(|s| s.to_lowercase().replace(' ', "-")))
        })
        .collect()
}

pub fn catch_pokemon_detailed(data: &Value, ball: &str, shiny: bool) {
    let mut list = read_box_entries();
    let slug = data["raw_slug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| data["name"].as_str())
        .unwrap_or("unknown")
        .to_lowercase();
    let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
    let id = data["id"].as_i64().unwrap_or(0);
    let types = data["types"].clone();
    let first_t = data["types"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .unwrap_or("Normal");
    let nat = NATURES[(rand_seed() as usize) % NATURES.len()];
    let item = COMP_ITEMS[(rand_seed().wrapping_add(3) as usize) % COMP_ITEMS.len()];
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    if let Some(existing) = list.iter_mut().find(|v| {
        v["raw_slug"]
            .as_str()
            .map(|s| s.eq_ignore_ascii_case(&slug))
            .unwrap_or(false)
    }) {
        if shiny {
            existing["shiny"] = Value::Bool(true);
        }
        existing["ball"] = Value::String(ball.to_string());
        write_box_entries(&list);
        return;
    }

    list.push(json!({
        "id": id,
        "name": name,
        "raw_slug": slug,
        "nickname": "",
        "types": types,
        "ball": ball,
        "shiny": shiny,
        "nature": nat,
        "item": item,
        "tera_type": first_t,
        "wins": 0,
        "losses": 0,
        "kos": 0,
        "caught_at": ts
    }));
    write_box_entries(&list);
}

pub fn catch_pokemon(data: &Value) {
    catch_pokemon_detailed(data, "Poke Ball", false);
    let name = data["name"].as_str().unwrap_or("POKEMON");
    println!(
        "  {}\n",
        format!("★ {} was registered in your PC Box! View anytime with `pokefact --box` ★", name)
            .bright_green()
            .bold()
    );
}

#[allow(dead_code)]
pub fn record_box_mon_battle(raw_slug: &str, won: bool, kos: u32) {
    let mut list = read_box_entries();
    let mut changed = false;
    for item in &mut list {
        if item["raw_slug"]
            .as_str()
            .map(|s| s.eq_ignore_ascii_case(raw_slug))
            .unwrap_or(false)
        {
            if won {
                item["wins"] = json!(item["wins"].as_u64().unwrap_or(0) + 1);
            } else {
                item["losses"] = json!(item["losses"].as_u64().unwrap_or(0) + 1);
            }
            item["kos"] = json!(item["kos"].as_u64().unwrap_or(0) + kos as u64);
            changed = true;
            break;
        }
    }
    if changed {
        write_box_entries(&list);
    }
}

#[allow(dead_code)]
pub fn record_champion_badge(champ_id: &str) {
    let mut st: Value = fs::read_to_string(streak_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({ "current": 0, "best": 0, "wins": 0, "losses": 0, "tower_best": 0, "elo": 1200 }));
    let mut badges: Vec<String> = st["badges"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let key = champ_id.trim().to_lowercase();
    if !key.is_empty() && !badges.iter().any(|b| b.eq_ignore_ascii_case(&key)) {
        badges.push(key);
        st["badges"] = Value::Array(badges.into_iter().map(Value::String).collect());
        let _ = fs::write(streak_path(), serde_json::to_string_pretty(&st).unwrap_or_default());
    }
}

struct ModesGuard {
    used_stty: bool,
}

impl ModesGuard {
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

    fn suspend_for_input(&self) {
        let mut out = io::stdout();
        let _ = write!(out, "\x1b[?25h");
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

    fn resume_after_input(&self) {
        if enable_raw_mode().is_err() {
            #[cfg(unix)]
            {
                use std::process::{Command, Stdio};
                let _ = Command::new("stty")
                    .args(["-icanon", "-echo", "min", "1", "time", "0"])
                    .stdin(Stdio::inherit())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let mut out = io::stdout();
        let _ = write!(out, "\x1b[?25l\x1b[2J");
        let _ = out.flush();
    }
}

impl Drop for ModesGuard {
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
        let _ = write!(out, "\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
    }
}

fn find_next_evolution(data: &Value) -> Option<String> {
    let species = data["species"]
        .as_str()
        .or_else(|| data["raw_slug"].as_str())?
        .to_lowercase();
    let chain = data["evolution"].as_str()?;
    let stages: Vec<String> = chain
        .split(" -> ")
        .map(|part| {
            let base = part.split('[').next().unwrap_or(part).trim();
            base.to_lowercase().replace(' ', "-")
        })
        .filter(|s| !s.is_empty())
        .collect();
    for i in 0..stages.len().saturating_sub(1) {
        if stages[i] == species {
            return Some(stages[i + 1].clone());
        }
    }
    None
}

fn render_box_sprite_preview(
    slug: &str,
    shiny: bool,
    max_cols: usize,
    max_rows: usize,
) -> (usize, Vec<String>) {
    let urls = pixel_sprite_candidates(slug, "", "", shiny);
    let Some(img) = fetch_first_image(&urls) else { return (0, vec![]); };
    let (fw, fh) = fit_quadrant_box(img.width(), img.height(), max_cols.max(8), max_rows.max(4), 1.6);
    render_image_quadrant(&resize_pixel_crisp(&img, fw, fh), false)
}

pub fn show_box() {
    let mut entries = read_box_entries();
    if entries.is_empty() {
        println!("\n  {}", "YOUR PC BOX IS EMPTY!".bright_yellow().bold());
        println!("  Catch wild Pokemon with `pokefact <name> --catch` or throw Pokeballs inside `pokefact --battle`!\n");
        return;
    }

    let guard = ModesGuard::enter();
    let mut out = io::stdout();
    let mut sel: usize = 0;
    let mut scroll: usize = 0;
    let mut notice = String::from("PC BOX ONLINE — Manage Nicknames, Held Items, Tera Types & Evolutions!");
    let mut preview_key = (String::new(), false, 0usize, 0usize);
    let mut preview_w: usize = 0;
    let mut preview_lines: Vec<String> = Vec::new();

    loop {
        if entries.is_empty() {
            break;
        }
        if sel >= entries.len() {
            sel = entries.len() - 1;
        }

        let (tw, th) = term_dims();
        let box_w = tw.saturating_sub(2).clamp(44, 140).min(tw);
        let inner_w = box_w.saturating_sub(2);
        let cw = inner_w.saturating_sub(2);
        let col0 = tw.saturating_sub(box_w) / 2 + 1;
        let is_split = cw >= 72 && th >= 20;
        let body_h = th.saturating_sub(8).clamp(8, 28);

        if sel < scroll {
            scroll = sel;
        }
        if sel >= scroll + body_h {
            scroll = sel + 1 - body_h;
        }

        let cur = &entries[sel];
        let slug = cur["raw_slug"].as_str().unwrap_or("pikachu").to_string();
        let shiny = cur["shiny"].as_bool().unwrap_or(false);
        let p_types: Vec<String> = cur["types"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let accent: Rgb = if shiny {
            (255, 215, 70)
        } else {
            type_rgb(p_types.first().map(|s| s.as_str()).unwrap_or("cyan"))
        };

        let right_w = if is_split { cw.saturating_sub(34).max(26) } else { 0 };
        let left_w = if is_split { cw.saturating_sub(right_w + 3) } else { cw };
        let spr_h = body_h.saturating_sub(9).clamp(4, 14);
        if is_split {
            let pkey = (slug.clone(), shiny, right_w.saturating_sub(2), spr_h);
            if preview_key != pkey {
                preview_key = pkey;
                let (pw, pl) = render_box_sprite_preview(&slug, shiny, right_w.saturating_sub(2), spr_h);
                preview_w = pw;
                preview_lines = pl;
            }
        }

        let bv = "│".truecolor(accent.0, accent.1, accent.2).to_string();
        let top = format!("╭{}╮", "─".repeat(inner_w)).truecolor(accent.0, accent.1, accent.2);
        let sep = format!("├{}┤", "─".repeat(inner_w)).truecolor(accent.0, accent.1, accent.2);
        let bot = format!("╰{}╯", "─".repeat(inner_w)).truecolor(accent.0, accent.1, accent.2);

        let shiny_cnt = entries.iter().filter(|e| e["shiny"].as_bool().unwrap_or(false)).count();
        let hdr = format!(
            "PC BOX MANAGER  |  CAUGHT: {}  |  SHINIES: {}  |  SLOT {}/{}",
            entries.len(),
            shiny_cnt,
            sel + 1,
            entries.len()
        );

        let mut right_rows: Vec<String> = Vec::new();
        if is_split {
            let nick = cur["nickname"].as_str().unwrap_or("");
            let nm = cur["name"].as_str().unwrap_or("POKEMON");
            let title_nm = if nick.is_empty() {
                format!("{}{}", nm, if shiny { " ★SHINY★" } else { "" })
            } else {
                format!("{} ({}){}", nick, nm, if shiny { " ★" } else { "" })
            };
            right_rows.push(
                center_str(&title_nm, right_w)
                    .truecolor(accent.0, accent.1, accent.2)
                    .bold()
                    .to_string(),
            );
            let vis = preview_w.min(right_w);
            let lp = right_w.saturating_sub(vis) / 2;
            let rp = right_w.saturating_sub(vis + lp);
            for sl in &preview_lines {
                right_rows.push(format!("{}{}{}", " ".repeat(lp), sl, " ".repeat(rp)));
            }
            right_rows.push("─".repeat(right_w).truecolor(70, 90, 115).to_string());
            right_rows.push(
                pad_right(
                    &format!("TYPE  : {}  |  BALL: {}", p_types.join("/"), cur["ball"].as_str().unwrap_or("Poke Ball")),
                    right_w,
                )
                .truecolor(220, 230, 245)
                .to_string(),
            );
            right_rows.push(
                pad_right(
                    &format!("ITEM  : {}  ([I] Cycle)", cur["item"].as_str().unwrap_or("Leftovers")),
                    right_w,
                )
                .truecolor(95, 240, 145)
                .bold()
                .to_string(),
            );
            right_rows.push(
                pad_right(
                    &format!("TERA  : {}  ([T] Cycle)", cur["tera_type"].as_str().unwrap_or("Normal")),
                    right_w,
                )
                .truecolor(255, 140, 235)
                .bold()
                .to_string(),
            );
            right_rows.push(
                pad_right(&format!("NATURE: {}", cur["nature"].as_str().unwrap_or("Jolly")), right_w)
                    .truecolor(175, 210, 240)
                    .to_string(),
            );
            right_rows.push(
                pad_right(
                    &format!(
                        "RECORD: {}W - {}L  |  Total KOs: {}",
                        cur["wins"].as_u64().unwrap_or(0),
                        cur["losses"].as_u64().unwrap_or(0),
                        cur["kos"].as_u64().unwrap_or(0)
                    ),
                    right_w,
                )
                .truecolor(255, 215, 105)
                .to_string(),
            );
            while right_rows.len() < body_h {
                right_rows.push(" ".repeat(right_w));
            }
            right_rows.truncate(body_h);
        }

        let mut buf = String::with_capacity(16384);
        buf.push_str("\x1b[?2026h\x1b[2J");
        let mut r = 1usize;
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, top));
        r += 1;
        buf.push_str(&format!(
            "\x1b[{};{}H{} {} {}",
            r,
            col0,
            bv,
            center_str(&hdr, cw).truecolor(255, 215, 70).bold(),
            bv
        ));
        r += 1;
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep));
        r += 1;

        for row_i in 0..body_h {
            let idx = scroll + row_i;
            let l_cell = if let Some(item) = entries.get(idx) {
                let is_sel = idx == sel;
                let nm = item["name"].as_str().unwrap_or("?");
                let nick = item["nickname"].as_str().unwrap_or("");
                let disp = if nick.is_empty() {
                    nm.to_string()
                } else {
                    format!("{} ({})", nick, nm)
                };
                let sh = if item["shiny"].as_bool().unwrap_or(false) { "★" } else { " " };
                let itm = item["item"].as_str().unwrap_or("");
                let s = if is_split {
                    format!(
                        "{}{} {:<18} {}",
                        if is_sel { "▸" } else { " " },
                        sh,
                        disp.chars().take(18).collect::<String>(),
                        itm.chars().take(10).collect::<String>()
                    )
                } else {
                    format!(
                        "{}{} {:<15} | {} | {}",
                        if is_sel { "▸" } else { " " },
                        sh,
                        disp.chars().take(15).collect::<String>(),
                        itm.chars().take(11).collect::<String>(),
                        item["ball"].as_str().unwrap_or("Ball")
                    )
                };
                if is_sel {
                    pad_right(&s, left_w).truecolor(255, 215, 70).bold().to_string()
                } else {
                    pad_right(&s, left_w).truecolor(205, 215, 230).to_string()
                }
            } else {
                " ".repeat(left_w)
            };

            if is_split {
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {} {} {}",
                    r, col0, bv, l_cell, bv, &right_rows[row_i], bv
                ));
            } else {
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, l_cell, bv));
            }
            r += 1;
        }

        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep));
        r += 1;
        buf.push_str(&format!(
            "\x1b[{};{}H{} {} {}",
            r,
            col0,
            bv,
            pad_right(&notice, cw).truecolor(120, 240, 255).bold(),
            bv
        ));
        r += 1;
        let ctrl = if cw >= 78 {
            "[↑/↓] Browse  [N] Nickname  [I] Item  [T] Tera  [E] Evolve  [C] Cry  [D] Release  [Q] Exit"
        } else {
            "[↑/↓] [N]Nick [I]Item [T]Tera [E]Evo [D]Del [Q]Exit"
        };
        buf.push_str(&format!(
            "\x1b[{};{}H{} {} {}",
            r,
            col0,
            bv,
            center_str(ctrl, cw).truecolor(175, 205, 235),
            bv
        ));
        r += 1;
        buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", r, col0, bot));
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();

        if event::poll(Duration::from_millis(40)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Resize(_, _) => {
                        preview_key = (String::new(), false, 0, 0);
                    }
                    Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        {
                            break;
                        }

                        match k.code {
                            KeyCode::Up | KeyCode::Char('w') | KeyCode::Char('W') => {
                                if sel > 0 {
                                    sel -= 1;
                                    play_sfx(SfxKind::Cursor, false);
                                }
                            }
                            KeyCode::Down | KeyCode::Char('s') | KeyCode::Char('S') => {
                                if sel + 1 < entries.len() {
                                    sel += 1;
                                    play_sfx(SfxKind::Cursor, false);
                                }
                            }
                            KeyCode::Char('i') | KeyCode::Char('I') => {
                                let cur_it = entries[sel]["item"].as_str().unwrap_or("");
                                let pos = COMP_ITEMS
                                    .iter()
                                    .position(|&x| x.eq_ignore_ascii_case(cur_it))
                                    .unwrap_or(0);
                                let next_it = COMP_ITEMS[(pos + 1) % COMP_ITEMS.len()];
                                entries[sel]["item"] = Value::String(next_it.to_string());
                                write_box_entries(&entries);
                                play_sfx(SfxKind::Confirm, false);
                                notice = format!(
                                    "Equipped {} onto {}!",
                                    next_it,
                                    entries[sel]["name"].as_str().unwrap_or("Pokemon")
                                );
                            }
                            KeyCode::Char('t') | KeyCode::Char('T') => {
                                let cur_t = entries[sel]["tera_type"].as_str().unwrap_or("Normal");
                                let pos = ALL_TYPES
                                    .iter()
                                    .position(|&x| x.eq_ignore_ascii_case(cur_t))
                                    .unwrap_or(0);
                                let next_t = ALL_TYPES[(pos + 1) % ALL_TYPES.len()];
                                entries[sel]["tera_type"] = Value::String(next_t.to_string());
                                write_box_entries(&entries);
                                play_sfx(SfxKind::Tera, false);
                                notice = format!(
                                    "Changed Tera Type of {} to {}!",
                                    entries[sel]["name"].as_str().unwrap_or("Pokemon"),
                                    next_t
                                );
                            }
                            KeyCode::Char('c') | KeyCode::Char('C') => {
                                let id = entries[sel]["id"].as_i64().unwrap_or(0);
                                let sl = entries[sel]["raw_slug"].as_str().unwrap_or("").to_string();
                                let _ = spawn_play_cry(id, sl, String::new());
                            }
                            KeyCode::Char('n') | KeyCode::Char('N') => {
                                guard.suspend_for_input();
                                let _ = write!(
                                    out,
                                    "\x1b[{};{}H\x1b[K  Enter nickname (blank to clear): ",
                                    r.saturating_sub(2),
                                    col0
                                );
                                let _ = out.flush();
                                let mut input = String::new();
                                let _ = io::stdin().read_line(&mut input);
                                let trimmed = input.trim().chars().take(16).collect::<String>();
                                entries[sel]["nickname"] = Value::String(trimmed.clone());
                                write_box_entries(&entries);
                                guard.resume_after_input();
                                play_sfx(SfxKind::Confirm, false);
                                notice = if trimmed.is_empty() {
                                    "Cleared nickname.".into()
                                } else {
                                    format!("Renamed to '{}'!", trimmed)
                                };
                            }
                            KeyCode::Char('e') | KeyCode::Char('E') => {
                                let sl = entries[sel]["raw_slug"].as_str().unwrap_or("").to_string();
                                if let Some(d) = fetch_pokemon(&sl, false) {
                                    if let Some(next_sl) = find_next_evolution(&d) {
                                        if let Some(evo_d) = fetch_pokemon(&next_sl, false) {
                                            let old_nm = entries[sel]["name"].as_str().unwrap_or("Pokemon").to_string();
                                            entries[sel]["id"] = evo_d["id"].clone();
                                            entries[sel]["name"] = evo_d["name"].clone();
                                            entries[sel]["raw_slug"] = evo_d["raw_slug"].clone();
                                            entries[sel]["types"] = evo_d["types"].clone();
                                            write_box_entries(&entries);
                                            preview_key = (String::new(), false, 0, 0);
                                            play_sfx(SfxKind::Tera, false);
                                            notice = format!(
                                                "★ EVOLVED! {} evolved into {}! ★",
                                                old_nm,
                                                evo_d["name"].as_str().unwrap_or("?")
                                            );
                                        } else {
                                            notice = format!("Could not load evolved form '{}'.", next_sl);
                                        }
                                    } else {
                                        play_sfx(SfxKind::Back, false);
                                        notice = format!(
                                            "{} is already at its final stage!",
                                            entries[sel]["name"].as_str().unwrap_or("Pokemon")
                                        );
                                    }
                                }
                            }
                            KeyCode::Char('d') | KeyCode::Char('D') => {
                                let removed = entries.remove(sel);
                                write_box_entries(&entries);
                                preview_key = (String::new(), false, 0, 0);
                                play_sfx(SfxKind::Back, false);
                                notice = format!(
                                    "Released {} back into the wild.",
                                    removed["name"].as_str().unwrap_or("Pokemon")
                                );
                                if entries.is_empty() {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    drop(guard);
}

#[allow(dead_code)]
pub fn run_trainer_card() {
    let st: Value = fs::read_to_string(streak_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({ "current": 0, "best": 0, "wins": 0, "losses": 0, "tower_best": 0, "elo": 1200, "badges": [] }));
    let box_list = read_box_entries();
    let teams = read_saved_teams_raw();

    let elo = st["elo"].as_i64().unwrap_or(1200);
    let (tier, tc): (&str, Rgb) = if elo >= 1800 {
        ("GRANDMASTER", (255, 110, 235))
    } else if elo >= 1550 {
        ("MASTER BALL", (185, 115, 255))
    } else if elo >= 1350 {
        ("ULTRA BALL", (255, 215, 70))
    } else if elo >= 1200 {
        ("GREAT BALL", (80, 225, 255))
    } else {
        ("POKE BALL", (240, 120, 120))
    };

    let cur = st["current"].as_i64().unwrap_or(0);
    let best = st["best"].as_i64().unwrap_or(0);
    let wins = st["wins"].as_i64().unwrap_or(0);
    let losses = st["losses"].as_i64().unwrap_or(0);
    let tower = st["tower_best"].as_i64().unwrap_or(0);
    let wr = if wins + losses > 0 {
        (wins as f64 / (wins + losses) as f64) * 100.0
    } else {
        0.0
    };
    let shiny_cnt = box_list.iter().filter(|v| v["shiny"].as_bool().unwrap_or(false)).count();
    let badges: Vec<String> = st["badges"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_lowercase())).collect())
        .unwrap_or_default();

    let ace = box_list
        .iter()
        .max_by_key(|v| v["kos"].as_u64().unwrap_or(0) * 10 + v["wins"].as_u64().unwrap_or(0));
    let ace_str = ace
        .map(|a| {
            let nm = a["nickname"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| a["name"].as_str())
                .unwrap_or("None");
            format!(
                "{} ({}W / {} KOs)",
                nm,
                a["wins"].as_u64().unwrap_or(0),
                a["kos"].as_u64().unwrap_or(0)
            )
        })
        .unwrap_or_else(|| "None yet (catch & battle!)".into());

    let tw = term_width();
    let w = tw.saturating_sub(4).clamp(46, 78);
    let cw = w - 4;
    let mg = " ".repeat(tw.saturating_sub(w) / 2);
    let bv = "│".truecolor(tc.0, tc.1, tc.2);

    println!();
    println!("{}{}", mg, format!("╭{}╮", "─".repeat(w - 2)).truecolor(tc.0, tc.1, tc.2));
    println!(
        "{}{} {} {}",
        mg,
        bv,
        center_str("★  POKEFACT PRO TRAINER LICENSE  ★", cw)
            .truecolor(255, 215, 70)
            .bold(),
        bv
    );
    println!(
        "{}{} {} {}",
        mg,
        bv,
        center_str(&format!("TIER: {}  |  ELO RATING: {}", tier, elo), cw)
            .truecolor(tc.0, tc.1, tc.2)
            .bold(),
        bv
    );
    println!("{}{}", mg, format!("├{}┤", "─".repeat(w - 2)).truecolor(tc.0, tc.1, tc.2));
    println!(
        "{}{} {} {}",
        mg,
        bv,
        pad_right(&format!("RANKED RECORD : {}W - {}L ({:.1}% Win Rate)", wins, losses, wr), cw).bright_white(),
        bv
    );
    println!(
        "{}{} {} {}",
        mg,
        bv,
        pad_right(&format!("WIN STREAK    : {} Current  |  {} All-Time Best", cur, best), cw)
            .truecolor(95, 240, 145),
        bv
    );
    println!(
        "{}{} {} {}",
        mg,
        bv,
        pad_right(&format!("BATTLE TOWER  : Highest Cleared Floor {}", tower), cw)
            .truecolor(210, 130, 255)
            .bold(),
        bv
    );
    println!(
        "{}{} {} {}",
        mg,
        bv,
        pad_right(
            &format!("PC BOX & DEX  : {} Caught  |  {} Shinies  |  {} Saved Teams", box_list.len(), shiny_cnt, teams.len()),
            cw
        )
        .truecolor(120, 235, 255),
        bv
    );
    println!(
        "{}{} {} {}",
        mg,
        bv,
        pad_right(&format!("ACE PARTNER   : {}", ace_str), cw).truecolor(255, 215, 110),
        bv
    );
    println!("{}{}", mg, format!("├{}┤", "─".repeat(w - 2)).truecolor(tc.0, tc.1, tc.2));

    let champs = [("red", "RED"), ("cynthia", "CYNTHIA"), ("steven", "STEVEN"), ("leon", "LEON")];
    let mut badge_parts = Vec::new();
    for (id, lbl) in champs {
        if badges.iter().any(|b| b == id) {
            badge_parts.push(format!("★{}", lbl));
        } else {
            badge_parts.push(format!("○{}", lbl));
        }
    }
    println!(
        "{}{} {} {}",
        mg,
        bv,
        pad_right(&format!("CHAMPION BADGES: {}", badge_parts.join("   ")), cw)
            .truecolor(255, 215, 70)
            .bold(),
        bv
    );
    println!(
        "{}{} {} {}",
        mg,
        bv,
        center_str("Challenge Champions: pokefact --champion red|cynthia|steven|leon", cw).dimmed(),
        bv
    );
    println!("{}{}\n", mg, format!("╰{}╯", "─".repeat(w - 2)).truecolor(tc.0, tc.1, tc.2));
}

fn read_saved_teams_raw() -> Vec<Value> {
    fs::read_to_string(teams_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn write_saved_teams_raw(teams: &[Value]) {
    let _ = fs::write(teams_path(), serde_json::to_string_pretty(teams).unwrap_or_default());
}

fn mon_spec_from_json(v: &Value) -> Option<CustomMonSpec> {
    let slug = normalize_form_query(v["slug"].as_str()?);
    if slug.is_empty() {
        return None;
    }
    Some(CustomMonSpec {
        slug,
        nickname: v["nickname"].as_str().filter(|s| !s.is_empty()).map(String::from),
        item: v["item"].as_str().filter(|s| !s.is_empty()).map(String::from),
        ability: v["ability"].as_str().filter(|s| !s.is_empty()).map(String::from),
        nature: v["nature"].as_str().filter(|s| !s.is_empty()).map(String::from),
        tera_type: v["tera_type"].as_str().filter(|s| !s.is_empty()).map(String::from),
        shiny: v["shiny"].as_bool().unwrap_or(false),
        moves: v["moves"]
            .as_array()
            .map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect())
            .unwrap_or_default(),
    })
}

fn mon_spec_to_json(m: &CustomMonSpec) -> Value {
    json!({
        "slug": m.slug,
        "nickname": m.nickname.as_deref().unwrap_or(""),
        "item": m.item.as_deref().unwrap_or(""),
        "ability": m.ability.as_deref().unwrap_or(""),
        "nature": m.nature.as_deref().unwrap_or(""),
        "tera_type": m.tera_type.as_deref().unwrap_or(""),
        "shiny": m.shiny,
        "moves": m.moves
    })
}

#[allow(dead_code)]
pub fn load_saved_team(name_or_idx: Option<&str>) -> Option<Vec<CustomMonSpec>> {
    let teams = read_saved_teams_raw();
    if teams.is_empty() {
        return None;
    }
    let target = match name_or_idx {
        Some(q) if !q.trim().is_empty() => {
            if let Ok(idx) = q.trim().parse::<usize>() {
                teams.get(idx.saturating_sub(1)).or_else(|| teams.first())
            } else {
                teams
                    .iter()
                    .find(|t| t["name"].as_str().map(|n| n.eq_ignore_ascii_case(q.trim())).unwrap_or(false))
                    .or_else(|| teams.first())
            }
        }
        _ => teams.first(),
    }?;

    let mut seen: HashSet<String> = HashSet::new();
    let mut members: Vec<CustomMonSpec> = Vec::new();
    for v in target["members"].as_array()? {
        if let Some(m) = mon_spec_from_json(v) {
            let sp = canonical_species_key(&m.slug);
            if !sp.is_empty() && seen.insert(sp) {
                members.push(m);
            }
        }
    }
    if members.is_empty() { None } else { Some(members) }
}

pub fn parse_showdown_paste(raw: &str) -> (Vec<CustomMonSpec>, Vec<String>) {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut skipped: Vec<String> = Vec::new();

    for block in raw.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            continue;
        }
        let header = lines[0];
        let (left, item_opt) = match header.split_once('@') {
            Some((l, r)) => (l.trim(), Some(r.trim().to_string()).filter(|s| !s.is_empty())),
            None => (header.trim(), None),
        };
        let cleaned = left.replace("(M)", "").replace("(F)", "").trim().to_string();
        let (nick, species_raw) = if let (Some(o), Some(c)) = (cleaned.rfind('('), cleaned.rfind(')')) {
            if c > o {
                let n = cleaned[..o].trim();
                let sp = cleaned[o + 1..c].trim();
                (if n.is_empty() { None } else { Some(n.to_string()) }, sp.to_string())
            } else {
                (None, cleaned)
            }
        } else {
            (None, cleaned)
        };

        let slug = normalize_form_query(&species_raw);
        if slug.is_empty() {
            continue;
        }
        let sp_key = canonical_species_key(&slug);
        if !seen.insert(sp_key) {
            skipped.push(slug);
            continue;
        }

        let mut ability = None;
        let mut nature = None;
        let mut tera_type = None;
        let mut shiny = false;
        let mut moves = Vec::new();

        for &line in &lines[1..] {
            if let Some(rest) = line.strip_prefix("Ability:") {
                ability = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("Tera Type:") {
                tera_type = Some(rest.trim().capitalize());
            } else if let Some(rest) = line.strip_prefix("Shiny:") {
                shiny = rest.trim().eq_ignore_ascii_case("yes");
            } else if line.ends_with("Nature") {
                nature = Some(line.trim().to_string());
            } else if let Some(rest) = line.strip_prefix('-') {
                let mv = rest.trim().to_string();
                if !mv.is_empty() && moves.len() < 4 {
                    moves.push(mv);
                }
            }
        }

        out.push(CustomMonSpec {
            slug,
            nickname: nick,
            item: item_opt,
            ability,
            nature,
            tera_type,
            shiny,
            moves,
        });
        if out.len() >= 6 {
            break;
        }
    }
    (out, skipped)
}

#[allow(dead_code)]
pub fn run_team_mode(sub: Option<&str>) {
    let mode = sub.unwrap_or("").trim().to_lowercase();
    if mode == "list" {
        let teams = read_saved_teams_raw();
        println!("\n  {}", "SAVED PRO TEAMS (SPECIES CLAUSE ENFORCED)".bright_cyan().bold());
        if teams.is_empty() {
            println!("  No saved teams yet. Run `pokefact --team` or `pokefact --team import`!\n");
            return;
        }
        for (i, t) in teams.iter().enumerate() {
            let nm = t["name"].as_str().unwrap_or("Squad");
            let members: Vec<String> = t["members"]
                .as_array()
                .unwrap_or(&vec![])
                .iter()
                .filter_map(|m| {
                    let sl = m["slug"].as_str()?;
                    let it = m["item"].as_str().unwrap_or("");
                    Some(if it.is_empty() { sl.to_string() } else { format!("{}@{}", sl, it) })
                })
                .collect();
            println!("  [{}] {} — {}", i + 1, nm.bright_yellow().bold(), members.join(", "));
        }
        println!();
        return;
    }

    if mode == "import" {
        import_showdown_flow();
        return;
    }

    loop {
        let teams = read_saved_teams_raw();
        println!("\n  {}", "POKEFACT PRO TEAMBUILDER & SHOWDOWN IMPORTER".bright_cyan().bold());
        println!("  {}", "──────────────────────────────────────────────────────".dimmed());
        if teams.is_empty() {
            println!("  No saved teams yet. (Species Clause: 1 per species per squad)");
        } else {
            for (i, t) in teams.iter().enumerate() {
                let nm = t["name"].as_str().unwrap_or("Squad");
                let members: Vec<String> = t["members"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .filter_map(|m| {
                        let sl = m["slug"].as_str()?;
                        let it = m["item"].as_str().unwrap_or("");
                        Some(if it.is_empty() { sl.to_string() } else { format!("{} ({})", sl, it) })
                    })
                    .collect();
                println!("  [{}] {} — {}", i + 1, nm.bright_yellow().bold(), members.join(" | "));
            }
        }
        println!(
            "\n  {}  {}  {}  {}",
            "[1] Quick Build Squad".bright_green().bold(),
            "[2] Paste Showdown Export".bright_magenta().bold(),
            "[3] Delete Team".red(),
            "[Q] Exit".dimmed()
        );
        print!("  Select > ");
        let _ = io::stdout().flush();
        let mut choice = String::new();
        if io::stdin().read_line(&mut choice).is_err() {
            break;
        }
        match choice.trim().to_lowercase().as_str() {
            "1" => quick_build_team_flow(),
            "2" => import_showdown_flow(),
            "3" => {
                if teams.is_empty() {
                    continue;
                }
                print!("  Enter team # to delete: ");
                let _ = io::stdout().flush();
                let mut idx_s = String::new();
                let _ = io::stdin().read_line(&mut idx_s);
                if let Ok(n) = idx_s.trim().parse::<usize>() {
                    if n >= 1 && n <= teams.len() {
                        let mut next = teams;
                        next.remove(n - 1);
                        write_saved_teams_raw(&next);
                        println!("  {}", "Team deleted.".yellow());
                    }
                }
            }
            "q" | "exit" | "" => break,
            _ => {}
        }
    }
}

fn quick_build_team_flow() {
    print!("\n  Team Name (e.g. OU Hyper Offense): ");
    let _ = io::stdout().flush();
    let mut name = String::new();
    let _ = io::stdin().read_line(&mut name);
    let team_name = if name.trim().is_empty() {
        "Custom Squad".to_string()
    } else {
        name.trim().to_string()
    };

    print!("  Enter 1-6 unique Pokemon (comma-separated, e.g. gengar, mega mewtwo x, garchomp): ");
    let _ = io::stdout().flush();
    let mut raw = String::new();
    let _ = io::stdin().read_line(&mut raw);

    let mut members = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for part in raw.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if members.len() >= 6 {
            break;
        }
        let slug = normalize_form_query(part);
        let sp_key = canonical_species_key(&slug);
        if slug.is_empty() {
            continue;
        }
        if !seen.insert(sp_key) {
            println!(
                "  {}",
                format!("⚠ Species Clause: skipped duplicate '{}' (only 1 per species allowed).", slug)
                    .yellow()
                    .bold()
            );
            continue;
        }
        print!(
            "    {} — Held Item (Enter for auto, e.g. Choice Scarf / Life Orb): ",
            slug.bright_yellow()
        );
        let _ = io::stdout().flush();
        let mut it = String::new();
        let _ = io::stdin().read_line(&mut it);
        print!("    {} — Tera Type (Enter for auto, e.g. Fairy / Steel): ", slug.bright_yellow());
        let _ = io::stdout().flush();
        let mut tt = String::new();
        let _ = io::stdin().read_line(&mut tt);
        members.push(CustomMonSpec {
            slug,
            nickname: None,
            item: Some(it.trim().to_string()).filter(|s| !s.is_empty()),
            ability: None,
            nature: None,
            tera_type: Some(tt.trim().capitalize()).filter(|s| !s.is_empty()),
            shiny: false,
            moves: vec![],
        });
    }
    if members.is_empty() {
        println!("  {}", "No valid Pokemon entered.".red());
        return;
    }
    let mut teams = read_saved_teams_raw();
    teams.insert(
        0,
        json!({
            "name": team_name,
            "members": members.iter().map(mon_spec_to_json).collect::<Vec<_>>()
        }),
    );
    write_saved_teams_raw(&teams);
    println!(
        "  {}\n",
        format!(
            "★ Saved team '{}' ({} unique Pokemon)! Use with `--3v3 --team`, `--champion cynthia --team`, or `--host --team` ★",
            team_name,
            members.len()
        )
        .bright_green()
        .bold()
    );
}

fn import_showdown_flow() {
    println!("\n  {}", "SHOWDOWN PASTE IMPORTER (SPECIES CLAUSE ACTIVE)".bright_magenta().bold());
    println!(
        "  Paste your Pokemon Showdown team below, then type {} on a new line and press Enter:\n",
        "END".bright_yellow().bold()
    );
    let mut buf = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if line.trim().eq_ignore_ascii_case("END") {
            break;
        }
        buf.push_str(&line);
    }
    let (parsed, skipped) = parse_showdown_paste(&buf);
    if !skipped.is_empty() {
        println!(
            "  {}",
            format!("⚠ Species Clause removed duplicate(s): {}", skipped.join(", "))
                .yellow()
                .bold()
        );
    }
    if parsed.is_empty() {
        println!("  {}\n", "Could not parse any Pokemon from that paste.".red());
        return;
    }
    print!("  Save imported team as (default: Showdown Squad): ");
    let _ = io::stdout().flush();
    let mut nm = String::new();
    let _ = io::stdin().read_line(&mut nm);
    let team_name = if nm.trim().is_empty() {
        "Showdown Squad".to_string()
    } else {
        nm.trim().to_string()
    };
    let mut teams = read_saved_teams_raw();
    teams.insert(
        0,
        json!({
            "name": team_name,
            "members": parsed.iter().map(mon_spec_to_json).collect::<Vec<_>>()
        }),
    );
    write_saved_teams_raw(&teams);
    println!(
        "  {}\n",
        format!(
            "★ Imported {} unique Pokemon into '{}' — ready for --3v3, --battle, --tower, --champion & --host! ★",
            parsed.len(),
            team_name
        )
        .bright_green()
        .bold()
    );
}

pub fn run_quiz_mode(play_audio: bool) {
    let mut streak = 0u32;
    loop {
        let id = ((rand_seed() % 1025) + 1).to_string();
        let pb = ProgressBar::new_spinner();
        pb.set_style(
            ProgressStyle::default_spinner()
                .template("{spinner:.yellow} Summoning mystery Pokemon...")
                .unwrap(),
        );
        pb.enable_steady_tick(Duration::from_millis(80));
        let Some(data) = fetch_pokemon(&id, false) else {
            pb.finish_and_clear();
            break;
        };
        let sprite_url = data["normal_sprite"].as_str().unwrap_or("");
        let img_bytes = fetch_cached_bytes(sprite_url).unwrap_or_default();
        pb.finish_and_clear();

        let name = data["name"].as_str().unwrap_or("UNKNOWN");
        let types: Vec<String> = data["types"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        let theme = theme_for_types(&types);
        let tw = term_width();

        println!(
            "\n{}",
            center_str(&format!("★ WHO'S THAT POKEMON? (Streak: {}) ★", streak), tw)
                .truecolor(255, 215, 70)
                .bold()
        );
        let max_cols = tw.saturating_sub(6).clamp(24, 48) as u32;
        if !img_bytes.is_empty() {
            let (sw, sil_lines) = render_sprite_lines(&img_bytes, max_cols, true);
            let lp = " ".repeat(tw.saturating_sub(sw) / 2);
            println!();
            for l in sil_lines {
                println!("{}{}", lp, l);
            }
            println!();
        }

        let clue = data["quiz_clues"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .unwrap_or("");
        println!(
            "  {} {}",
            "HINT 1:".bright_cyan().bold(),
            format!(
                "{} | {} | {}m",
                types.join("/"),
                data["generation"].as_str().unwrap_or(""),
                data["height"].as_f64().unwrap_or(0.0)
            )
        );
        if !clue.is_empty() {
            let redacted = clue.replace(name, "????").replace(&name.capitalize(), "????");
            for l in wrap_text(&redacted, tw.saturating_sub(6)) {
                println!("  {}", l.dimmed());
            }
        }
        if play_audio {
            let _ = spawn_play_cry(
                data["id"].as_i64().unwrap_or(0),
                data["raw_slug"].as_str().unwrap_or(name).to_string(),
                data["cry_url"].as_str().unwrap_or("").to_string(),
            );
        }

        print!("\n  Your guess (or 'q' to quit): ");
        let _ = io::stdout().flush();
        let mut guess = String::new();
        if io::stdin().read_line(&mut guess).is_err() {
            break;
        }
        let g = guess.trim();
        if g.eq_ignore_ascii_case("q") || g.eq_ignore_ascii_case("quit") {
            break;
        }

        let (dist, sim) = fuzzy_match(g, name);
        if dist <= 1 || sim >= 0.84 {
            streak += 1;
            play_sfx(SfxKind::BallCatch, false);
            println!(
                "\n  {}\n",
                format!("★ CORRECT! It's {}! (Streak: {}) ★", name, streak)
                    .bright_green()
                    .bold()
            );
        } else {
            play_sfx(SfxKind::Faint, false);
            println!(
                "\n  {}\n",
                format!("✖ Nope! It was {}! Final Streak: {}", name, streak)
                    .red()
                    .bold()
            );
            streak = 0;
        }

        if !img_bytes.is_empty() {
            let (sw, rev_lines) = render_sprite_lines(&img_bytes, max_cols, false);
            let lp = " ".repeat(tw.saturating_sub(sw) / 2);
            for l in rev_lines {
                println!("{}{}", lp, l);
            }
            println!(
                "{}",
                center_str(&format!("#{:04} {}", data["id"].as_i64().unwrap_or(0), name), tw)
                    .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                    .bold()
            );
        }

        print!("\n  Play another round? [Y/n]: ");
        let _ = io::stdout().flush();
        let mut again = String::new();
        let _ = io::stdin().read_line(&mut again);
        if again.trim().eq_ignore_ascii_case("n") {
            break;
        }
    }
}

pub fn run_daily_mode(play_audio: bool, hd_mode: bool) {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let mut hash: u64 = 1469598103934665603;
    for b in today.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    let daily_id = ((hash % 1025) + 1).to_string();
    let is_shiny = (hash >> 16) % 20 == 0;
    println!("\n  {}", format!("★ POKEMON OF THE DAY — {} ★", today).bright_yellow().bold());
    if let Some(data) = fetch_pokemon(&daily_id, false) {
        display_pokemon(&data, is_shiny, 12, play_audio, hd_mode);
    }
}

pub fn run_calc_mode(p1_q: &str, move_q: &str, p2_q: &str) {
    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.cyan} Calculating Lv.50 & Lv.100 Smogon damage rolls...")
            .unwrap(),
    );
    pb.enable_steady_tick(Duration::from_millis(80));
    let (d1, mv, d2) = (
        fetch_pokemon(p1_q, false),
        fetch_move_detail(move_q),
        fetch_pokemon(p2_q, false),
    );
    pb.finish_and_clear();

    let (Some(d1), Some(mv), Some(d2)) = (d1, mv, d2) else {
        eprintln!(
            "  {}",
            "Could not load attacker, move, or defender. Ex: pokefact --calc gengar \"shadow ball\" mewtwo"
                .red()
        );
        return;
    };

    let n1 = d1["name"].as_str().unwrap_or("ATK");
    let n2 = d2["name"].as_str().unwrap_or("DEF");
    let t1: Vec<String> = d1["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let t2: Vec<String> = d2["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let s1: Vec<(String, i32)> = d1["stats"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|s| Some((s[0].as_str()?.into(), s[1].as_i64()? as i32)))
        .collect();
    let s2: Vec<(String, i32)> = d2["stats"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|s| Some((s[0].as_str()?.into(), s[1].as_i64()? as i32)))
        .collect();

    let mults = defensive_multipliers(&t2);
    let eff = mults
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype))
        .map(|(_, &m)| m)
        .unwrap_or(1.0);
    let stab = if t1.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) { 1.5 } else { 1.0 };
    let off_base = if mv.is_physical { get_stat(&s1, "Attack") } else { get_stat(&s1, "Sp. Atk") };
    let def_base = if mv.is_physical { get_stat(&s2, "Defense") } else { get_stat(&s2, "Sp. Def") };
    let hp_base = get_stat(&s2, "HP");
    let mc = type_rgb(&mv.mtype);

    println!(
        "\n  {}",
        format!("SMOGON DAMAGE CALCULATOR: {} -> {} -> {}", n1, mv.name, n2)
            .truecolor(255, 215, 70)
            .bold()
    );
    println!(
        "  Move: {} ({} / {} / {} BP / {}% Acc) | STAB: {:.1}x | Eff: {:.2}x",
        mv.name.truecolor(mc.0, mc.1, mc.2).bold(),
        mv.mtype,
        if mv.is_status { "Status" } else if mv.is_physical { "Physical" } else { "Special" },
        mv.power,
        mv.accuracy,
        stab,
        eff
    );
    println!("  {}", "────────────────────────────────────────────────────────────────".dimmed());

    if mv.is_status || mv.power <= 0 || eff == 0.0 {
        println!(
            "  Result: 0 HP (0.0%) — {}\n",
            if eff == 0.0 { "IMMUNE (0x)" } else { "Non-damaging Status Move" }
        );
        return;
    }

    for &(lvl, label) in &[
        (50, "Lv.50 VGC  (252+ Off vs 252 HP)"),
        (100, "Lv.100 OU  (252+ Off vs 252 HP)"),
    ] {
        let hp = ((2 * hp_base + 31 + 63) * lvl / 100) + lvl + 10;
        let off = (((2 * off_base + 31 + 63) * lvl / 100) + 5) as f32 * 1.1;
        let def = (((2 * def_base + 31) * lvl / 100) + 5).max(1) as f32;
        let base_d = (((((2.0 * lvl as f32 / 5.0) + 2.0) * mv.power as f32 * (off / def)) / 50.0) + 2.0) * stab * eff;
        let d_min = (base_d * 0.85).floor() as i32;
        let d_max = base_d.floor() as i32;
        let p_min = (d_min as f32 / hp as f32) * 100.0;
        let p_max = (d_max as f32 / hp as f32) * 100.0;
        let verdict = if d_min >= hp {
            "Guaranteed OHKO!".bright_green().bold()
        } else if d_max >= hp {
            "Possible OHKO (roll dependent)".bright_yellow().bold()
        } else if d_min * 2 >= hp {
            "Guaranteed 2HKO".bright_cyan().bold()
        } else if d_max * 2 >= hp {
            "Possible 2HKO".cyan()
        } else if d_min * 3 >= hp {
            "Guaranteed 3HKO".white()
        } else {
            "4HKO or more".dimmed()
        };
        println!(
            "  {} : {}-{} / {} HP ({:.1}% - {:.1}%) -> {}",
            label.bold(),
            d_min,
            d_max,
            hp,
            p_min,
            p_max,
            verdict
        );
    }
    println!();
}

pub fn run_type_sandbox(type_args: &[String]) {
    if type_args.is_empty() {
        println!("\n  Usage: pokefact --type <type1> [type2]   (Ex: pokefact --type ghost poison)\n");
        return;
    }
    let clean: Vec<String> = type_args.iter().take(2).map(|t| t.capitalize()).collect();
    let (x4, x2, h, q, imm) = type_matchups(&clean);
    let col = type_rgb(&clean[0]);
    println!(
        "\n  {}",
        format!("TYPE MATCHUP SANDBOX: {}", clean.join(" / "))
            .truecolor(col.0, col.1, col.2)
            .bold()
    );
    println!("  {}", "──────────────────────────────────────────────".dimmed());
    if !x4.is_empty() { println!("  {} {}", "4x WEAK  :".bright_red().bold(), x4.join(", ")); }
    if !x2.is_empty() { println!("  {} {}", "2x WEAK  :".red(), x2.join(", ")); }
    if x4.is_empty() && x2.is_empty() { println!("  {} None!", "WEAKNESS :".bright_green().bold()); }
    if !imm.is_empty() { println!("  {} {}", "0x IMMUNE:".bright_cyan().bold(), imm.join(", ")); }
    if !q.is_empty() { println!("  {} {}", "0.25x RES:".bright_green().bold(), q.join(", ")); }
    if !h.is_empty() { println!("  {} {}", "0.5x RES :".green(), h.join(", ")); }
    println!();
}

pub fn run_fetch_mode(name_opt: Option<String>) {
    let q = name_opt.unwrap_or_else(|| ((rand_seed() % 1025) + 1).to_string());
    let Some(data) = fetch_pokemon(&q, false) else {
        eprintln!("  Could not load Pokemon '{}'.", q);
        return;
    };
    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let theme = theme_for_types(&types);
    let sprite_bytes = fetch_cached_bytes(data["normal_sprite"].as_str().unwrap_or("")).unwrap_or_default();
    let (sw, sp_lines) = if !sprite_bytes.is_empty() {
        render_sprite_lines(&sprite_bytes, 30, false)
    } else {
        (0, vec![])
    };

    let sys = System::new_all();
    let os = format!(
        "{} {}",
        System::name().unwrap_or_else(|| "OS".into()),
        System::os_version().unwrap_or_default()
    );
    let host = System::host_name().unwrap_or_else(|| "terminal".into());
    let up = System::uptime();
    let up_s = format!("{}h {}m", up / 3600, (up % 3600) / 60);
    let mem_used = sys.used_memory() / (1024 * 1024);
    let mem_tot = (sys.total_memory() / (1024 * 1024)).max(1);
    let cpu_brand = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .unwrap_or_else(|| "CPU".into());

    let info = vec![
        format!("{} @ {}", data["name"].as_str().unwrap_or("POKEFACT"), host)
            .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
            .bold()
            .to_string(),
        "──────────────────────────────"
            .truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2)
            .to_string(),
        format!(
            "{} {}",
            "Partner :".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(),
            format!(
                "#{:04} {} [{}]",
                data["id"].as_i64().unwrap_or(0),
                data["name"].as_str().unwrap_or(""),
                types.join("/")
            )
        ),
        format!(
            "{} {}",
            "OS      :".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(),
            os
        ),
        format!(
            "{} {}",
            "Uptime  :".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(),
            up_s
        ),
        format!(
            "{} {}",
            "CPU     :".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(),
            cpu_brand.chars().take(34).collect::<String>()
        ),
        format!(
            "{} {} MiB / {} MiB",
            "Memory  :".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(),
            mem_used,
            mem_tot
        ),
        format!(
            "{} {}",
            "Box/Dex :".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold(),
            format!("{} caught in PC Box", load_box_names().len())
        ),
    ];

    println!();
    let rows = sp_lines.len().max(info.len());
    for i in 0..rows {
        let left = sp_lines.get(i).cloned().unwrap_or_else(|| " ".repeat(sw));
        let right = info.get(i).cloned().unwrap_or_default();
        println!("  {}   {}", left, right);
    }
    println!();
}

pub fn run_banner_mode(name_opt: Option<String>) {
    let q = name_opt.unwrap_or_else(|| ((rand_seed() % 1025) + 1).to_string());
    let Some(data) = fetch_pokemon(&q, false) else { return; };
    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let theme = theme_for_types(&types);
    let name = data["name"].as_str().unwrap_or("POKEMON");
    let fact = data["quiz_clues"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .unwrap_or("Ready to battle!");
    let bytes = fetch_cached_bytes(data["normal_sprite"].as_str().unwrap_or("")).unwrap_or_default();
    let (sw, lines) = if !bytes.is_empty() {
        render_sprite_lines(&bytes, 22, false)
    } else {
        (0, vec![])
    };

    let mut right = vec![format!(
        "★ #{:04} {} [{}] ★",
        data["id"].as_i64().unwrap_or(0),
        name,
        types.join("/")
    )
    .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
    .bold()
    .to_string()];
    for wl in wrap_text(fact, term_width().saturating_sub(sw + 10).clamp(24, 62)) {
        right.push(wl.truecolor(210, 220, 235).to_string());
    }

    println!();
    let rows = lines.len().max(right.len());
    for i in 0..rows {
        let l = lines.get(i).cloned().unwrap_or_else(|| " ".repeat(sw));
        let r = right.get(i).cloned().unwrap_or_default();
        println!("  {}   {}", l, r);
    }
    println!();
}

pub fn trigger_missingno() {
    println!(
        "\n  {}",
        "⚠  #000 MISSINGNO. — BIRD / NORMAL — GLITCH ENTITY DETECTED  ⚠"
            .bright_red()
            .bold()
    );
    let glitch = [
        "████░░██▓▓██░░",
        "██▓▓░░████▓▓██",
        "░░░░██▓▓██░░██",
        "██▓▓██████░░▓▓",
        "▓▓██░░▓▓████░░",
        "████▓▓░░██▓▓██",
    ];
    for row in glitch {
        println!("      {}", row.truecolor(195, 110, 255).bold());
    }
    println!(
        "  {}\n",
        "Item in Slot 6 has been duplicated x128! (Just kidding — your PC Box is safe.)".dimmed()
    );
}
