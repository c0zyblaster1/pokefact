use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::audio::{auto_select_track, play_victory_fanfare, BgmPlayer, BgmTrack};
use crate::graphics::{fetch_animated_form_frames, render_image_halfblock, resize_hq};
use crate::modes::load_box_names;
use crate::{
    center_str, defensive_multipliers, fetch_pokemon, get_stat, gmax_signature_move, hp_bar,
    pad_right, rand_seed, signature_move_for_type, spawn_play_cry, term_dims, term_width,
    type_matchups, type_rgb, wrap_text, Capitalize, Rgb,
};

#[derive(Clone)]
pub struct BattleMove {
    pub name: String,
    pub mtype: String,
    pub power: i32,
    pub accuracy: i32,
    pub is_physical: bool,
    pub is_status: bool,
    pub ailment: String,
    pub ailment_chance: i32,
    pub pp: i32,
    pub max_pp: i32,
    pub priority: i32,
    pub drain: i32,
    pub healing: i32,
    pub stat_changes: Vec<(String, i32)>,
    pub target_self: bool,
    pub charge_turn: bool,
    pub recharge_turn: bool,
    pub desc: String,
    pub source: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Status { None, Burn, Paralyze, Sleep(u8), Poison(u8), Freeze }

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Status::None => "", Status::Burn => " [BRN]", Status::Paralyze => " [PAR]",
            Status::Sleep(_) => " [SLP]", Status::Poison(_) => " [PSN]", Status::Freeze => " [FRZ]",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Weather { None, Sun(u8), Rain(u8), Sand(u8) }

impl Weather {
    fn tag(self) -> &'static str {
        match self {
            Weather::None => "CLEAR",
            Weather::Sun(_) => "SUN (Fire 1.5x)",
            Weather::Rain(_) => "RAIN (Water 1.5x)",
            Weather::Sand(_) => "SANDSTORM",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct BattleRecord {
    date: String, player: String, opponent: String, result: String,
    turns: u32, dmg: i32, hp_pct: i32, ranked: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct StreakStore {
    current_streak: u32,
    best_streak: u32,
    total_wins: u32,
    total_losses: u32,
    #[serde(default)]
    best_tower_floor: u32,
    #[serde(default)]
    tower_clears: u32,
    current_chain: Vec<BattleRecord>,
    best_chain: Vec<BattleRecord>,
    history: Vec<BattleRecord>,
}

#[derive(Clone)]
struct Fighter {
    data: Value, id: i64, name: String, raw_slug: String, height_m: f32,
    types: Vec<String>, ability: String, hp: i32, max_hp: i32,
    atk: i32, def: i32, spa: i32, spd: i32, spe: i32,
    stages: [i32; 5], status: Status, moves: Vec<BattleMove>,
    flash_fire_boost: bool, sitrus_berry: bool, focus_sash: bool,
    leftovers: bool, choice_specs: bool,
    charging_move: Option<usize>, must_recharge: bool,
    outrage_lock: Option<(usize, u8)>, confused: u8,
    raw_frames: Vec<DynamicImage>, cached_key: (u32, u32, u16), cached_w: usize, cached_frames: Vec<Vec<String>>,
}

impl Fighter {
    fn raw_aspect(&self) -> f32 {
        self.raw_frames.first().map(|f| {
            let (w, h) = f.dimensions();
            (w.max(1) as f32 / h.max(1) as f32).clamp(0.45, 2.2)
        }).unwrap_or(1.0)
    }

    fn ensure_frames(&mut self, max_w: u32, max_px_h: u32, max_upscale: f32) {
        let up_key = (max_upscale * 100.0).round() as u16;
        let key = (max_w, max_px_h, up_key);
        if self.cached_key == key && !self.cached_frames.is_empty() { return; }
        self.cached_key = key;
        self.cached_frames.clear();
        if self.raw_frames.is_empty() {
            self.cached_w = 6;
            self.cached_frames.push(vec!["[Art] ".into()]);
            return;
        }
        let (cw, ch) = self.raw_frames[0].dimensions();
        let scale = (max_w.max(4) as f32 / cw.max(1) as f32)
            .min(max_px_h.max(4) as f32 / ch.max(1) as f32)
            .min(max_upscale);
        let tw = ((cw as f32 * scale).round() as u32).clamp(4, max_w.max(4));
        let th = ((ch as f32 * scale).round() as u32).clamp(4, max_px_h.max(4));
        self.cached_w = tw as usize;
        for frame in &self.raw_frames {
            let (_, rows) = render_image_halfblock(&resize_hq(frame, tw, th), false);
            self.cached_frames.push(rows);
        }
    }

    fn item_summary(&self) -> String {
        let mut items = Vec::new();
        if self.focus_sash { items.push("Sash"); }
        if self.sitrus_berry { items.push("Berry"); }
        if self.leftovers { items.push("Leftovers"); }
        if self.choice_specs { items.push("Specs"); }
        if items.is_empty() { String::new() } else { format!("[{}]", items.join("+")) }
    }
}

struct Bag { potions: u8, heals: u8, balls: u8 }
struct MatchStats { turns: u32, total_dmg: i32, super_hits: u32, crits: u32, caught: u32 }
enum PaneRow { Sep, Text(String) }

#[derive(Clone, Copy, PartialEq)]
enum EncounterOutcome { Won, Lost, Fled }

struct StagePose<'a> {
    fx_lines: &'a [String], fx_col: Rgb, msg: &'a str, sub_msg: &'a str,
    log_lines: &'a [String], menu_lines: &'a [String], hide_p: bool, hide_e: bool,
    p_shift: isize, e_shift: isize, p_drop: usize, e_drop: usize, p_hop: usize, e_hop: usize,
    anim_tick: usize, muted: bool, track: BgmTrack, ranked: bool, streak: u32, weather: Weather,
    header_override: &'a str, hover_range: Option<(usize, usize)>, hover_idx: Option<usize>,
}

impl<'a> Default for StagePose<'a> {
    fn default() -> Self {
        Self {
            fx_lines: &[], fx_col: (255, 215, 70), msg: "", sub_msg: "",
            log_lines: &[], menu_lines: &[], hide_p: false, hide_e: false,
            p_shift: 0, e_shift: 0, p_drop: 0, e_drop: 0, p_hop: 0, e_hop: 0,
            anim_tick: 0, muted: false, track: BgmTrack::Gym, ranked: false, streak: 0,
            weather: Weather::None, header_override: "", hover_range: None, hover_idx: None,
        }
    }
}

struct ScreenGuard { used_stty: bool }

impl ScreenGuard {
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

impl Drop for ScreenGuard {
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

fn anim_tick(start: Instant) -> usize { (start.elapsed().as_millis() / 165) as usize }
fn drain_events() { while event::poll(Duration::from_millis(0)).unwrap_or(false) { let _ = event::read(); } }

fn stage_box_metrics(tw: usize, th: usize) -> (usize, usize, usize, usize, usize, String, bool, bool, bool, bool) {
    let show_tel = tw >= 120 && th >= 24;
    let is_micro = tw < 38 || th < 17;
    let tel_cw: usize = if show_tel { if tw >= 165 { 36 } else { 32 } } else { 0 };
    let tel_in: usize = if show_tel { tel_cw + 2 } else { 0 };
    let total_w = if is_micro { tw.max(20) }
        else if show_tel { tw.saturating_sub(4).clamp(116, 184) }
        else if tw <= 72 { tw.saturating_sub(2).max(34) }
        else { tw.saturating_sub(4).clamp(68, 118) };
    let left_in = if show_tel { total_w.saturating_sub(tel_in + 3) } else { total_w.saturating_sub(2) };
    let cw = left_in.saturating_sub(2).max(16);
    let is_wide = cw >= 78 && th >= 22;
    let is_big = cw >= 108 && th >= 32;
    let margin = if is_micro { String::new() } else { " ".repeat(if tw > total_w + 1 { (tw - total_w) / 2 } else { 0 }) };
    (total_w, left_in, cw, tel_in, tel_cw, margin, show_tel, is_micro, is_wide, is_big)
}

fn fmt_hud_line(prefix: &str, name: &str, height_m: f32, st: Status, extra: &str, max_w: usize) -> String {
    let full = format!("{}{} ({:.1}m){} {}", prefix, name, height_m, st.tag(), extra).trim_end().to_string();
    if full.chars().count() <= max_w { return pad_right(&full, max_w); }
    let no_extra = format!("{}{} ({:.1}m){}", prefix, name, height_m, st.tag());
    if no_extra.chars().count() <= max_w { return pad_right(&no_extra, max_w); }
    let compact = format!("{}{}{}", prefix, name, st.tag());
    if compact.chars().count() <= max_w { return pad_right(&compact, max_w); }
    let bare = format!("{}{}", name, st.tag());
    if bare.chars().count() <= max_w { return pad_right(&bare, max_w); }
    if max_w >= 4 { format!("{}…", bare.chars().take(max_w - 1).collect::<String>()) } else { bare.chars().take(max_w).collect() }
}

fn visual_scale(height_m: f32) -> f32 { height_m.clamp(0.15, 8.0).powf(0.38) }
fn streak_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_streaks.json"); d }
fn load_streaks() -> StreakStore { fs::read_to_string(streak_path()).ok().and_then(|c| serde_json::from_str(&c).ok()).unwrap_or_default() }
fn save_streaks(store: &StreakStore) { let _ = fs::write(streak_path(), serde_json::to_string_pretty(store).unwrap_or_default()); }

fn record_battle_outcome(rec: BattleRecord) -> (u32, u32) {
    let mut store = load_streaks();
    let is_win = rec.result == "WIN" || rec.result == "CAUGHT";
    if rec.ranked {
        if is_win {
            store.current_streak += 1;
            store.total_wins += 1;
            store.current_chain.push(rec.clone());
            if store.current_streak > store.best_streak { store.best_streak = store.current_streak; store.best_chain = store.current_chain.clone(); }
        } else {
            store.current_streak = 0;
            store.total_losses += 1;
            store.current_chain.clear();
        }
    }
    store.history.push(rec);
    if store.history.len() > 100 { let ex = store.history.len() - 100; store.history.drain(0..ex); }
    save_streaks(&store);
    (store.current_streak, store.best_streak)
}

fn record_tower_progress(floor_cleared: u32, beat_boss: bool) -> (u32, u32) {
    let mut store = load_streaks();
    if floor_cleared > store.best_tower_floor { store.best_tower_floor = floor_cleared; }
    if beat_boss { store.tower_clears += 1; }
    save_streaks(&store);
    (store.best_tower_floor, store.tower_clears)
}

fn save_to_box_quiet(data: &Value) {
    let mut path = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    path.push(".pokefact_box.json");
    let mut list: Vec<String> = fs::read_to_string(&path).ok().and_then(|c| serde_json::from_str(&c).ok()).unwrap_or_default();
    let entry = format!("#{:04} {}", data["id"].as_i64().unwrap_or(0), data["name"].as_str().unwrap_or(""));
    if !list.contains(&entry) { list.push(entry); let _ = fs::write(path, serde_json::to_string_pretty(&list).unwrap_or_default()); }
}

pub fn show_streak() {
    let store = load_streaks();
    let tw = term_width();
    let inner = tw.saturating_sub(5).clamp(26, 92);
    let (cw, gold) = (inner - 2, (255, 215, 70));
    let margin = " ".repeat(if tw > inner + 4 { (tw - (inner + 2)) / 2 } else { 1 });
    let bv = "│".truecolor(gold.0, gold.1, gold.2);
    let total = store.total_wins + store.total_losses;
    let wr = if total > 0 { (store.total_wins as f32 / total as f32) * 100.0 } else { 0.0 };

    println!("\n{}{}", margin, format!("╭{}╮", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2));
    println!("{}{} {} {}", margin, bv, center_str("POKEFACT RANKED & TOWER RECORD CARD", cw).truecolor(gold.0, gold.1, gold.2).bold(), bv);
    println!("{}{}", margin, format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2));
    println!("{}{} {} {}", margin, bv, pad_right(&format!("CURRENT STREAK : {} WIN(S)", store.current_streak), cw).truecolor(90, 235, 115).bold(), bv);
    println!("{}{} {} {}", margin, bv, pad_right(&format!("HIGHEST STREAK : {} WIN(S)", store.best_streak), cw).truecolor(80, 240, 255).bold(), bv);
    println!("{}{} {} {}", margin, bv, pad_right(&format!("RANKED RECORD  : {}W - {}L ({:.1}% WR)", store.total_wins, store.total_losses, wr), cw).truecolor(230, 235, 245), bv);
    println!("{}{} {} {}", margin, bv, pad_right(&format!("BATTLE TOWER   : Best Floor {} | Boss Clears: {}", store.best_tower_floor, store.tower_clears), cw).truecolor(255, 180, 90).bold(), bv);

    if !store.current_chain.is_empty() {
        println!("{}{}", margin, format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2));
        println!("{}{} {} {}", margin, bv, pad_right("ACTIVE STREAK MATCHUPS:", cw).truecolor(90, 235, 115).bold(), bv);
        for (i, r) in store.current_chain.iter().enumerate() {
            for w in wrap_text(&format!("#{} {} def. {} ({}t, {}% HP)", i + 1, r.player, r.opponent, r.turns, r.hp_pct), cw) {
                println!("{}{} {} {}", margin, bv, pad_right(&w, cw).truecolor(220, 230, 240), bv);
            }
        }
    }
    if !store.best_chain.is_empty() {
        println!("{}{}", margin, format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2));
        println!("{}{} {} {}", margin, bv, pad_right("RECORD STREAK HALL OF FAME:", cw).truecolor(80, 240, 255).bold(), bv);
        for (i, r) in store.best_chain.iter().enumerate() {
            for w in wrap_text(&format!("#{} {} def. {} ({}t, {}% HP)", i + 1, r.player, r.opponent, r.turns, r.hp_pct), cw) {
                println!("{}{} {} {}", margin, bv, pad_right(&w, cw).truecolor(210, 225, 240), bv);
            }
        }
    } else {
        println!("{}{}", margin, format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2));
        for w in wrap_text("Try Ranked: pokefact --battle gengar | Tower: pokefact --tower gengar,charizard,lucario", cw) {
            println!("{}{} {} {}", margin, bv, pad_right(&w, cw).dimmed(), bv);
        }
    }
    println!("{}{}\n", margin, format!("╰{}╯", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2));
}

pub fn show_history() {
    let store = load_streaks();
    let tw = term_width();
    let inner = tw.saturating_sub(5).clamp(26, 94);
    let (cw, cyan) = (inner - 2, (110, 220, 255));
    let margin = " ".repeat(if tw > inner + 4 { (tw - (inner + 2)) / 2 } else { 1 });
    let bv = "│".truecolor(cyan.0, cyan.1, cyan.2);
    let ranked_hist: Vec<&BattleRecord> = store.history.iter().rev().filter(|r| r.ranked).take(25).collect();

    println!("\n{}{}", margin, format!("╭{}╮", "─".repeat(inner)).truecolor(cyan.0, cyan.1, cyan.2));
    println!("{}{} {} {}", margin, bv, center_str(&format!("RANDOM OPPONENT BATTLE HISTORY ({})", ranked_hist.len()), cw).truecolor(cyan.0, cyan.1, cyan.2).bold(), bv);
    println!("{}{}", margin, format!("├{}┤", "─".repeat(inner)).truecolor(cyan.0, cyan.1, cyan.2));
    if ranked_hist.is_empty() {
        for w in wrap_text("No random opponent battles yet. Run: pokefact --battle mewtwo-mega-x", cw) {
            println!("{}{} {} {}", margin, bv, pad_right(&w, cw).dimmed(), bv);
        }
    } else {
        for (i, r) in ranked_hist.iter().enumerate() {
            let col = if r.result == "WIN" || r.result == "CAUGHT" { (90, 235, 115) } else { (255, 95, 95) };
            for w in wrap_text(&format!("{:>2}. [{}] {} vs {} | {}t {}dmg | {}", i + 1, r.result, r.player, r.opponent, r.turns, r.dmg, r.date), cw) {
                println!("{}{} {} {}", margin, bv, pad_right(&w, cw).truecolor(col.0, col.1, col.2), bv);
            }
        }
    }
    println!("{}{}\n", margin, format!("╰{}╯", "─".repeat(inner)).truecolor(cyan.0, cyan.1, cyan.2));
}

fn fair_scale_factor(bst: i32) -> f32 {
    if bst < 520 { (520.0 / (bst.max(180) as f32)).powf(0.62).min(1.75) }
    else if bst > 640 { (640.0 / (bst as f32)).powf(0.42) }
    else { 1.0 }
}

fn stage_mult(stage: i32) -> f32 {
    let s = stage.clamp(-6, 6);
    if s >= 0 { (2.0 + s as f32) / 2.0 } else { 2.0 / (2.0 - s as f32) }
}

pub fn fetch_move_detail(move_slug: &str) -> Option<BattleMove> { fetch_move_with_source(move_slug, "GAME") }

fn fetch_move_with_source(move_slug: &str, source: &str) -> Option<BattleMove> {
    let slug = move_slug.trim().to_lowercase().replace(' ', "-").replace('\'', "");
    let json: Value = ureq::get(&format!("https://pokeapi.co/api/v2/move/{}", slug)).call().ok()?.into_json().ok()?;
    let name = json["name"].as_str()?.split('-').map(|s| s.capitalize()).collect::<Vec<_>>().join(" ");
    let mtype = json["type"]["name"].as_str()?.capitalize();
    let dclass = json["damage_class"]["name"].as_str().unwrap_or("status");
    let power = json["power"].as_i64().unwrap_or(0) as i32;
    let accuracy = json["accuracy"].as_i64().unwrap_or(100) as i32;
    let pp = json["pp"].as_i64().unwrap_or(15).clamp(5, 40) as i32;
    let priority = json["priority"].as_i64().unwrap_or(0) as i32;
    let ailment = json["meta"]["ailment"]["name"].as_str().unwrap_or("none").to_string();
    let ailment_chance = json["meta"]["ailment_chance"].as_i64().unwrap_or(0) as i32;
    let drain = json["meta"]["drain"].as_i64().unwrap_or(0) as i32;
    let healing = json["meta"]["healing"].as_i64().unwrap_or(0) as i32;
    let target_self = matches!(json["target"]["name"].as_str().unwrap_or("selected-pokemon"), "user" | "users-field" | "user-and-allies");

    let mut stat_changes = Vec::new();
    if let Some(arr) = json["stat_changes"].as_array() {
        for sc in arr {
            if let (Some(sn), Some(ch)) = (sc["stat"]["name"].as_str(), sc["change"].as_i64()) { stat_changes.push((sn.to_string(), ch as i32)); }
        }
    }

    let eff_chance = json["effect_chance"].as_i64().unwrap_or(ailment_chance as i64);
    let mut desc = json["effect_entries"].as_array()
        .and_then(|arr| arr.iter().find(|e| e["language"]["name"].as_str() == Some("en")))
        .and_then(|e| e["short_effect"].as_str())
        .map(|s| s.replace("$effect_chance", &eff_chance.to_string()))
        .or_else(|| {
            json["flavor_text_entries"].as_array()
                .and_then(|arr| arr.iter().find(|e| e["language"]["name"].as_str() == Some("en")))
                .and_then(|e| e["flavor_text"].as_str())
                .map(|s| s.replace(['\n', '\r', '\x0c'], " "))
        })
        .unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");

    let desc_low = desc.to_lowercase();
    let charge_turn = desc_low.contains("turn to charge") || desc_low.contains("charges on turn");
    let recharge_turn = desc_low.contains("must recharge") || desc_low.contains("forgo its next turn");

    if desc.is_empty() {
        desc = if dclass == "status" { format!("{} support move.", mtype) }
        else { format!("{} {} attack ({} power).", if dclass == "physical" { "Physical" } else { "Special" }, mtype, power) };
    }

    Some(BattleMove {
        name, mtype, power, accuracy, is_physical: dclass == "physical", is_status: dclass == "status",
        ailment, ailment_chance, pp, max_pp: pp, priority, drain, healing, stat_changes, target_self,
        charge_turn, recharge_turn, desc, source: source.to_string(),
    })
}

pub fn build_optimal_movepool(data: &Value, types: &[String], atk: i32, spa: i32, is_ai: bool) -> Vec<BattleMove> {
    const SIGNATURES: &[&str] = &[
        "psystrike", "dragon-ascent", "origin-pulse", "precipice-blades", "behemoth-blade", "behemoth-bash",
        "astral-barrage", "glacial-lance", "wicked-blow", "surging-strikes", "spacial-rend", "roar-of-time",
        "judgment", "sacred-fire", "aeroblast", "v-create", "fusion-bolt", "fusion-flare", "sunsteel-strike",
        "moongeist-beam", "photon-geyser", "spectral-thief", "plasma-fists", "make-it-rain", "flower-trick",
        "torch-song", "aqua-step", "salt-cure", "rage-fist", "kowtow-cleave", "bitter-blade", "armor-cannon",
        "aura-wheel", "pyro-ball", "snipe-shot", "drum-beating", "dynamax-cannon", "apple-acid", "grav-apple",
    ];
    const ELITE_PHYS: &[&str] = &[
        "close-combat", "earthquake", "headlong-rush", "flare-blitz", "brave-bird", "wave-crash", "liquidation",
        "waterfall", "dragon-claw", "outrage", "crunch", "knock-off", "poltergeist", "shadow-claw", "iron-head",
        "meteor-mash", "play-rough", "stone-edge", "rock-slide", "icicle-crash", "triple-axel", "ice-punch",
        "leaf-blade", "wood-hammer", "power-whip", "gunk-shot", "poison-jab", "wild-charge", "thunder-punch",
        "zen-headbutt", "psychic-fangs", "drain-punch", "sacred-sword", "high-horsepower", "fire-punch",
        "x-scissor", "megahorn", "u-turn", "body-slam", "double-edge", "superpower", "brick-break",
    ];
    const ELITE_SPEC: &[&str] = &[
        "flamethrower", "fire-blast", "overheat", "heat-wave", "surf", "hydro-pump", "scald", "thunderbolt",
        "thunder", "volt-switch", "ice-beam", "blizzard", "freeze-dry", "energy-ball", "leaf-storm", "giga-drain",
        "psychic", "psyshock", "shadow-ball", "dark-pulse", "dragon-pulse", "draco-meteor", "moonblast",
        "dazzling-gleam", "flash-cannon", "sludge-bomb", "sludge-wave", "earth-power", "air-slash", "hurricane",
        "aura-sphere", "focus-blast", "bug-buzz", "power-gem", "hyper-voice", "boomburst", "tri-attack", "scorching-sands",
    ];
    const ELITE_PRIO: &[&str] = &[
        "extreme-speed", "sucker-punch", "bullet-punch", "mach-punch", "ice-shard", "aqua-jet",
        "shadow-sneak", "first-impression", "quick-attack", "vacuum-wave",
    ];
    const ELITE_STATUS: &[&str] = &[
        "roost", "recover", "soft-boiled", "slack-off", "moonlight", "synthesis", "morning-sun",
        "swords-dance", "nasty-plot", "dragon-dance", "calm-mind", "bulk-up", "quiver-dance", "shell-smash",
        "shift-gear", "coil", "spore", "sleep-powder", "will-o-wisp", "thunder-wave", "toxic", "glare",
    ];

    fn push_cand(seen: &mut HashSet<String>, candidates: &mut Vec<(String, &'static str)>, slug: &str, src: &'static str) {
        let s = slug.trim().to_lowercase().replace(' ', "-").replace('\'', "");
        if !s.is_empty() && seen.insert(s.clone()) { candidates.push((s, src)); }
    }

    fn pull_from(list: &[&str], learnset: &HashSet<String>, seen: &mut HashSet<String>, candidates: &mut Vec<(String, &'static str)>, max_add: usize, src: &'static str) {
        let mut added = 0usize;
        for &m in list {
            if added >= max_add { break; }
            if learnset.contains(m) {
                let before = candidates.len();
                push_cand(seen, candidates, m, src);
                if candidates.len() > before { added += 1; }
            }
        }
    }

    let mut learnset = HashSet::new();
    if let Some(arr) = data["all_learnset"].as_array() {
        for v in arr { if let Some(s) = v.as_str() { learnset.insert(s.to_string()); } }
    }

    let (mut seen, mut candidates) = (HashSet::new(), Vec::new());
    pull_from(SIGNATURES, &learnset, &mut seen, &mut candidates, 3, "SIGN");
    if spa > atk + 15 {
        pull_from(ELITE_SPEC, &learnset, &mut seen, &mut candidates, 9, "META");
        pull_from(ELITE_STATUS, &learnset, &mut seen, &mut candidates, 3, "META");
        pull_from(ELITE_PRIO, &learnset, &mut seen, &mut candidates, 2, "META");
        pull_from(ELITE_PHYS, &learnset, &mut seen, &mut candidates, 2, "META");
    } else if atk > spa + 15 {
        pull_from(ELITE_PHYS, &learnset, &mut seen, &mut candidates, 9, "META");
        pull_from(ELITE_STATUS, &learnset, &mut seen, &mut candidates, 3, "META");
        pull_from(ELITE_PRIO, &learnset, &mut seen, &mut candidates, 2, "META");
        pull_from(ELITE_SPEC, &learnset, &mut seen, &mut candidates, 2, "META");
    } else {
        pull_from(ELITE_PHYS, &learnset, &mut seen, &mut candidates, 5, "META");
        pull_from(ELITE_SPEC, &learnset, &mut seen, &mut candidates, 5, "META");
        pull_from(ELITE_STATUS, &learnset, &mut seen, &mut candidates, 3, "META");
        pull_from(ELITE_PRIO, &learnset, &mut seen, &mut candidates, 2, "META");
    }

    if candidates.len() < 10 {
        if let Some(arr) = data["level_moves"].as_array() { for m in arr.iter().rev().take(8) { if let Some(n) = m[1].as_str() { push_cand(&mut seen, &mut candidates, n, "GAME"); } } }
        if let Some(arr) = data["tm_moves"].as_array() { for m in arr.iter().take(6) { if let Some(n) = m.as_str() { push_cand(&mut seen, &mut candidates, n, "TM"); } } }
        if let Some(arr) = data["anime_moves"].as_array() { for m in arr.iter().take(4) { if let Some(n) = m.as_str() { push_cand(&mut seen, &mut candidates, n, "ANIME"); } } }
    }

    let fetched: Vec<BattleMove> = thread::scope(|s| {
        let hs: Vec<_> = candidates.into_iter().take(18).map(|(slug, src)| s.spawn(move || fetch_move_with_source(&slug, src))).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });

    let score_dmg = |m: &BattleMove| -> i32 {
        let off = if m.is_physical { atk as f32 } else { spa as f32 };
        let stab = if types.iter().any(|t| t.eq_ignore_ascii_case(&m.mtype)) { 1.5 } else { 1.0 };
        let acc = (m.accuracy.min(100) as f32 / 100.0).powf(1.3);
        let recoil_pen = if m.drain < 0 { 0.86 } else { 1.0 };
        let outrage_pen = if m.name.eq_ignore_ascii_case("Outrage") { 0.88 } else { 1.0 };
        let charge_pen = if m.charge_turn || m.recharge_turn { 0.45 } else { 1.0 };
        let prio_bonus = if m.priority > 0 { 42.0 } else { 0.0 };
        let drain_bonus = if m.drain > 0 { 24.0 } else { 0.0 };
        ((m.power as f32 * (off / 160.0).powf(1.35) * stab * acc * recoil_pen * outrage_pen * charge_pen) + prio_bonus + drain_bonus) as i32
    };

    let mut dmg: Vec<BattleMove> = fetched.iter().filter(|m| !m.is_status && m.power > 0 && (!is_ai || (!m.charge_turn && !m.recharge_turn))).cloned().collect();
    let mut sup: Vec<BattleMove> = fetched.iter().filter(|m| {
        m.is_status && (!m.stat_changes.is_empty() || m.healing > 0 || matches!(m.ailment.as_str(), "burn" | "paralysis" | "sleep" | "poison"))
    }).cloned().collect();

    dmg.sort_by(|a, b| score_dmg(b).cmp(&score_dmg(a)));

    let mut deck: Vec<BattleMove> = Vec::new();
    let mut type_counts: HashMap<String, usize> = HashMap::new();
    for m in dmg {
        let k = m.mtype.to_lowercase();
        let cnt = *type_counts.get(&k).unwrap_or(&0);
        let is_stab = types.iter().any(|t| t.eq_ignore_ascii_case(&m.mtype));
        if cnt < if is_stab { 2 } else { 1 } {
            *type_counts.entry(k).or_insert(0) += 1;
            deck.push(m);
        }
        if deck.len() >= if is_ai { 5 } else { 8 } { break; }
    }

    let phys = atk >= spa;
    let primary_type = types.first().cloned().unwrap_or_else(|| "Normal".into());
    if !deck.iter().any(|m| !m.is_status && m.power >= 65 && m.mtype.eq_ignore_ascii_case(&primary_type)) {
        deck.insert(0, BattleMove {
            name: signature_move_for_type(&primary_type, phys).into(), mtype: primary_type.clone(),
            power: 90, accuracy: 100, is_physical: phys, is_status: false, ailment: "none".into(),
            ailment_chance: 0, pp: 15, max_pp: 15, priority: 0, drain: 0, healing: 0, stat_changes: vec![],
            target_self: false, charge_turn: false, recharge_turn: false,
            desc: format!("Optimal {} STAB attack.", primary_type), source: "META".into(),
        });
    }

    let raw_slug = data["raw_slug"].as_str().unwrap_or("");
    if let Some((gname, gtype, gpow)) = gmax_signature_move(raw_slug, &primary_type) {
        deck.insert(0, BattleMove {
            name: gname.into(), mtype: gtype.into(), power: gpow, accuracy: 100,
            is_physical: phys, is_status: false, ailment: "none".into(), ailment_chance: 0,
            pp: 3, max_pp: 3, priority: 0, drain: 0, healing: 0, stat_changes: vec![],
            target_self: false, charge_turn: false, recharge_turn: false,
            desc: format!("Signature Gigantamax {} attack (3 uses, never misses).", gtype), source: "GMAX".into(),
        });
    }

    sup.sort_by_key(|m| if m.healing > 0 { 0 } else if m.target_self { 1 } else { 2 });
    deck.extend(sup.into_iter().take(if is_ai { 2 } else { 4 }));
    deck
}

fn build_fighter_scaled(data: Value, is_player: bool, shiny: bool, stat_mul: f32, spe_mul: f32, give_sash: bool, give_berry: bool) -> Fighter {
    let id = data["id"].as_i64().unwrap_or(0);
    let name = data["name"].as_str().unwrap_or("UNKNOWN").to_string();
    let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
    let height_m = data["height"].as_f64().unwrap_or(1.0) as f32;
    let is_gmax = data["is_gmax"].as_bool().unwrap_or(false);
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let ability = data["abilities"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("Inner Focus").replace(" (Hidden)", "");
    let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();

    let bst: i32 = stats.iter().map(|(_, v)| *v).sum();
    let sc = fair_scale_factor(bst);
    let scaled = |k: &str, mul: f32| -> i32 { ((get_stat(&stats, k) as f32) * sc * mul).round().max(30.0) as i32 };

    let (hp_b, atk_b, def_b, spa_b, spd_b, spe_b) = (
        scaled("HP", stat_mul), scaled("Attack", stat_mul), scaled("Defense", stat_mul),
        scaled("Sp. Atk", stat_mul), scaled("Sp. Def", stat_mul), scaled("Speed", spe_mul),
    );
    let base_hp = hp_b * 2 + 120;
    let max_hp = if is_gmax { (base_hp as f32 * 1.25).round() as i32 } else { base_hp };
    let (atk, spa) = (atk_b * 2 + 36, spa_b * 2 + 36);

    let (moves, raw_frames) = thread::scope(|s| {
        let hm = s.spawn(|| build_optimal_movepool(&data, &types, atk, spa, !is_player));
        let hs = s.spawn(|| fetch_animated_form_frames(&data, is_player, shiny, 20).into_iter().map(|(im, _)| im).collect());
        (hm.join().unwrap_or_default(), hs.join().unwrap_or_default())
    });

    Fighter {
        data, id, name, raw_slug, height_m, types, ability, hp: max_hp, max_hp,
        atk, def: def_b * 2 + 36, spa, spd: spd_b * 2 + 36, spe: spe_b * 2 + 36,
        stages: [0; 5], status: Status::None, moves, flash_fire_boost: false,
        sitrus_berry: give_berry, focus_sash: give_sash, leftovers: false, choice_specs: false,
        charging_move: None, must_recharge: false, outrage_lock: None, confused: 0,
        raw_frames, cached_key: (0, 0, 0), cached_w: 10, cached_frames: vec![],
    }
}

fn build_fighter(data: Value, is_player: bool, shiny: bool) -> Fighter {
    if is_player { build_fighter_scaled(data, true, shiny, 1.0, 1.0, false, false) }
    else { build_fighter_scaled(data, false, shiny, 1.24, 1.10, true, true) }
}

fn ability_is(f: &Fighter, key: &str) -> bool { f.ability.to_lowercase().contains(key) }

fn apply_entry_ability(entering: &Fighter, foe: &mut Fighter, weather: &mut Weather) -> Option<String> {
    let ab = entering.ability.to_lowercase();
    if ab.contains("drought") || ab.contains("desolate land") {
        *weather = Weather::Sun(6);
        Some(format!("{}'s {} intensified the sun!", entering.name, entering.ability))
    } else if ab.contains("drizzle") || ab.contains("primordial sea") {
        *weather = Weather::Rain(6);
        Some(format!("{}'s {} summoned heavy rain!", entering.name, entering.ability))
    } else if ab.contains("sand stream") {
        *weather = Weather::Sand(6);
        Some(format!("{}'s {} whipped up a sandstorm!", entering.name, entering.ability))
    } else if ab.contains("intimidate") {
        foe.stages[0] = (foe.stages[0] - 1).clamp(-6, 6);
        Some(format!("{}'s Intimidate cut {}'s Attack (-1)!", entering.name, foe.name))
    } else { None }
}

fn apply_move_self_drops(f: &mut Fighter, mv_name: &str) -> &'static str {
    match mv_name.to_lowercase().as_str() {
        "close combat" | "headlong rush" => { f.stages[1] = (f.stages[1] - 1).clamp(-6, 6); f.stages[3] = (f.stages[3] - 1).clamp(-6, 6); " [-1 Def/SpD]" }
        "draco meteor" | "overheat" | "leaf storm" => { f.stages[2] = (f.stages[2] - 2).clamp(-6, 6); " [-2 SpA]" }
        "superpower" => { f.stages[0] = (f.stages[0] - 1).clamp(-6, 6); f.stages[1] = (f.stages[1] - 1).clamp(-6, 6); " [-1 Atk/Def]" }
        "v-create" => { f.stages[1] = (f.stages[1] - 1).clamp(-6, 6); f.stages[3] = (f.stages[3] - 1).clamp(-6, 6); f.stages[4] = (f.stages[4] - 1).clamp(-6, 6); " [-1 Def/SpD/Spe]" }
        _ => "",
    }
}

fn effective_speed(f: &Fighter) -> i32 {
    ((f.spe as f32) * stage_mult(f.stages[4]) * if f.status == Status::Paralyze { 0.5 } else { 1.0 }).round() as i32
}

fn calc_move_damage(mv: &BattleMove, atk: &Fighter, def: &Fighter, weather: Weather, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
    if mv.is_status || mv.power <= 0 { return (0, 1.0, None); }
    if mv.mtype.eq_ignore_ascii_case("Ground") && ability_is(def, "levitate") { return (0, 0.0, Some("Levitate")); }
    if mv.mtype.eq_ignore_ascii_case("Fire") && ability_is(def, "flash fire") { return (0, 0.0, Some("Flash Fire")); }
    if mv.mtype.eq_ignore_ascii_case("Water") && ability_is(def, "water absorb") { return (0, 0.0, Some("Water Absorb")); }
    if mv.mtype.eq_ignore_ascii_case("Electric") && ability_is(def, "volt absorb") { return (0, 0.0, Some("Volt Absorb")); }

    let mults = defensive_multipliers(&def.types);
    let eff = mults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype)).map(|(_, &m)| m).unwrap_or(1.0);
    if ability_is(def, "wonder guard") && eff < 1.9 { return (0, 0.0, Some("Wonder Guard")); }
    if eff == 0.0 { return (0, 0.0, None); }

    let mut pow = mv.power as f32;
    if ability_is(atk, "technician") && mv.power <= 60 { pow *= 1.5; }
    if ability_is(atk, "tough claws") && mv.is_physical { pow *= 1.3; }
    if (ability_is(atk, "huge power") || ability_is(atk, "pure power")) && mv.is_physical { pow *= 1.75; }
    if atk.flash_fire_boost && mv.mtype.eq_ignore_ascii_case("Fire") { pow *= 1.5; }
    if atk.hp * 3 <= atk.max_hp
        && ((ability_is(atk, "blaze") && mv.mtype.eq_ignore_ascii_case("Fire"))
            || (ability_is(atk, "torrent") && mv.mtype.eq_ignore_ascii_case("Water"))
            || (ability_is(atk, "overgrow") && mv.mtype.eq_ignore_ascii_case("Grass"))
            || (ability_is(atk, "swarm") && mv.mtype.eq_ignore_ascii_case("Bug")))
    { pow *= 1.5; }

    let weather_m = match weather {
        Weather::Sun(_) if mv.mtype.eq_ignore_ascii_case("Fire") => 1.5,
        Weather::Sun(_) if mv.mtype.eq_ignore_ascii_case("Water") => 0.5,
        Weather::Rain(_) if mv.mtype.eq_ignore_ascii_case("Water") => 1.5,
        Weather::Rain(_) if mv.mtype.eq_ignore_ascii_case("Fire") => 0.5,
        _ => 1.0,
    };

    let atk_stage = if mv.is_physical { atk.stages[0] } else { atk.stages[2] };
    let def_stage = if mv.is_physical { def.stages[1] } else { def.stages[3] };
    let mut off_val = (if mv.is_physical { atk.atk } else { atk.spa } as f32) * stage_mult(if crit && atk_stage < 0 { 0 } else { atk_stage });
    if atk.choice_specs { off_val *= if mv.is_physical { 1.15 } else { 1.35 }; }
    if mv.is_physical && atk.status == Status::Burn { off_val *= 0.5; }
    let mut def_val = ((if mv.is_physical { def.def } else { def.spd } as f32) * stage_mult(if crit && def_stage > 0 { 0 } else { def_stage })).max(1.0);
    if matches!(weather, Weather::Sand(_)) && !mv.is_physical && def.types.iter().any(|t| t.eq_ignore_ascii_case("Rock")) { def_val *= 1.5; }

    let stab = if atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) { if ability_is(atk, "adaptability") { 2.0 } else { 1.5 } } else { 1.0 };
    let shield_m = if def.hp == def.max_hp && (ability_is(def, "multiscale") || ability_is(def, "shadow shield")) { 0.5 } else { 1.0 };
    let base = ((22.0 * pow * (off_val / def_val)) / 50.0) + 2.0;
    ((base * stab * eff * weather_m * shield_m * (if crit { 1.5 } else { 1.0 }) * roll).round().max(1.0) as i32, eff, None)
}

enum OppDecision { Move(usize), FullRestore, Switch(usize) }

fn choose_champion_action(opp_team: &[Fighter], e_idx: usize, player: &Fighter, opp_restores: u8, weather: Weather) -> OppDecision {
    let opp = &opp_team[e_idx];
    if let Some(ch_idx) = opp.charging_move { return OppDecision::Move(ch_idx); }
    if let Some((lock_i, _)) = opp.outrage_lock { return OppDecision::Move(lock_i); }

    let player_max_threat = player.moves.iter().filter(|m| !m.is_status && m.pp > 0)
        .map(|m| calc_move_damage(m, player, opp, weather, false, 0.96).0).max().unwrap_or(55);

    let mut best_ko: Option<(usize, i32)> = None;
    for (i, mv) in opp.moves.iter().enumerate() {
        if mv.pp <= 0 || mv.is_status || mv.charge_turn { continue; }
        let (dmg, eff, ab) = calc_move_damage(mv, opp, player, weather, false, 0.88);
        if ab.is_none() && eff > 0.0 && dmg >= player.hp {
            let ko_score = mv.priority * 1000 + mv.accuracy * 5 + dmg;
            if best_ko.map(|(_, s)| ko_score > s).unwrap_or(true) { best_ko = Some((i, ko_score)); }
        }
    }
    if let Some((idx, _)) = best_ko { return OppDecision::Move(idx); }

    if opp_team.iter().filter(|f| f.hp > 0).count() > 1 && player_max_threat >= opp.hp && effective_speed(player) > effective_speed(opp) {
        let mut best_sw: Option<(usize, i32)> = None;
        for (i, cand) in opp_team.iter().enumerate() {
            if i == e_idx || cand.hp <= cand.max_hp / 3 { continue; }
            let threat = player.moves.iter().filter(|m| !m.is_status).map(|m| calc_move_damage(m, player, cand, weather, false, 0.95).0).max().unwrap_or(55);
            if threat < cand.hp / 2 {
                let sc = cand.hp - threat;
                if best_sw.map(|(_, s)| sc > s).unwrap_or(true) { best_sw = Some((i, sc)); }
            }
        }
        if let Some((sw_i, _)) = best_sw { return OppDecision::Switch(sw_i); }
    }

    let crippled = matches!(opp.status, Status::Sleep(_) | Status::Freeze) || (opp.status == Status::Burn && opp.atk >= opp.spa);
    if opp_restores > 0 && ((opp.hp * 100 <= opp.max_hp * 40 && (opp.hp + 185).min(opp.max_hp) > player_max_threat) || (crippled && opp.hp * 100 <= opp.max_hp * 68)) {
        return OppDecision::FullRestore;
    }

    let opp_faster = effective_speed(opp) >= effective_speed(player);
    let (mut best_idx, mut best_score) = (0usize, -10_000i32);
    for (i, mv) in opp.moves.iter().enumerate() {
        if mv.pp <= 0 { continue; }
        let mut score = -50i32;
        if mv.is_status {
            if mv.healing > 0 && opp.hp * 100 <= opp.max_hp * 55 && (opp.hp + opp.max_hp / 2).min(opp.max_hp) > player_max_threat {
                score = 220;
            } else if mv.target_self && !mv.stat_changes.is_empty() {
                let raises_offense = mv.stat_changes.iter().any(|(s, d)| *d > 0 && matches!(s.as_str(), "attack" | "special-attack" | "speed"));
                if raises_offense && opp.stages.iter().sum::<i32>() < 4 && opp.hp > (player_max_threat * 3 / 2) { score = 175; }
            } else if !mv.target_self && player.status == Status::None && player.hp * 100 > player.max_hp * 40 {
                score = match mv.ailment.as_str() {
                    "sleep" => 185, "burn" if player.atk >= player.spa => 170,
                    "paralysis" if !opp_faster => 170, "poison" if player.max_hp >= 220 => 140, _ => -50,
                };
            }
        } else {
            let (dmg, eff, ab) = calc_move_damage(mv, opp, player, weather, false, 0.93);
            if ab.is_some() || eff == 0.0 { score = -5000; }
            else {
                score = (dmg as f32 * (mv.accuracy as f32 / 100.0)) as i32;
                if dmg * 2 >= player.hp { score += 55; }
                if mv.drain > 0 && opp.hp < opp.max_hp { score += (dmg * mv.drain / 145).min(55); }
                if mv.drain < 0 && (dmg * (-mv.drain) / 100) >= opp.hp { score -= 90; }
                if mv.name.eq_ignore_ascii_case("Outrage") && dmg < player.hp { score -= 25; }
                if mv.priority > 0 && !opp_faster && opp.hp <= player_max_threat { score += 65; }
                if mv.charge_turn || mv.recharge_turn { score -= 65; }
            }
        }
        if score > best_score { best_score = score; best_idx = i; }
    }
    OppDecision::Move(best_idx)
}

fn format_stages(stages: &[i32; 5]) -> String {
    let labels = ["ATK", "DEF", "SPA", "SPD", "SPE"];
    let mut parts = Vec::new();
    for (i, &s) in stages.iter().enumerate() {
        if s > 0 { parts.push(format!("{}+{}", labels[i], s)); }
        else if s < 0 { parts.push(format!("{}{}", labels[i], s)); }
    }
    parts.join(" ")
}

fn build_battle_telemetry(player: &Fighter, enemy: &Fighter, pose: &StagePose, tel_cw: usize) -> Vec<PaneRow> {
    let mut rows: Vec<PaneRow> = Vec::new();
    let (sp_p, sp_e) = (effective_speed(player), effective_speed(enemy));
    let pc = type_rgb(player.types.first().map(|s| s.as_str()).unwrap_or("cyan"));
    let ec = type_rgb(enemy.types.first().map(|s| s.as_str()).unwrap_or("magenta"));
    let p_short: String = player.name.chars().take(11).collect();
    let e_short: String = enemy.name.chars().take(11).collect();

    rows.push(PaneRow::Text(center_str("LIVE BATTLE TELEMETRY", tel_cw).truecolor(80, 240, 255).bold().to_string()));
    rows.push(PaneRow::Sep);
    rows.push(PaneRow::Text(pad_right("SPEED TELEMETRY", tel_cw).truecolor(255, 215, 70).bold().to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("YOU {:<11} {:>3} SPE", p_short, sp_p), tel_cw).truecolor(pc.0, pc.1, pc.2).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("OPP {:<11} {:>3} SPE", e_short, sp_e), tel_cw).truecolor(ec.0, ec.1, ec.2).to_string()));
    let sp_verdict = if sp_p > sp_e { format!("YOU MOVE FIRST (+{} SPE)", sp_p - sp_e) }
        else if sp_e > sp_p { format!("OPP MOVES FIRST (+{} SPE)", sp_e - sp_p) }
        else { "EXACT SPEED TIE (50/50)".into() };
    let sp_col = if sp_p >= sp_e { (90, 235, 115) } else { (255, 115, 95) };
    rows.push(PaneRow::Text(pad_right(&sp_verdict, tel_cw).truecolor(sp_col.0, sp_col.1, sp_col.2).bold().to_string()));
    rows.push(PaneRow::Sep);

    rows.push(PaneRow::Text(pad_right("FIELD & MODIFIERS", tel_cw).truecolor(255, 215, 70).bold().to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("Weather: {}", pose.weather.tag()), tel_cw).truecolor(130, 225, 255).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("BGM: {}", pose.track.name()), tel_cw).truecolor(190, 175, 240).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("YOU: {} {}", player.ability, player.item_summary()), tel_cw).truecolor(205, 215, 230).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("OPP: {} {}", enemy.ability, enemy.item_summary()), tel_cw).truecolor(205, 215, 230).to_string()));
    let (ps, es) = (format_stages(&player.stages), format_stages(&enemy.stages));
    if !ps.is_empty() { rows.push(PaneRow::Text(pad_right(&format!("YOU Stg: {}", ps), tel_cw).yellow().to_string())); }
    if !es.is_empty() { rows.push(PaneRow::Text(pad_right(&format!("OPP Stg: {}", es), tel_cw).yellow().to_string())); }
    rows.push(PaneRow::Sep);

    let (mv_indices, hdr_lbl): (Vec<usize>, &str) = if let Some((s, e)) = pose.hover_range {
        ((s..e.min(player.moves.len())).collect(), "HOVERED MOVE DAMAGE CALC")
    } else {
        let mut ranked_mv: Vec<(usize, i32)> = player.moves.iter().enumerate()
            .map(|(i, m)| (i, if m.is_status { -1 } else { calc_move_damage(m, player, enemy, pose.weather, false, 0.93).0 }))
            .collect();
        ranked_mv.sort_by(|a, b| b.1.cmp(&a.1));
        (ranked_mv.into_iter().take(4).map(|(i, _)| i).collect(), "PREDICTED MOVE DAMAGE %")
    };

    rows.push(PaneRow::Text(pad_right(hdr_lbl, tel_cw).truecolor(255, 215, 70).bold().to_string()));
    for idx in mv_indices {
        let Some(mv) = player.moves.get(idx) else { continue; };
        let is_sel = pose.hover_idx == Some(idx);
        let pfx = if is_sel { "▸" } else { " " };
        let mc = type_rgb(&mv.mtype);
        let mshort: String = mv.name.chars().take(12).collect();
        let line = if mv.is_status {
            format!("{}{:<12} STATUS ({}%)", pfx, mshort, mv.accuracy)
        } else {
            let (dmin, eff, ab) = calc_move_damage(mv, player, enemy, pose.weather, false, 0.85);
            let (dmax, _, _) = calc_move_damage(mv, player, enemy, pose.weather, false, 1.00);
            if let Some(abn) = ab {
                format!("{}{:<12} BLOCK({})", pfx, mshort, abn.chars().take(5).collect::<String>())
            } else if eff == 0.0 {
                format!("{}{:<12} IMMUNE 0%", pfx, mshort)
            } else {
                let p1 = (dmin as f32 / enemy.max_hp.max(1) as f32 * 100.0).round() as i32;
                let p2 = (dmax as f32 / enemy.max_hp.max(1) as f32 * 100.0).round() as i32;
                let et = if eff >= 3.9 { "4x" } else if eff >= 1.9 { "2x" } else if eff <= 0.51 { ".5" } else { "1x" };
                format!("{}{:<12} {:>2}-{:>3}%[{}]", pfx, mshort, p1.min(999), p2.min(999), et)
            }
        };
        let styled = if is_sel { pad_right(&line, tel_cw).truecolor(255, 240, 130).bold().to_string() }
            else { pad_right(&line, tel_cw).truecolor(mc.0, mc.1, mc.2).to_string() };
        rows.push(PaneRow::Text(styled));
    }

    if let Some(sel_i) = pose.hover_idx {
        if let Some(mv) = player.moves.get(sel_i) {
            rows.push(PaneRow::Sep);
            rows.push(PaneRow::Text(pad_right(&format!("FOCUS: {}", mv.name), tel_cw).truecolor(80, 240, 255).bold().to_string()));
            if !mv.is_status {
                let (dmin, eff, ab) = calc_move_damage(mv, player, enemy, pose.weather, false, 0.85);
                let (dmax, _, _) = calc_move_damage(mv, player, enemy, pose.weather, false, 1.00);
                let ko = if ab.is_some() || eff == 0.0 { "NO DAMAGE" }
                    else if dmin >= enemy.hp { "GUARANTEED KO!" }
                    else if dmax >= enemy.hp { "POSSIBLE KO" }
                    else if dmin * 2 >= enemy.hp { "2HKO RANGE" }
                    else { "3HKO+ CHIP" };
                rows.push(PaneRow::Text(pad_right(&format!("Range: {}-{} HP ({})", dmin, dmax, ko), tel_cw).truecolor(240, 245, 255).to_string()));
                let prio_s = if mv.priority != 0 { format!(" | Prio {:+}", mv.priority) } else { String::new() };
                rows.push(PaneRow::Text(pad_right(&format!("Acc: {}% | PP {}/{}{}", mv.accuracy, mv.pp, mv.max_pp, prio_s), tel_cw).dimmed().to_string()));
            } else {
                for l in wrap_text(&mv.desc, tel_cw).into_iter().take(2) {
                    rows.push(PaneRow::Text(pad_right(&l, tel_cw).dimmed().to_string()));
                }
            }
        }
    } else {
        rows.push(PaneRow::Sep);
        rows.push(PaneRow::Text(pad_right("OPP MAX THREAT TO YOU", tel_cw).truecolor(255, 115, 95).bold().to_string()));
        let mut worst: Option<(i32, i32, String)> = None;
        for mv in &enemy.moves {
            if mv.is_status || mv.pp <= 0 { continue; }
            let (dmin, eff, ab) = calc_move_damage(mv, enemy, player, pose.weather, false, 0.85);
            let (dmax, _, _) = calc_move_damage(mv, enemy, player, pose.weather, false, 1.00);
            if ab.is_none() && eff > 0.0 && worst.as_ref().map(|(_, dm, _)| dmax > *dm).unwrap_or(true) {
                worst = Some((dmin, dmax, mv.name.clone()));
            }
        }
        if let Some((d1, d2, mnm)) = worst {
            let p1 = (d1 as f32 / player.max_hp.max(1) as f32 * 100.0).round() as i32;
            let p2 = (d2 as f32 / player.max_hp.max(1) as f32 * 100.0).round() as i32;
            let mshort: String = mnm.chars().take(12).collect();
            rows.push(PaneRow::Text(pad_right(&format!("{:<12} {:>2}-{:>3}% HP", mshort, p1.min(999), p2.min(999)), tel_cw).truecolor(255, 130, 110).to_string()));
        }
    }
    rows
}

fn draw_stage(player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize), pose: &StagePose) {
    let (tw, th) = term_dims();
    let (_, left_in, cw, tel_in, tel_cw, margin, show_tel, is_micro, is_wide, is_big) = stage_box_metrics(tw, th);
    let gold = (255, 215, 70);
    let pc = type_rgb(player.types.first().map(|s| s.as_str()).unwrap_or("cyan"));
    let ec = type_rgb(enemy.types.first().map(|s| s.as_str()).unwrap_or("magenta"));
    let bv = "│".truecolor(gold.0, gold.1, gold.2).to_string();

    let mut left_rows: Vec<PaneRow> = Vec::new();
    let mode_lbl = if !pose.header_override.is_empty() {
        if is_wide { format!("{}  |  WEATHER: {}", pose.header_override, pose.weather.tag()) } else { pose.header_override.to_string() }
    } else if is_micro {
        format!("S:{}", pose.streak)
    } else if is_wide {
        format!("{}  |  WEATHER: {}", if pose.ranked { format!("GRANDMASTER RANKED | STREAK: {}", pose.streak) } else { "GRANDMASTER CUSTOM".into() }, pose.weather.tag())
    } else if pose.ranked {
        format!("RANKED | STREAK: {}", pose.streak)
    } else {
        "CUSTOM BATTLE".into()
    };
    let bgm_lbl = if pose.muted { "[M]OFF" } else { "[M]ON" };
    let top_strip = if mode_lbl.len() + bgm_lbl.len() + 2 <= cw {
        format!("{}{}{}", mode_lbl, " ".repeat(cw - mode_lbl.len() - bgm_lbl.len()), bgm_lbl)
    } else { pad_right(&mode_lbl, cw) };
    left_rows.push(PaneRow::Text(top_strip.truecolor(130, 225, 255).bold().to_string()));
    left_rows.push(PaneRow::Sep);

    let (p_it, e_it) = (player.item_summary(), enemy.item_summary());
    if is_wide {
        let side_w = (cw.saturating_sub(4)) / 2;
        let mid_sp = cw.saturating_sub(side_w * 2);
        let p_title = fmt_hud_line(&format!("YOU [{}/{}] ", counts.0, counts.1), &player.name, player.height_m, player.status, &format!("({}) {}", player.ability, p_it), side_w);
        let e_title = fmt_hud_line(&format!("OPP [{}/{}] ", counts.2, counts.3), &enemy.name, enemy.height_m, enemy.status, &format!("({}) {}", enemy.ability, e_it), side_w);
        left_rows.push(PaneRow::Text(format!("{}{}{}", p_title.truecolor(pc.0, pc.1, pc.2).bold(), " ".repeat(mid_sp), e_title.truecolor(ec.0, ec.1, ec.2).bold())));

        let (p_hp_s, e_hp_s) = (format!("{}/{}", player.hp, player.max_hp), format!("{}/{}", enemy.hp, enemy.max_hp));
        let hp_w = (if is_big { 22 } else { 15 }).min(side_w.saturating_sub(6 + p_hp_s.len().max(e_hp_s.len())).max(6));
        let (p_bar, e_bar) = (format!("HP {} {}", hp_bar(player.hp, player.max_hp, hp_w), p_hp_s), format!("HP {} {}", hp_bar(enemy.hp, enemy.max_hp, hp_w), e_hp_s));
        let (p_base, e_base) = (6 + hp_w + p_hp_s.len(), 6 + hp_w + e_hp_s.len());
        let p_st_cut: String = format_stages(&player.stages).chars().take(side_w.saturating_sub(p_base + 2)).collect();
        let e_st_cut: String = format_stages(&enemy.stages).chars().take(side_w.saturating_sub(e_base + 2)).collect();
        let (p_sub, p_vis) = if p_st_cut.is_empty() { (p_bar, p_base) } else { let n = p_st_cut.chars().count(); (format!("{}  {}", p_bar, p_st_cut.yellow()), p_base + 2 + n) };
        let (e_sub, e_vis) = if e_st_cut.is_empty() { (e_bar, e_base) } else { let n = e_st_cut.chars().count(); (format!("{}  {}", e_bar, e_st_cut.yellow()), e_base + 2 + n) };
        left_rows.push(PaneRow::Text(format!("{}{}{}{}{}", p_sub, " ".repeat(side_w.saturating_sub(p_vis)), " ".repeat(mid_sp), e_sub, " ".repeat(side_w.saturating_sub(e_vis)))));
    } else {
        let e_hp_s = format!("{}/{}", enemy.hp, enemy.max_hp);
        let hp_w = (if is_micro { 4 } else if cw >= 48 { 14 } else { 8 }).min(cw.saturating_sub(6 + e_hp_s.len()).max(3));
        let e_head = fmt_hud_line(&format!("OPP [{}/{}] ", counts.2, counts.3), &enemy.name, enemy.height_m, enemy.status, &e_it, cw);
        let e_base = 6 + hp_w + e_hp_s.len();
        let e_st: String = format_stages(&enemy.stages).chars().take(cw.saturating_sub(e_base + 2)).collect();
        let e_bar = format!("HP {} {}", hp_bar(enemy.hp, enemy.max_hp, hp_w), e_hp_s);
        let (e_sub, e_vis) = if e_st.is_empty() { (e_bar, e_base) } else { let n = e_st.chars().count(); (format!("{}  {}", e_bar, e_st.yellow()), e_base + 2 + n) };
        left_rows.push(PaneRow::Text(e_head.truecolor(ec.0, ec.1, ec.2).bold().to_string()));
        left_rows.push(PaneRow::Text(format!("{}{}", e_sub, " ".repeat(cw.saturating_sub(e_vis)))));
    }

    let msg_rows = wrap_text(pose.msg, cw).len().min(2) + if pose.sub_msg.is_empty() { 0 } else { wrap_text(pose.sub_msg, cw).len().min(2) };
    let log_limit = if is_micro { 1 } else if is_big { 4 } else if th >= 32 { 3 } else if th >= 25 { 2 } else { 1 };
    let visible_logs: Vec<&String> = pose.log_lines.iter().rev().take(log_limit).rev().collect();
    let log_rows: usize = visible_logs.iter().map(|l| wrap_text(l, cw).len().min(2)).sum();
    let hud_extra = if is_wide { 8 } else { 10 };
    let fixed_overhead = hud_extra + msg_rows + pose.fx_lines.len().max(1)
        + if log_rows > 0 { log_rows + 1 } else { 0 }
        + if !pose.menu_lines.is_empty() { pose.menu_lines.len() + 1 } else { 0 };
    let avail_arena = th.saturating_sub(fixed_overhead);

    if avail_arena >= 3 && cw >= 16 {
        let cap_rows = if is_big { 24 } else if is_wide { 18 } else if is_micro { 6 } else { 12 };
        let max_sp_rows = avail_arena.clamp(3, cap_rows);
        let max_px_h = (max_sp_rows * 2) as f32;
        let max_upscale = if is_big { 2.4f32 } else if is_wide { 1.75 } else if is_micro { 0.85 } else { 1.15 };

        let (p_vis, e_vis) = (visual_scale(player.height_m), visual_scale(enemy.height_m));
        let ref_vis = p_vis.max(e_vis).max(0.95);
        let (p_frac, e_frac) = ((p_vis / ref_vis).clamp(0.45, 1.0), (e_vis / ref_vis).clamp(0.45, 1.0));
        let (p_want_w, e_want_w) = ((max_px_h * p_frac * player.raw_aspect()).max(6.0), (max_px_h * e_frac * enemy.raw_aspect()).max(6.0));
        let (usable_w, total_want) = (cw.saturating_sub(3).max(12) as f32, (p_want_w + e_want_w).max(1.0));
        let (p_max_w, e_max_w) = if total_want <= usable_w {
            (p_want_w.ceil() as u32, e_want_w.ceil() as u32)
        } else {
            let r = usable_w / total_want;
            ((p_want_w * r).floor().max(6.0) as u32, (e_want_w * r).floor().max(6.0) as u32)
        };
        player.ensure_frames(p_max_w, ((max_px_h * p_frac).round() as u32).clamp(4, max_sp_rows as u32 * 2), max_upscale);
        enemy.ensure_frames(e_max_w, ((max_px_h * e_frac).round() as u32).clamp(4, max_sp_rows as u32 * 2), max_upscale);

        let p_frame_idx = pose.anim_tick % player.cached_frames.len().max(1);
        let e_frame_idx = (pose.anim_tick + 2) % enemy.cached_frames.len().max(1);
        let p_idle_bob = usize::from(player.cached_frames.len() == 1 && (pose.anim_tick / 5) % 2 == 1);
        let e_idle_bob = usize::from(enemy.cached_frames.len() == 1 && ((pose.anim_tick + 2) / 5) % 2 == 1);

        let (pw, ew) = (player.cached_w, enemy.cached_w);
        let p_lines: &[String] = if pose.hide_p { &[] } else { &player.cached_frames[p_frame_idx] };
        let e_lines: &[String] = if pose.hide_e { &[] } else { &enemy.cached_frames[e_frame_idx] };
        let (p_show_len, e_show_len) = (p_lines.len().min(max_sp_rows), e_lines.len().min(max_sp_rows));
        let arena_h = p_show_len.max(e_show_len).max(3).min(max_sp_rows);

        let avail = cw.saturating_sub(pw + ew);
        let base_pad = (avail / 6).min(if is_wide { 8 } else { 4 });
        let p_lp = ((base_pad as isize + pose.p_shift).clamp(0, avail as isize)) as usize;
        let e_rp = ((base_pad as isize - pose.e_shift).clamp(0, avail.saturating_sub(p_lp) as isize)) as usize;
        let mid_gap = avail.saturating_sub(p_lp + e_rp);

        for r in 0..arena_h {
            let p_top = arena_h.saturating_sub(p_show_len).saturating_sub(pose.p_hop + p_idle_bob) + pose.p_drop;
            let e_top = arena_h.saturating_sub(e_show_len).saturating_sub(pose.e_hop + e_idle_bob) + pose.e_drop;
            let l_out = r.checked_sub(p_top).filter(|&i| i < p_show_len).map(|i| p_lines[i].clone()).unwrap_or_else(|| " ".repeat(pw));
            let r_out = r.checked_sub(e_top).filter(|&i| i < e_show_len).map(|i| e_lines[i].clone()).unwrap_or_else(|| " ".repeat(ew));
            left_rows.push(PaneRow::Text(format!("{}{}{}{}{}", " ".repeat(p_lp), l_out, " ".repeat(mid_gap), r_out, " ".repeat(e_rp))));
        }
        let p_plat = if pose.hide_p { " ".repeat(pw) } else { "═".repeat(pw).truecolor(pc.0 / 2, pc.1 / 2, pc.2 / 2).to_string() };
        let e_plat = if pose.hide_e { " ".repeat(ew) } else { "═".repeat(ew).truecolor(ec.0 / 2, ec.1 / 2, ec.2 / 2).to_string() };
        left_rows.push(PaneRow::Text(format!("{}{}{}{}{}", " ".repeat(p_lp), p_plat, " ".repeat(mid_gap), e_plat, " ".repeat(e_rp))));
    }

    if !pose.fx_lines.is_empty() {
        for fx in pose.fx_lines {
            left_rows.push(PaneRow::Text(pad_right(fx, cw).truecolor(pose.fx_col.0, pose.fx_col.1, pose.fx_col.2).bold().to_string()));
        }
    } else {
        left_rows.push(PaneRow::Text(" ".repeat(cw)));
    }

    if !is_wide {
        let p_hp_s = format!("{}/{}", player.hp, player.max_hp);
        let hp_w = (if is_micro { 4 } else if cw >= 48 { 14 } else { 8 }).min(cw.saturating_sub(6 + p_hp_s.len()).max(3));
        let p_head = fmt_hud_line(&format!("YOU [{}/{}] ", counts.0, counts.1), &player.name, player.height_m, player.status, &format!("({}) {}", player.ability, p_it), cw);
        let p_base = 6 + hp_w + p_hp_s.len();
        let p_st: String = format_stages(&player.stages).chars().take(cw.saturating_sub(p_base + 2)).collect();
        let p_bar = format!("HP {} {}", hp_bar(player.hp, player.max_hp, hp_w), p_hp_s);
        let (p_sub, p_vis) = if p_st.is_empty() { (p_bar, p_base) } else { let n = p_st.chars().count(); (format!("{}  {}", p_bar, p_st.yellow()), p_base + 2 + n) };
        left_rows.push(PaneRow::Text(p_head.truecolor(pc.0, pc.1, pc.2).bold().to_string()));
        left_rows.push(PaneRow::Text(format!("{}{}", p_sub, " ".repeat(cw.saturating_sub(p_vis)))));
    }

    left_rows.push(PaneRow::Sep);
    for line in wrap_text(pose.msg, cw).into_iter().take(2) { left_rows.push(PaneRow::Text(pad_right(&line, cw).truecolor(242, 246, 255).bold().to_string())); }
    if !pose.sub_msg.is_empty() {
        for line in wrap_text(pose.sub_msg, cw).into_iter().take(2) { left_rows.push(PaneRow::Text(pad_right(&line, cw).truecolor(170, 195, 225).to_string())); }
    }
    if !visible_logs.is_empty() {
        left_rows.push(PaneRow::Sep);
        for lg in visible_logs {
            for line in wrap_text(lg, cw).into_iter().take(2) { left_rows.push(PaneRow::Text(pad_right(&line, cw).truecolor(185, 202, 220).to_string())); }
        }
    }
    let menu_insert_pos = left_rows.len();
    if !pose.menu_lines.is_empty() {
        left_rows.push(PaneRow::Sep);
        for ml in pose.menu_lines { left_rows.push(PaneRow::Text(ml.clone())); }
    }

    let mut buf = String::with_capacity(22528);
    buf.push_str("\x1b[?2026h\x1b[H");
    if show_tel {
        let mut right_rows = build_battle_telemetry(player, enemy, pose, tel_cw);
        let total_rows = left_rows.len().max(right_rows.len());
        while left_rows.len() < total_rows { left_rows.insert(menu_insert_pos, PaneRow::Text(" ".repeat(cw))); }
        while right_rows.len() < total_rows { right_rows.push(PaneRow::Text(" ".repeat(tel_cw))); }

        let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, top));
        for i in 0..total_rows {
            match (&left_rows[i], &right_rows[i]) {
                (PaneRow::Sep, PaneRow::Sep) => buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┼{}┤", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2))),
                (PaneRow::Sep, PaneRow::Text(r)) => buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2), r, bv)),
                (PaneRow::Text(l), PaneRow::Sep) => buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, l, format!("├{}┤", "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2))),
                (PaneRow::Text(l), PaneRow::Text(r)) => buf.push_str(&format!("{}{} {} {} {} {}\x1b[K\r\n", margin, bv, l, bv, r, bv)),
            }
        }
        buf.push_str(&format!("{}{}\x1b[K\r\n\x1b[J\x1b[?2026l", margin, format!("╰{}┴{}╯", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2)));
    } else {
        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("╭{}╮", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2)));
        for row in &left_rows {
            match row {
                PaneRow::Sep => buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2))),
                PaneRow::Text(l) => buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, l, bv)),
            }
        }
        buf.push_str(&format!("{}{}\x1b[K\r\n\x1b[J\x1b[?2026l", margin, format!("╰{}╯", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2)));
    }
    let mut out = io::stdout();
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

fn wait_key_animated(
    player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize),
    msg: &str, sub_msg: &str, log_lines: &[String], menu_lines: &[String],
    bgm: &BgmPlayer, ranked: bool, streak: u32, weather: Weather,
    header_override: &str, hover_range: Option<(usize, usize)>, hover_idx: Option<usize>,
    allow_enter: bool, anim_start: Instant,
) -> Option<KeyCode> {
    let (mut last_tick, mut force_draw) = (usize::MAX, true);
    loop {
        let cur_tick = anim_tick(anim_start);
        if force_draw || cur_tick != last_tick {
            let pose = StagePose {
                msg, sub_msg, log_lines, menu_lines, anim_tick: cur_tick,
                muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather,
                header_override, hover_range, hover_idx, ..Default::default()
            };
            draw_stage(player, enemy, counts, &pose);
            last_tick = cur_tick;
            force_draw = false;
        }
        if event::poll(Duration::from_millis(20)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) { return None; }
                        if matches!(k.code, KeyCode::Char('m') | KeyCode::Char('M')) { bgm.toggle_mute(); force_draw = true; continue; }
                        if !allow_enter && matches!(k.code, KeyCode::Enter) { continue; }
                        return Some(k.code);
                    }
                    Event::Resize(_, _) => { force_draw = true; }
                    _ => {}
                }
            }
        }
    }
}

fn build_attack_fx(mtype: &str, is_status: bool, p_attacking: bool, step: usize, width: usize) -> Vec<String> {
    let w = width.clamp(16, 146);
    if is_status {
        let frames = [("  *     +     *  ", "    +   @   +    "), ("    +   @   +    ", "  *  ◈  ★  ◈  *  "), ("*  ◈  ★  ◈  ★  *", "  +   *   @   +  "), ("    ◈   ★   ◈    ", "      *   *      "), ("      +   +      ", "        ★        ")];
        let (a, b) = frames[step % frames.len()];
        return vec![center_str(a, w), center_str(b, w)];
    }
    let (top, mid, bot, impact) = match mtype.to_lowercase().as_str() {
        "fire" => ("*▲*▲*", "▲▲***▲▲▲***", "*▲*▲*", "✦ ══ BLAZE IMPACT! ══ ✦"),
        "water" => ("~≈~≈~", "≈≈~~~≈≈≈~~~", "~≈~≈~", "✦ ══ HYDRO SURGE! ══ ✦"),
        "electric" => ("/\\/\\*", "»»/\\/\\/\\««", "*\\/\\/", "✦ ══ THUNDER STRIKE! ══ ✦"),
        "grass" => ("*///*", "///****///", "*///*", "✦ ══ RAZOR SLASH! ══ ✦"),
        "ice" => ("*♦*♦*", "♦♦**♦♦♦**♦♦", "*♦*♦*", "✦ ══ FROST SHATTER! ══ ✦"),
        "poison" => ("°o°o°", "●○●○○●○●", "°o°o°", "✦ ══ TOXIC BURST! ══ ✦"),
        "ground" | "rock" => ("▲▓▲▓▲", "▓▓▓▲▲▲▓▓▓", "▲▓▲▓▲", "✦ ══ QUAKE CRUSH! ══ ✦"),
        "ghost" | "dark" | "psychic" => ("◎░◎░◎", "░◎◉◎◉◎◉◎░", "◎░◎░◎", "✦ ══ PSYCHIC WAVE! ══ ✦"),
        "dragon" | "fairy" => ("★✦★✦★", "══★✦★✦★══", "★✦★✦★", "✦ ══ MYTHIC BURST! ══ ✦"),
        "fighting" | "steel" => ("»✖»✖»", "»»»✖✖✖»»»", "»✖»✖»", "✦ ══ HEAVY IMPACT! ══ ✦"),
        _ => ("»*»*»", "»»»✦✦✦»»»", "»*»*»", "✦ ══ DIRECT HIT! ══ ✦"),
    };
    if step >= 5 { return vec![center_str("✦   *   ★   *   ✦", w), center_str(impact, w)]; }
    let travel = w.saturating_sub(14);
    let pos = if p_attacking { ((step as f32 / 4.0) * travel as f32).round() as usize } else { ((1.0 - step as f32 / 4.0) * travel as f32).round() as usize };
    let pad = " ".repeat(pos);
    vec![format!("{} {}", pad, top), format!("{}{}", pad, mid), format!("{} {}", pad, bot)]
}

fn animate_attack(player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize), mv: &BattleMove, attacker_name: &str, p_attacking: bool, bgm: &BgmPlayer, ranked: bool, streak: u32, weather: Weather, hdr: &str, anim_start: Instant) {
    let (tw, th) = term_dims();
    let (_, _, cw, _, _, _, _, _, _, _) = stage_box_metrics(tw, th);
    let col = type_rgb(&mv.mtype);
    let cat = if mv.is_status { "Status" } else if mv.is_physical { "Phys" } else { "Spec" };
    let msg = format!("[{}] {} used {}! ({}/{} {}BP)", if p_attacking { "YOU" } else { "OPPONENT" }, attacker_name, mv.name, mv.mtype, cat, mv.power);
    let sub = format!("Effect: {}", mv.desc);

    draw_stage(player, enemy, counts, &StagePose { msg: &msg, sub_msg: &sub, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
    thread::sleep(Duration::from_millis(240));
    for step in 0..6 {
        let fx = build_attack_fx(&mv.mtype, mv.is_status, p_attacking, step, cw);
        let p_shift = if p_attacking && !mv.is_status { if step == 1 || step == 2 { 4 } else { 1 } } else { 0 };
        let e_shift = if !p_attacking && !mv.is_status { if step == 1 || step == 2 { -4 } else { -1 } } else { 0 };
        draw_stage(player, enemy, counts, &StagePose {
            fx_lines: &fx, fx_col: col, msg: &msg, sub_msg: &sub, p_shift, e_shift,
            p_hop: usize::from(p_attacking && mv.is_status && step % 2 == 1),
            e_hop: usize::from(!p_attacking && mv.is_status && step % 2 == 1),
            anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default()
        });
        thread::sleep(Duration::from_millis(if step == 5 { 340 } else { 155 }));
    }
    drain_events();
}

fn animate_damage(player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize), target_is_enemy: bool, dmg: i32, msg: &str, sub: &str, bgm: &BgmPlayer, ranked: bool, streak: u32, weather: Weather, hdr: &str, anim_start: Instant) {
    let (tw, th) = term_dims();
    let (_, _, cw, _, _, _, _, _, _, _) = stage_box_metrics(tw, th);
    let fx = vec![center_str(&format!("✖  -{} HP!  ✖", dmg), cw)];
    for blink in 0..4 {
        let (hide, shake) = (blink % 2 == 0, if blink % 2 == 0 { 2isize } else { -2 });
        draw_stage(player, enemy, counts, &StagePose {
            fx_lines: &fx, fx_col: (255, 95, 95), msg, sub_msg: sub,
            hide_p: !target_is_enemy && hide, hide_e: target_is_enemy && hide,
            p_shift: if !target_is_enemy { shake } else { 0 }, e_shift: if target_is_enemy { shake } else { 0 },
            anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default()
        });
        thread::sleep(Duration::from_millis(120));
    }
    let start_hp = if target_is_enemy { enemy.hp } else { player.hp };
    let end_hp = (start_hp - dmg).max(0);
    for s in 1..=10 {
        let cur = start_hp - ((start_hp - end_hp) * s / 10);
        if target_is_enemy { enemy.hp = cur; } else { player.hp = cur; }
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (255, 95, 95), msg, sub_msg: sub, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        thread::sleep(Duration::from_millis(65));
    }
    if target_is_enemy { enemy.hp = end_hp; } else { player.hp = end_hp; }
    thread::sleep(Duration::from_millis(950));
    drain_events();
}

fn animate_ko(player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize), enemy_ko: bool, bgm: &BgmPlayer, ranked: bool, streak: u32, weather: Weather, hdr: &str, anim_start: Instant) {
    let (tw, th) = term_dims();
    let (_, _, cw, _, _, _, _, _, _, _) = stage_box_metrics(tw, th);
    let (fid, fslug, fname, fcry) = if enemy_ko {
        (enemy.id, enemy.raw_slug.clone(), enemy.name.clone(), enemy.data["cry_url"].as_str().unwrap_or("").to_string())
    } else {
        (player.id, player.raw_slug.clone(), player.name.clone(), player.data["cry_url"].as_str().unwrap_or("").to_string())
    };
    let cry = if !bgm.is_muted() { spawn_play_cry(fid, fslug, fcry) } else { None };
    let (msg, fx) = (format!("{} fainted!", fname), vec![center_str("✖  KNOCKOUT!  ✖", cw)]);
    for step in 1..=5 {
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (255, 80, 80), msg: &msg, p_drop: if !enemy_ko { step } else { 0 }, e_drop: if enemy_ko { step } else { 0 }, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        thread::sleep(Duration::from_millis(150));
    }
    draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (255, 80, 80), msg: &msg, hide_p: !enemy_ko, hide_e: enemy_ko, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
    if let Some(h) = cry { let _ = h.join(); }
    thread::sleep(Duration::from_millis(850));
    drain_events();
}

fn animate_pokeball(player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize), caught: bool, bgm: &BgmPlayer, ranked: bool, streak: u32, weather: Weather, hdr: &str, anim_start: Instant) {
    let (tw, th) = term_dims();
    let (_, _, cw, _, _, _, _, _, _, _) = stage_box_metrics(tw, th);
    let frames = [("●   (throwing Ultra Ball...)", (255, 220, 70)), ("        ●", (255, 220, 70)), ("                ●", (255, 220, 70)), ("        (o)  *wiggle left*", (255, 215, 70)), ("        (o)  *wiggle right*", (255, 215, 70)), ("        (o)  *wiggle left*", (255, 215, 70))];
    for (i, (fx, col)) in frames.iter().enumerate() {
        let lines = vec![center_str(fx, cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &lines, fx_col: *col, msg: "You threw an Ultra Ball!", hide_e: i >= 3, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        thread::sleep(Duration::from_millis(if i < 3 { 210 } else { 480 }));
    }
    let (fx, col, msg) = if caught { (vec![center_str("✦ ★ GOTCHA! CAPTURED! ★ ✦", cw)], (90, 235, 115), format!("{} was caught and added to your PC Box!", enemy.name)) } else { (vec![center_str("! IT BROKE FREE !", cw)], (255, 110, 90), format!("Oh no! {} broke free from the Ultra Ball!", enemy.name)) };
    draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: col, msg: &msg, hide_e: caught, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
    thread::sleep(Duration::from_millis(1250));
    drain_events();
}

fn animate_victory(player: &mut Fighter, enemy: &mut Fighter, counts: (usize, usize, usize, usize), player_won: bool, stats: &MatchStats, bgm: &BgmPlayer, ranked: bool, new_streak: u32, best_streak: u32, weather: Weather, hdr: &str, custom_footer: Option<&str>, anim_start: Instant) {
    let (was_muted, track) = (bgm.is_muted(), bgm.track());
    bgm.stop();
    if player_won { play_victory_fanfare(was_muted); }
    let (wid, wslug, wcry, wtype) = if player_won {
        (player.id, player.raw_slug.clone(), player.data["cry_url"].as_str().unwrap_or("").to_string(), player.types.first().cloned().unwrap_or_else(|| "gold".into()))
    } else {
        (enemy.id, enemy.raw_slug.clone(), enemy.data["cry_url"].as_str().unwrap_or("").to_string(), enemy.types.first().cloned().unwrap_or_else(|| "gold".into()))
    };
    let cry = if !was_muted { spawn_play_cry(wid, wslug, wcry) } else { None };
    let wc = type_rgb(&wtype);
    let title = if player_won { format!("CHAMPION VICTORY! {} defeated {}!", player.name, enemy.name) } else { format!("DEFEAT! OPPONENT's {} knocked out your team.", enemy.name) };
    let fireworks = [("  ★   ✦   *   ★   ✦   *   ★  ", "    *  ★  CHAMPION!  ★  *    "), ("   ✦   *   ★   ✦   *   ★   ✦ ", "  ✦  *  ★  VICTORY!  ★  *  ✦ "), ("  *   ★   ✦   *   ★   ✦   *  ", "   ★  ✦  *  WINNER!  *  ✦  ★ "), ("   ★   ✦   *   ★   ✦   *   ★ ", "  *  ★  ✦  CHAMPION!  ✦  ★  *")];

    drain_events();
    let (v_start, mut last_tick) = (Instant::now(), usize::MAX);
    loop {
        let cur_tick = anim_tick(anim_start);
        if cur_tick != last_tick {
            let frame_i = (v_start.elapsed().as_millis() / 340) as usize;
            let (tw, th) = term_dims();
            let (_, _, cw, _, _, _, _, _, _, _) = stage_box_metrics(tw, th);
            let streak_line = if let Some(cf) = custom_footer { cf.to_string() }
                else if ranked { format!("RANKED STREAK: {} (BEST: {}) | pokefact --dispstreak", new_streak, best_streak) }
                else { "Custom Battle Complete | Ranked: pokefact --battle <pokemon>".into() };
            let summary = vec![
                pad_right(&format!("Turns: {} | Damage: {} HP | Super: {} | Crits: {}", stats.turns, stats.total_dmg, stats.super_hits, stats.crits), cw).truecolor(255, 230, 120).bold().to_string(),
                pad_right(&streak_line, cw).truecolor(90, 235, 115).bold().to_string(),
                pad_right("Press any key to exit arena...", cw).dimmed().to_string(),
            ];
            let (f1, f2) = fireworks[frame_i % fireworks.len()];
            let fx = vec![center_str(f1, cw), center_str(f2, cw)];
            let hop = usize::from(frame_i % 2 == 0);
            draw_stage(player, enemy, counts, &StagePose {
                fx_lines: &fx, fx_col: if player_won { wc } else { (255, 95, 95) },
                msg: &title, menu_lines: &summary, hide_p: !player_won, hide_e: player_won,
                p_hop: if player_won { hop } else { 0 }, e_hop: if !player_won { hop } else { 0 },
                anim_tick: cur_tick, muted: was_muted, track, ranked, streak: new_streak, weather, header_override: hdr, ..Default::default()
            });
            last_tick = cur_tick;
        }
        if event::poll(Duration::from_millis(25)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() { if k.kind == KeyEventKind::Press && v_start.elapsed() >= Duration::from_millis(900) { break; } }
        }
    }
    if let Some(h) = cry { let _ = h.join(); }
}

fn apply_stat_changes(target: &mut Fighter, changes: &[(String, i32)]) -> String {
    let mut notes = Vec::new();
    for (sn, delta) in changes {
        let idx = match sn.as_str() { "attack" => Some(0), "defense" => Some(1), "special-attack" => Some(2), "special-defense" => Some(3), "speed" => Some(4), _ => None };
        if let Some(i) = idx {
            let before = target.stages[i];
            target.stages[i] = (target.stages[i] + delta).clamp(-6, 6);
            if target.stages[i] != before { notes.push(format!("{} {}{}", sn.replace('-', " ").capitalize(), if *delta > 0 { "+" } else { "" }, delta)); }
        }
    }
    notes.join(", ")
}

fn push_logs(recent: &mut Vec<String>, full: &mut Vec<String>, entry: String) {
    full.push(entry.clone());
    recent.push(entry);
    if recent.len() > 4 { recent.remove(0); }
}

fn resolve_turn_action(
    player: &mut Fighter, enemy: &mut Fighter, p_attacking: bool, move_idx: usize,
    counts: (usize, usize, usize, usize), weather: Weather, stats: &mut MatchStats,
    recent_log: &mut Vec<String>, full_log: &mut Vec<String>,
    bgm: &BgmPlayer, ranked: bool, streak: u32, hdr: &str, anim_start: Instant,
) {
    let side = if p_attacking { "YOU" } else { "OPPONENT" };
    let (tw, th) = term_dims();
    let (_, _, cw, _, _, _, _, _, _, _) = stage_box_metrics(tw, th);

    let recharge_msg = {
        let atk = if p_attacking { &mut *player } else { &mut *enemy };
        if atk.must_recharge { atk.must_recharge = false; Some(format!("[{}] {} must recharge this turn!", side, atk.name)) } else { None }
    };
    if let Some(msg) = recharge_msg {
        let fx = vec![center_str("... RECHARGING ...", cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (190, 195, 210), msg: &msg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, msg);
        thread::sleep(Duration::from_millis(1050));
        drain_events();
        return;
    }

    let r = rand_seed();
    let blocked = {
        let atk = if p_attacking { &mut *player } else { &mut *enemy };
        if atk.confused > 0 {
            atk.confused -= 1;
            if r % 3 == 0 {
                let sd = (atk.max_hp / 10).max(15);
                atk.hp = (atk.hp - sd).max(0);
                Some((format!("[{}] {} hurt itself in confusion (-{} HP)!", side, atk.name, sd), "✦ CONFUSED! ✦", (255, 190, 80)))
            } else { None }
        } else {
            match atk.status {
                Status::Sleep(rem) if rem > 1 => { atk.status = Status::Sleep(rem - 1); Some((format!("[{}] {} is fast asleep!", side, atk.name), "zZz... ASLEEP ...zZz", (140, 180, 255))) }
                Status::Sleep(_) => { atk.status = Status::None; None }
                Status::Freeze if r % 5 != 0 => Some((format!("[{}] {} is frozen solid!", side, atk.name), "* FROZEN SOLID *", (120, 230, 245))),
                Status::Freeze => { atk.status = Status::None; None }
                Status::Paralyze if r % 4 == 0 => Some((format!("[{}] {} is paralyzed and can't move!", side, atk.name), "✦ FULLY PARALYZED ✦", (255, 215, 45))),
                _ => None,
            }
        }
    };
    if let Some((msg, fx_t, col)) = blocked {
        let fx = vec![center_str(fx_t, cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: col, msg: &msg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, msg);
        thread::sleep(Duration::from_millis(1050));
        drain_events();
        return;
    }

    let mv_res = {
        let atk = if p_attacking { &mut *player } else { &mut *enemy };
        let Some(m) = atk.moves.get_mut(move_idx) else { return; };
        if m.charge_turn && atk.charging_move != Some(move_idx) {
            atk.charging_move = Some(move_idx);
            Err((format!("[{}] {} began charging {}!", side, atk.name, m.name), m.mtype.clone()))
        } else {
            atk.charging_move = None;
            if m.pp > 0 { m.pp -= 1; }
            if m.recharge_turn { atk.must_recharge = true; }
            Ok(m.clone())
        }
    };
    let mv = match mv_res {
        Ok(m) => m,
        Err((msg, ctype)) => {
            let fx = vec![center_str("✦ CHARGING ENERGY... ✦", cw)];
            draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: type_rgb(&ctype), msg: &msg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
            push_logs(recent_log, full_log, msg);
            thread::sleep(Duration::from_millis(1100));
            drain_events();
            return;
        }
    };

    let atk_name = if p_attacking { player.name.clone() } else { enemy.name.clone() };
    animate_attack(player, enemy, counts, &mv, &atk_name, p_attacking, bgm, ranked, streak, weather, hdr, anim_start);

    if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
        let msg = format!("[{}] {} used {} — but it missed!", side, atk_name, mv.name);
        let fx = vec![center_str("MISS!", cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (180, 185, 195), msg: &msg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, msg);
        thread::sleep(Duration::from_millis(1100));
        drain_events();
        return;
    }

    if mv.is_status {
        let msg = if mv.healing > 0 {
            let heal = {
                let atk = if p_attacking { &mut *player } else { &mut *enemy };
                let h = (atk.max_hp * mv.healing / 100).max(20);
                atk.hp = (atk.hp + h).min(atk.max_hp);
                h
            };
            format!("[{}] {} used {} -> +{} HP!", side, atk_name, mv.name, heal)
        } else if !mv.stat_changes.is_empty() {
            let note = if mv.target_self { apply_stat_changes(if p_attacking { &mut *player } else { &mut *enemy }, &mv.stat_changes) }
                else { apply_stat_changes(if p_attacking { &mut *enemy } else { &mut *player }, &mv.stat_changes) };
            if note.is_empty() { format!("[{}] {} used {} ({})!", side, atk_name, mv.name, mv.mtype) }
            else { format!("[{}] {} used {} ({})!", side, atk_name, mv.name, note) }
        } else {
            let def = if p_attacking { &mut *enemy } else { &mut *player };
            if def.status == Status::None {
                match mv.ailment.as_str() {
                    "burn" => { def.status = Status::Burn; format!("[{}] {} used {} -> {} burned!", side, atk_name, mv.name, def.name) }
                    "paralysis" => { def.status = Status::Paralyze; format!("[{}] {} used {} -> {} paralyzed!", side, atk_name, mv.name, def.name) }
                    "sleep" => { def.status = Status::Sleep(((r % 3) + 1) as u8); format!("[{}] {} used {} -> {} fell asleep!", side, atk_name, mv.name, def.name) }
                    "poison" => { def.status = Status::Poison(1); format!("[{}] {} used {} -> {} poisoned!", side, atk_name, mv.name, def.name) }
                    "freeze" => { def.status = Status::Freeze; format!("[{}] {} used {} -> {} frozen!", side, atk_name, mv.name, def.name) }
                    _ => format!("[{}] {} used {} ({})!", side, atk_name, mv.name, mv.mtype),
                }
            } else { format!("[{}] {} used {} — {} already has a status!", side, atk_name, mv.name, def.name) }
        };
        let fx = vec![center_str("✦ STATUS EFFECT ✦", cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: type_rgb(&mv.mtype), msg: &msg, sub_msg: &mv.desc, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, msg);
        thread::sleep(Duration::from_millis(1150));
        drain_events();
        return;
    }

    let (crit, roll) = ((r % 16) == 0, 0.85 + ((r % 16) as f32 * 0.01));
    let (mut dmg, eff, ab_block) = if p_attacking { calc_move_damage(&mv, player, enemy, weather, crit, roll) } else { calc_move_damage(&mv, enemy, player, weather, crit, roll) };

    if let Some(ab) = ab_block {
        let msg = {
            let def = if p_attacking { &mut *enemy } else { &mut *player };
            if ab == "Flash Fire" { def.flash_fire_boost = true; }
            else if ab == "Water Absorb" || ab == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
            format!("[{}] {}'s {} blocked {}!", side, def.name, ab, mv.name)
        };
        let fx = vec![center_str("✦ ABILITY BLOCKED! ✦", cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (110, 235, 255), msg: &msg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, msg);
        thread::sleep(Duration::from_millis(1150));
        drain_events();
        return;
    }

    if eff == 0.0 {
        let def_name = if p_attacking { enemy.name.clone() } else { player.name.clone() };
        let msg = format!("[{}] {} used {} — no effect on {}!", side, atk_name, mv.name, def_name);
        let fx = vec![center_str("NO EFFECT (0x)", cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (160, 165, 175), msg: &msg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, msg);
        thread::sleep(Duration::from_millis(1100));
        drain_events();
        return;
    }

    let mut notes = String::new();
    {
        let def = if p_attacking { &mut *enemy } else { &mut *player };
        if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 {
            if ability_is(def, "sturdy") { dmg = def.hp - 1; notes.push_str(" [Sturdy!]"); }
            else if def.focus_sash { def.focus_sash = false; dmg = def.hp - 1; notes.push_str(" [Focus Sash!]"); }
        }
    }
    {
        let atk = if p_attacking { &mut *player } else { &mut *enemy };
        notes.push_str(apply_move_self_drops(atk, &mv.name));
        if mv.name.eq_ignore_ascii_case("Outrage") {
            match atk.outrage_lock {
                None => { atk.outrage_lock = Some((move_idx, 1)); }
                Some((_, rem)) if rem > 0 => { atk.outrage_lock = Some((move_idx, rem - 1)); }
                Some(_) => { atk.outrage_lock = None; atk.confused = 2; notes.push_str(" [Confused!]"); }
            }
        }
    }

    if p_attacking {
        stats.total_dmg += dmg;
        if eff >= 1.9 { stats.super_hits += 1; }
        if crit { stats.crits += 1; }
    }

    let eff_txt = if eff >= 3.9 { " [4x MEGA!]" } else if eff >= 1.9 { " [2x SUPER!]" } else if eff <= 0.51 { " [0.5x RES]" } else { "" };
    let crit_txt = if crit { " CRIT!" } else { "" };
    let cat = if mv.is_physical { "Phys" } else { "Spec" };
    let hit_msg = format!("[{}] {} used {} ({}/{} {}BP) -> -{} HP!{}{}{}", side, atk_name, mv.name, mv.mtype, cat, mv.power, dmg, crit_txt, eff_txt, notes);

    animate_damage(player, enemy, counts, p_attacking, dmg, &hit_msg, &mv.desc, bgm, ranked, streak, weather, hdr, anim_start);
    push_logs(recent_log, full_log, hit_msg);

    if p_attacking && enemy.hp > 0 && enemy.sitrus_berry && enemy.hp * 2 <= enemy.max_hp {
        enemy.sitrus_berry = false;
        let heal = (enemy.max_hp / 4).max(30);
        enemy.hp = (enemy.hp + heal).min(enemy.max_hp);
        let bmsg = format!("[OPPONENT] {} ate its Sitrus Berry (+{} HP)!", enemy.name, heal);
        let fx = vec![center_str("✦ SITRUS BERRY HEAL! ✦", cw)];
        draw_stage(player, enemy, counts, &StagePose { fx_lines: &fx, fx_col: (90, 235, 115), msg: &bmsg, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked, streak, weather, header_override: hdr, ..Default::default() });
        push_logs(recent_log, full_log, bmsg);
        thread::sleep(Duration::from_millis(1050));
        drain_events();
    }

    if mv.drain > 0 && dmg > 0 {
        let atk = if p_attacking { &mut *player } else { &mut *enemy };
        atk.hp = (atk.hp + (dmg * mv.drain / 100).max(1)).min(atk.max_hp);
    } else if mv.drain < 0 && dmg > 0 {
        let atk = if p_attacking { &mut *player } else { &mut *enemy };
        atk.hp = (atk.hp - (dmg * (-mv.drain) / 100).max(1)).max(0);
    }

    let def_alive = if p_attacking { enemy.hp > 0 } else { player.hp > 0 };
    if def_alive && mv.ailment != "none" && (mv.ailment_chance == 0 || ((r % 100) as i32) < mv.ailment_chance.max(15)) {
        let def = if p_attacking { &mut *enemy } else { &mut *player };
        if def.status == Status::None {
            match mv.ailment.as_str() {
                "burn" => def.status = Status::Burn, "paralysis" => def.status = Status::Paralyze,
                "poison" => def.status = Status::Poison(1), "freeze" => def.status = Status::Freeze, _ => {}
            }
        }
    }
}

fn run_encounter(
    p_team: &mut Vec<Fighter>, e_team: &mut Vec<Fighter>, bag: &mut Bag, mut opp_restores: u8,
    bgm: &BgmPlayer, ranked_random: bool, current_streak: u32, header_override: &str,
    stats: &mut MatchStats, anim_start: Instant, show_end_screen: bool, tower_footer: Option<&str>,
) -> EncounterOutcome {
    for f in p_team.iter_mut() {
        f.stages = [0; 5]; f.charging_move = None; f.must_recharge = false;
        f.outrage_lock = None; f.confused = 0; f.flash_fire_boost = false;
    }
    let Some(mut p_idx) = p_team.iter().position(|f| f.hp > 0) else { return EncounterOutcome::Lost; };
    let mut e_idx = 0usize;
    let mut weather = Weather::None;
    let (mut recent_log, mut full_log) = (Vec::new(), Vec::new());

    push_logs(&mut recent_log, &mut full_log, format!("Battle started: {} vs {}", p_team[p_idx].name, e_team[e_idx].name));
    if let Some(m) = apply_entry_ability(&p_team[p_idx], &mut e_team[e_idx], &mut weather) { push_logs(&mut recent_log, &mut full_log, m); }
    if let Some(m) = apply_entry_ability(&e_team[e_idx], &mut p_team[p_idx], &mut weather) { push_logs(&mut recent_log, &mut full_log, m); }

    let mut status_msg = if header_override.is_empty() {
        format!("Grandmaster challenge! {} vs OPPONENT's {}!", p_team[p_idx].name, e_team[e_idx].name)
    } else {
        format!("{} — {} vs {}!", header_override, p_team[p_idx].name, e_team[e_idx].name)
    };
    drain_events();

    loop {
        let p_alive = p_team.iter().filter(|f| f.hp > 0).count();
        let e_alive = e_team.iter().filter(|f| f.hp > 0).count();
        let counts = (p_alive, p_team.len(), e_alive, e_team.len());
        let (tw, th) = term_dims();
        let (_, _, cw, _, _, _, _, is_micro, _, _) = stage_box_metrics(tw, th);

        enum PlayerAction { Move(usize), Switch(usize), Potion, Heal, Ball, Run }

        let action: PlayerAction = if let Some(ch_m) = p_team[p_idx].charging_move {
            PlayerAction::Move(ch_m)
        } else if let Some((lock_m, _)) = p_team[p_idx].outrage_lock {
            PlayerAction::Move(lock_m)
        } else if p_team[p_idx].must_recharge {
            PlayerAction::Move(0)
        } else {
            let main_menu = if is_micro {
                vec![pad_right("[1]ATK [2]BAG [3]SW [4]RUN", cw).truecolor(235, 240, 250).to_string()]
            } else if cw >= 54 {
                vec![
                    pad_right(&format!("[1] FIGHT ({} moves)  [2] BAG ({} items)  [I] INSPECT", p_team[p_idx].moves.len(), bag.potions + bag.heals + bag.balls), cw).truecolor(235, 240, 250).to_string(),
                    pad_right(&format!("[3] PARTY ({}/{})      [L] FULL LOG       [4] RUN", p_alive, p_team.len()), cw).truecolor(195, 205, 220).to_string(),
                ]
            } else {
                vec![
                    pad_right(&format!("[1]FIGHT [2]BAG({}) [I]INFO", bag.potions + bag.heals + bag.balls), cw).truecolor(235, 240, 250).to_string(),
                    pad_right(&format!("[3]TEAM({}/{}) [L]LOG [4]RUN", p_alive, p_team.len()), cw).truecolor(195, 205, 220).to_string(),
                ]
            };

            let Some(key) = wait_key_animated(
                &mut p_team[p_idx], &mut e_team[e_idx], counts, &status_msg, "",
                &recent_log, &main_menu, bgm, ranked_random, current_streak, weather,
                header_override, None, None, false, anim_start,
            ) else { return EncounterOutcome::Fled; };

            let picked = match key {
                KeyCode::Char('4') | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => Some(PlayerAction::Run),
                KeyCode::Char('i') | KeyCode::Char('I') => {
                    let (x4, x2, h, q, imm) = type_matchups(&e_team[e_idx].types);
                    let mut i_lines = vec![
                        pad_right(&format!("OPPONENT: {} ({:.1}m) | Types: {}", e_team[e_idx].name, e_team[e_idx].height_m, e_team[e_idx].types.join(" / ")), cw).truecolor(255, 215, 70).bold().to_string(),
                        pad_right(&format!("Ability: {} | Sash: {} | Berry: {} | Restores: {}", e_team[e_idx].ability, if e_team[e_idx].focus_sash { "Yes" } else { "Used" }, if e_team[e_idx].sitrus_berry { "Yes" } else { "Used" }, opp_restores), cw).truecolor(180, 220, 255).to_string(),
                    ];
                    if !x4.is_empty() { i_lines.push(pad_right(&format!("4x Weak: {}", x4.join(", ")), cw).truecolor(255, 80, 80).to_string()); }
                    if !x2.is_empty() { i_lines.push(pad_right(&format!("2x Weak: {}", x2.join(", ")), cw).truecolor(255, 150, 85).to_string()); }
                    if !imm.is_empty() { i_lines.push(pad_right(&format!("Immune:  {}", imm.join(", ")), cw).truecolor(110, 235, 255).to_string()); }
                    let mut res = q; res.extend(h);
                    if !res.is_empty() { i_lines.push(pad_right(&format!("Resists: {}", res.join(", ")), cw).truecolor(95, 230, 130).to_string()); }
                    i_lines.push(pad_right("Press any key to return...", cw).dimmed().to_string());
                    let _ = wait_key_animated(&mut p_team[p_idx], &mut e_team[e_idx], counts, "OPPONENT SCOUTING REPORT", "", &[], &i_lines, bgm, ranked_random, current_streak, weather, header_override, None, None, false, anim_start);
                    None
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    let take_n = if th >= 32 { 10 } else { 6 };
                    let mut l_lines: Vec<String> = full_log.iter().rev().take(take_n).rev().map(|s| pad_right(s, cw).truecolor(200, 215, 230).to_string()).collect();
                    l_lines.push(pad_right("Press any key to return...", cw).dimmed().to_string());
                    let _ = wait_key_animated(&mut p_team[p_idx], &mut e_team[e_idx], counts, &format!("BATTLE LOG (Last {} events)", full_log.len().min(take_n)), "", &[], &l_lines, bgm, ranked_random, current_streak, weather, header_override, None, None, false, anim_start);
                    None
                }
                KeyCode::Char('1') => {
                    let (mut page, per_page, mut cursor, mut mv_pick) = (0usize, 4usize, 0usize, None);
                    loop {
                        let (tw_m, th_m) = term_dims();
                        let (_, _, cw_m, _, _, _, _, micro_m, _, _) = stage_box_metrics(tw_m, th_m);
                        let show_desc = th_m >= 25 && !micro_m;
                        let (total_pages, start, end, m_lines) = {
                            let moves = &p_team[p_idx].moves;
                            let total_pages = ((moves.len() + per_page - 1) / per_page).max(1);
                            let start = page * per_page;
                            let end = (start + per_page).min(moves.len());
                            if cursor >= end.saturating_sub(start) { cursor = 0; }
                            let mut lines = Vec::new();
                            let mults = defensive_multipliers(&e_team[e_idx].types);
                            for (slot, mv) in moves[start..end].iter().enumerate() {
                                let sel = slot == cursor;
                                let pfx = if sel { "▸" } else { " " };
                                let cat = if mv.is_status { "Stat" } else if mv.is_physical { "Phys" } else { "Spec" };
                                let eff_b = if mv.is_status { "" } else {
                                    let m = mults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype)).map(|(_, &v)| v).unwrap_or(1.0);
                                    if m >= 3.9 { " [4x]" } else if m >= 1.9 { " [2x]" } else if m == 0.0 { " [0x]" } else if m <= 0.51 { " [.5x]" } else { "" }
                                };
                                let stab = if !mv.is_status && p_team[p_idx].types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) { "*" } else { "" };
                                let head = if micro_m { format!("{}[{}]{} {}{}", pfx, slot + 1, mv.name, mv.power, eff_b) }
                                    else { format!("{}[{}] {}{} ({}/{} {}BP {}/{}PP){}", pfx, slot + 1, mv.name, stab, mv.mtype, cat, mv.power, mv.pp, mv.max_pp, eff_b) };
                                let mc = type_rgb(&mv.mtype);
                                let styled = if sel { pad_right(&head, cw_m).truecolor(255, 240, 130).bold().to_string() }
                                    else { pad_right(&head, cw_m).truecolor(mc.0, mc.1, mc.2).bold().to_string() };
                                lines.push(styled);
                                if show_desc { lines.push(pad_right(&format!("    [{}] {}", mv.source, mv.desc), cw_m).dimmed().to_string()); }
                            }
                            lines.push(pad_right(&format!("Pg {}/{} | [1-{}] Instant | [↑/↓+Enter] Inspect | [N/P] | [B] Back", page + 1, total_pages, end - start), cw_m).yellow().to_string());
                            (total_pages, start, end, lines)
                        };
                        let hovered = Some(start + cursor);
                        let Some(mk) = wait_key_animated(
                            &mut p_team[p_idx], &mut e_team[e_idx], counts,
                            "Tap [1-4] to attack instantly (* = STAB):", "", &[], &m_lines,
                            bgm, ranked_random, current_streak, weather, header_override,
                            Some((start, end)), hovered, true, anim_start,
                        ) else { break; };
                        let page_len = end.saturating_sub(start).max(1);
                        match mk {
                            KeyCode::Char('b') | KeyCode::Char('B') | KeyCode::Esc => break,
                            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Right => { page = (page + 1) % total_pages; cursor = 0; }
                            KeyCode::Char('p') | KeyCode::Char('P') | KeyCode::Left => { page = (page + total_pages - 1) % total_pages; cursor = 0; }
                            KeyCode::Up | KeyCode::Char('w') | KeyCode::Char('W') => { cursor = (cursor + page_len - 1) % page_len; }
                            KeyCode::Down | KeyCode::Char('s') | KeyCode::Char('S') => { cursor = (cursor + 1) % page_len; }
                            KeyCode::Enter => { if start + cursor < end && p_team[p_idx].moves[start + cursor].pp > 0 { mv_pick = Some(PlayerAction::Move(start + cursor)); break; } }
                            KeyCode::Char(c) if ('1'..='4').contains(&c) => {
                                let n = (c as u8 - b'1') as usize;
                                if start + n < end && p_team[p_idx].moves[start + n].pp > 0 { mv_pick = Some(PlayerAction::Move(start + n)); break; }
                            }
                            _ => {}
                        }
                    }
                    mv_pick
                }
                KeyCode::Char('2') => {
                    let b_lines = vec![
                        pad_right(&format!("[1] Super Potion (x{}) — Restores 90 HP", bag.potions), cw).truecolor(90, 235, 115).to_string(),
                        pad_right(&format!("[2] Full Heal    (x{}) — Cures status condition", bag.heals), cw).truecolor(110, 235, 255).to_string(),
                        pad_right(&format!("[3] Ultra Ball   (x{}) — Catch Opponent into PC Box", bag.balls), cw).truecolor(255, 145, 95).to_string(),
                        pad_right("[B] Back", cw).dimmed().to_string(),
                    ];
                    match wait_key_animated(&mut p_team[p_idx], &mut e_team[e_idx], counts, "Tap [1-3] to use an item:", "", &[], &b_lines, bgm, ranked_random, current_streak, weather, header_override, None, None, false, anim_start) {
                        Some(KeyCode::Char('1')) if bag.potions > 0 => Some(PlayerAction::Potion),
                        Some(KeyCode::Char('2')) if bag.heals > 0 => Some(PlayerAction::Heal),
                        Some(KeyCode::Char('3')) if bag.balls > 0 => Some(PlayerAction::Ball),
                        _ => None,
                    }
                }
                KeyCode::Char('3') => {
                    let mut p_lines = Vec::new();
                    for (i, f) in p_team.iter().enumerate() {
                        let tag = if i == p_idx { " [ACTIVE]" } else if f.hp == 0 { " [FAINTED]" } else { "" };
                        p_lines.push(pad_right(&format!("[{}] {} — {}/{} HP{}{}", i + 1, f.name, f.hp, f.max_hp, f.status.tag(), tag), cw));
                    }
                    p_lines.push(pad_right("[B] Back", cw).dimmed().to_string());
                    match wait_key_animated(&mut p_team[p_idx], &mut e_team[e_idx], counts, "Switch to which Pokemon?", "", &[], &p_lines, bgm, ranked_random, current_streak, weather, header_override, None, None, false, anim_start) {
                        Some(KeyCode::Char(c)) if ('1'..='6').contains(&c) => {
                            let i = (c as u8 - b'1') as usize;
                            if i < p_team.len() && i != p_idx && p_team[i].hp > 0 { Some(PlayerAction::Switch(i)) } else { None }
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some(a) = picked else { continue; };
            a
        };

        if matches!(action, PlayerAction::Run) {
            if ranked_random && stats.turns > 1 {
                record_battle_outcome(BattleRecord {
                    date: Local::now().format("%Y-%m-%d %H:%M").to_string(),
                    player: p_team[0].name.clone(), opponent: e_team[0].name.clone(),
                    result: "FLED".into(), turns: stats.turns, dmg: stats.total_dmg,
                    hp_pct: p_team[p_idx].hp * 100 / p_team[p_idx].max_hp.max(1), ranked: true,
                });
            }
            draw_stage(&mut p_team[p_idx], &mut e_team[e_idx], counts, &StagePose { msg: "You fled from the arena!", anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked: ranked_random, streak: current_streak, weather, header_override, ..Default::default() });
            thread::sleep(Duration::from_millis(850));
            return EncounterOutcome::Fled;
        }

        let opp_decision = choose_champion_action(e_team, e_idx, &p_team[p_idx], opp_restores, weather);
        let mut opp_acted = false;
        let opp_move_idx = match opp_decision {
            OppDecision::Switch(new_e) => {
                e_team[e_idx].stages = [0; 5]; e_team[e_idx].charging_move = None; e_team[e_idx].outrage_lock = None;
                e_idx = new_e;
                if let Some(m) = apply_entry_ability(&e_team[e_idx], &mut p_team[p_idx], &mut weather) { push_logs(&mut recent_log, &mut full_log, m); }
                let smsg = format!("[OPPONENT] Switched to {}!", e_team[e_idx].name);
                draw_stage(&mut p_team[p_idx], &mut e_team[e_idx], counts, &StagePose { msg: &smsg, e_hop: 1, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked: ranked_random, streak: current_streak, weather, header_override, ..Default::default() });
                push_logs(&mut recent_log, &mut full_log, smsg);
                thread::sleep(Duration::from_millis(950));
                drain_events();
                opp_acted = true;
                0
            }
            OppDecision::FullRestore => {
                opp_restores -= 1;
                e_team[e_idx].hp = (e_team[e_idx].hp + 185).min(e_team[e_idx].max_hp);
                e_team[e_idx].status = Status::None;
                let hmsg = format!("[OPPONENT] Used Full Restore on {} (+185 HP & cured)!", e_team[e_idx].name);
                let fx = vec![center_str("✦ OPPONENT FULL RESTORE! ✦", cw)];
                draw_stage(&mut p_team[p_idx], &mut e_team[e_idx], counts, &StagePose { fx_lines: &fx, fx_col: (90, 235, 115), msg: &hmsg, e_hop: 1, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked: ranked_random, streak: current_streak, weather, header_override, ..Default::default() });
                push_logs(&mut recent_log, &mut full_log, hmsg);
                thread::sleep(Duration::from_millis(1100));
                drain_events();
                opp_acted = true;
                0
            }
            OppDecision::Move(m) => m,
        };

        match action {
            PlayerAction::Switch(new_i) => {
                p_team[p_idx].stages = [0; 5]; p_team[p_idx].charging_move = None; p_team[p_idx].outrage_lock = None;
                p_idx = new_i;
                if let Some(m) = apply_entry_ability(&p_team[p_idx], &mut e_team[e_idx], &mut weather) { push_logs(&mut recent_log, &mut full_log, m); }
                let sw_msg = format!("[YOU] Go, {}!", p_team[p_idx].name);
                draw_stage(&mut p_team[p_idx], &mut e_team[e_idx], counts, &StagePose { msg: &sw_msg, p_hop: 1, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked: ranked_random, streak: current_streak, weather, header_override, ..Default::default() });
                push_logs(&mut recent_log, &mut full_log, sw_msg);
                thread::sleep(Duration::from_millis(900));
                drain_events();
                if !opp_acted { resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], false, opp_move_idx, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start); }
            }
            PlayerAction::Potion => {
                bag.potions -= 1;
                p_team[p_idx].hp = (p_team[p_idx].hp + 90).min(p_team[p_idx].max_hp);
                let fx = vec![center_str("✦ +90 HP RESTORED! ✦", cw)];
                let msg = format!("[YOU] Used Super Potion on {}!", p_team[p_idx].name);
                draw_stage(&mut p_team[p_idx], &mut e_team[e_idx], counts, &StagePose { fx_lines: &fx, fx_col: (90, 235, 115), msg: &msg, p_hop: 1, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked: ranked_random, streak: current_streak, weather, header_override, ..Default::default() });
                push_logs(&mut recent_log, &mut full_log, msg);
                thread::sleep(Duration::from_millis(1050));
                drain_events();
                if !opp_acted { resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], false, opp_move_idx, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start); }
            }
            PlayerAction::Heal => {
                bag.heals -= 1;
                p_team[p_idx].status = Status::None;
                let fx = vec![center_str("✦ STATUS CURED! ✦", cw)];
                let msg = format!("[YOU] {}'s status was cured!", p_team[p_idx].name);
                draw_stage(&mut p_team[p_idx], &mut e_team[e_idx], counts, &StagePose { fx_lines: &fx, fx_col: (110, 235, 255), msg: &msg, p_hop: 1, anim_tick: anim_tick(anim_start), muted: bgm.is_muted(), track: bgm.track(), ranked: ranked_random, streak: current_streak, weather, header_override, ..Default::default() });
                push_logs(&mut recent_log, &mut full_log, msg);
                thread::sleep(Duration::from_millis(1050));
                drain_events();
                if !opp_acted { resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], false, opp_move_idx, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start); }
            }
            PlayerAction::Ball => {
                bag.balls -= 1;
                let hp_factor = 1.0 - (e_team[e_idx].hp as f32 / e_team[e_idx].max_hp as f32);
                let st_bonus = if e_team[e_idx].status != Status::None { 0.18 } else { 0.0 };
                let caught = (rand_seed() % 100) < ((0.10 + hp_factor * 0.58 + st_bonus) * 100.0).clamp(10.0, 88.0) as u32;
                animate_pokeball(&mut p_team[p_idx], &mut e_team[e_idx], counts, caught, bgm, ranked_random, current_streak, weather, header_override, anim_start);
                if caught {
                    stats.caught += 1;
                    save_to_box_quiet(&e_team[e_idx].data);
                    e_team[e_idx].hp = 0;
                    push_logs(&mut recent_log, &mut full_log, format!("[YOU] Caught {}!", e_team[e_idx].name));
                } else {
                    push_logs(&mut recent_log, &mut full_log, format!("[YOU] {} broke free!", e_team[e_idx].name));
                    if !opp_acted { resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], false, opp_move_idx, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start); }
                }
            }
            PlayerAction::Move(p_mv) => {
                if opp_acted {
                    resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], true, p_mv, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start);
                } else {
                    let (p_prio, e_prio) = (p_team[p_idx].moves[p_mv].priority, e_team[e_idx].moves[opp_move_idx].priority);
                    let p_first = if p_prio != e_prio { p_prio > e_prio } else { effective_speed(&p_team[p_idx]) >= effective_speed(&e_team[e_idx]) };
                    if p_first {
                        resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], true, p_mv, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start);
                        if e_team[e_idx].hp > 0 && p_team[p_idx].hp > 0 { resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], false, opp_move_idx, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start); }
                    } else {
                        resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], false, opp_move_idx, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start);
                        if p_team[p_idx].hp > 0 && e_team[e_idx].hp > 0 { resolve_turn_action(&mut p_team[p_idx], &mut e_team[e_idx], true, p_mv, counts, weather, stats, &mut recent_log, &mut full_log, bgm, ranked_random, current_streak, header_override, anim_start); }
                    }
                }
            }
            PlayerAction::Run => unreachable!(),
        }

        for is_p in [true, false] {
            let f = if is_p { &mut p_team[p_idx] } else { &mut e_team[e_idx] };
            if f.hp == 0 { continue; }
            if f.leftovers && f.hp < f.max_hp { f.hp = (f.hp + (f.max_hp / 16).max(8)).min(f.max_hp); }
            if matches!(weather, Weather::Sand(_)) && !f.types.iter().any(|t| matches!(t.to_lowercase().as_str(), "rock" | "ground" | "steel")) {
                f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0);
            }
            match f.status {
                Status::Burn => f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0),
                Status::Poison(n) => { f.hp = (f.hp - (f.max_hp * (n as i32) / 16).max(1)).max(0); f.status = Status::Poison(n.saturating_add(1).min(6)); }
                _ => {}
            }
        }
        weather = match weather {
            Weather::Sun(n) if n > 1 => Weather::Sun(n - 1),
            Weather::Rain(n) if n > 1 => Weather::Rain(n - 1),
            Weather::Sand(n) if n > 1 => Weather::Sand(n - 1),
            _ => Weather::None,
        };

        let mut opp_switched = false;
        if e_team[e_idx].hp == 0 {
            animate_ko(&mut p_team[p_idx], &mut e_team[e_idx], counts, true, bgm, ranked_random, current_streak, weather, header_override, anim_start);
            if let Some(next_e) = e_team.iter().position(|f| f.hp > 0) {
                e_idx = next_e;
                if let Some(m) = apply_entry_ability(&e_team[e_idx], &mut p_team[p_idx], &mut weather) { push_logs(&mut recent_log, &mut full_log, m); }
                status_msg = format!("OPPONENT sent out {}!", e_team[e_idx].name);
                opp_switched = true;
            } else {
                if show_end_screen {
                    let hp_pct = (p_team[p_idx].hp * 100 / p_team[p_idx].max_hp.max(1)).clamp(0, 100);
                    let (new_s, best_s) = record_battle_outcome(BattleRecord {
                        date: Local::now().format("%Y-%m-%d %H:%M").to_string(),
                        player: p_team[0].name.clone(), opponent: e_team[0].name.clone(),
                        result: if stats.caught > 0 { "CAUGHT".into() } else { "WIN".into() },
                        turns: stats.turns, dmg: stats.total_dmg, hp_pct, ranked: ranked_random,
                    });
                    animate_victory(&mut p_team[p_idx], &mut e_team[e_idx], (p_alive, counts.1, 0, counts.3), true, stats, bgm, ranked_random, new_s, best_s, weather, header_override, tower_footer, anim_start);
                }
                return EncounterOutcome::Won;
            }
        }

        if p_team[p_idx].hp == 0 {
            animate_ko(&mut p_team[p_idx], &mut e_team[e_idx], counts, false, bgm, ranked_random, current_streak, weather, header_override, anim_start);
            if let Some(next_p) = p_team.iter().position(|f| f.hp > 0) {
                p_idx = next_p;
                if let Some(m) = apply_entry_ability(&p_team[p_idx], &mut e_team[e_idx], &mut weather) { push_logs(&mut recent_log, &mut full_log, m); }
                status_msg = format!("You sent out {}!", p_team[p_idx].name);
            } else {
                if show_end_screen {
                    let (new_s, best_s) = record_battle_outcome(BattleRecord {
                        date: Local::now().format("%Y-%m-%d %H:%M").to_string(),
                        player: p_team[0].name.clone(), opponent: e_team[0].name.clone(),
                        result: "LOSS".into(), turns: stats.turns, dmg: stats.total_dmg, hp_pct: 0, ranked: ranked_random,
                    });
                    animate_victory(&mut p_team[p_idx], &mut e_team[e_idx], (0, counts.1, e_alive, counts.3), false, stats, bgm, ranked_random, new_s, best_s, weather, header_override, tower_footer, anim_start);
                } else {
                    animate_victory(&mut p_team[p_idx], &mut e_team[e_idx], (0, counts.1, e_alive, counts.3), false, stats, bgm, false, 0, 0, weather, header_override, tower_footer, anim_start);
                }
                return EncounterOutcome::Lost;
            }
        } else if !opp_switched {
            status_msg = format!("Turn {} — What will {} do?", stats.turns + 1, p_team[p_idx].name);
        }

        stats.turns += 1;
    }
}

fn parse_team_arg(arg: &str) -> Vec<String> {
    if arg == "--box" {
        let names = load_box_names();
        if !names.is_empty() { return names.into_iter().take(6).collect(); }
    }
    arg.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(6).collect()
}

pub fn run_fight_mode(p1_spec: Option<&str>, p2_spec: Option<&str>, start_muted: bool, shiny_mode: bool, bgm_override: Option<BgmTrack>) {
    let ranked_random = p2_spec.is_none();
    let p1_names = match p1_spec {
        Some(s) => parse_team_arg(s),
        None => vec![((rand_seed() % 1025) + 1).to_string()],
    };
    let p2_names = match p2_spec {
        Some(s) => parse_team_arg(s),
        None => (0..p1_names.len().max(1)).map(|i| ((rand_seed().wrapping_add((i as u32 + 1).wrapping_mul(2654435761)) % 1025) + 1).to_string()).collect(),
    };

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.yellow} Loading form sprites, optimal movesets & Grandmaster Opponent...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));

    let load_team = |names: Vec<String>, is_p: bool| -> Vec<Fighter> {
        thread::scope(|s| {
            let hs: Vec<_> = names.into_iter().map(|n| s.spawn(move || fetch_pokemon(&n, false).map(|d| build_fighter(d, is_p, shiny_mode && is_p)))).collect();
            hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
        })
    };

    let (mut p_team, mut e_team) = thread::scope(|s| {
        let (h1, h2) = (s.spawn(|| load_team(p1_names, true)), s.spawn(|| load_team(p2_names, false)));
        (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
    });
    pb.finish_and_clear();

    if p_team.is_empty() || e_team.is_empty() {
        eprintln!("  {}", "Could not load teams. Try: pokefact --battle mewtwo-mega-x".red().bold());
        return;
    }

    let current_streak = load_streaks().current_streak;
    let track = bgm_override.unwrap_or_else(|| auto_select_track(&e_team[0].types, current_streak, false, ranked_random));
    let _guard = ScreenGuard::enter();
    let bgm = BgmPlayer::start(track, start_muted);
    let mut bag = Bag { potions: 1, heals: 1, balls: 2 };
    let mut stats = MatchStats { turns: 1, total_dmg: 0, super_hits: 0, crits: 0, caught: 0 };
    let anim_start = Instant::now();

    let _ = run_encounter(&mut p_team, &mut e_team, &mut bag, 2, &bgm, ranked_random, current_streak, "", &mut stats, anim_start, true, None);
}

fn draw_tower_intermission(title: &str, lines: &[String], footer: &str, accent: Rgb) {
    let (tw, th) = term_dims();
    let box_w = tw.saturating_sub(4).clamp(36, 98);
    let (inner, cw) = (box_w - 2, box_w - 4);
    let margin = " ".repeat(tw.saturating_sub(box_w) / 2);
    let bv = "│".truecolor(accent.0, accent.1, accent.2).to_string();
    let top_pad = th.saturating_sub(lines.len() + 8) / 2;

    let mut buf = String::with_capacity(8192);
    buf.push_str("\x1b[?2026h\x1b[H");
    for _ in 0..top_pad { buf.push_str("\x1b[K\r\n"); }
    buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("╭{}╮", "─".repeat(inner)).truecolor(accent.0, accent.1, accent.2)));
    buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(title, cw).truecolor(accent.0, accent.1, accent.2).bold(), bv));
    buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(inner)).truecolor(accent.0, accent.1, accent.2)));
    for l in lines { buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, l, bv)); }
    buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(inner)).truecolor(accent.0, accent.1, accent.2)));
    buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(footer, cw).truecolor(175, 205, 235), bv));
    buf.push_str(&format!("{}{}\x1b[K\r\n\x1b[J\x1b[?2026l", margin, format!("╰{}╯", "─".repeat(inner)).truecolor(accent.0, accent.1, accent.2)));
    let mut out = io::stdout();
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

fn pick_tower_upgrade(floor: u32, p_team: &mut [Fighter], bag: &mut Bag, upgrades: &mut Vec<String>) -> bool {
    drain_events();
    let (tw, _) = term_dims();
    let cw = tw.saturating_sub(4).clamp(36, 98) - 4;

    let mut lines: Vec<String> = Vec::new();
    lines.push(pad_right("YOUR SQUAD STATUS (HP CARRIES OVER):", cw).truecolor(255, 215, 70).bold().to_string());
    for f in p_team.iter() {
        let hp_p = (f.hp * 100 / f.max_hp.max(1)).clamp(0, 100);
        let col = if f.hp == 0 { (255, 85, 85) } else if hp_p > 50 { (90, 235, 115) } else { (255, 205, 75) };
        lines.push(pad_right(&format!("  {} — {}/{} HP ({}%){} {}", f.name, f.hp, f.max_hp, hp_p, f.status.tag(), f.item_summary()), cw).truecolor(col.0, col.1, col.2).to_string());
    }
    lines.push(" ".repeat(cw));
    lines.push(pad_right("CHOOSE 1 ROGUELIKE UPGRADE FOR THE NEXT FLOOR:", cw).truecolor(80, 240, 255).bold().to_string());
    lines.push(pad_right("[1] FULL HEAL    — 100% HP, cure status, refill PP (+revive 1 ally @50%)", cw).truecolor(90, 235, 115).bold().to_string());
    lines.push(pad_right("[2] CHOICE SPECS — Equip Choice Specs (+35% Sp.Atk, +15% Atk) on squad", cw).truecolor(255, 120, 215).bold().to_string());
    lines.push(pad_right("[3] LEFTOVERS    — Equip Leftovers (heal 1/16 Max HP every turn) on squad", cw).truecolor(135, 235, 165).bold().to_string());
    lines.push(pad_right("[4] +10% SPEED   — Permanently boost Speed by +10% for entire squad", cw).truecolor(255, 220, 80).bold().to_string());
    lines.push(pad_right("[5] RARE CANDY   — Level Up squad (+12% Max HP, +10% all stats & heal)", cw).truecolor(115, 210, 255).bold().to_string());
    if !upgrades.is_empty() {
        lines.push(" ".repeat(cw));
        lines.push(pad_right(&format!("Active Relics: {}", upgrades.join(", ")), cw).dimmed().to_string());
    }

    draw_tower_intermission(
        &format!("★ FLOOR {} CLEARED! — CHOOSE YOUR UPGRADE ★", floor),
        &lines,
        "Tap [1-5] instantly to claim upgrade | [Q] Retire run",
        (90, 235, 115),
    );

    loop {
        if event::poll(Duration::from_millis(40)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() {
                if k.kind == KeyEventKind::Press {
                    if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                        || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                    { return false; }
                    match k.code {
                        KeyCode::Char('1') => {
                            let mut revived = false;
                            for f in p_team.iter_mut() {
                                if f.hp == 0 && !revived { f.hp = (f.max_hp / 2).max(1); revived = true; }
                                else if f.hp > 0 { f.hp = f.max_hp; }
                                f.status = Status::None;
                                for m in f.moves.iter_mut() { m.pp = m.max_pp; }
                            }
                            bag.potions = (bag.potions + 1).min(3);
                            upgrades.push("Full Heal".into());
                            return true;
                        }
                        KeyCode::Char('2') => {
                            for f in p_team.iter_mut() { f.choice_specs = true; }
                            upgrades.push("Choice Specs".into());
                            return true;
                        }
                        KeyCode::Char('3') => {
                            for f in p_team.iter_mut() { f.leftovers = true; }
                            upgrades.push("Leftovers".into());
                            return true;
                        }
                        KeyCode::Char('4') => {
                            for f in p_team.iter_mut() { f.spe = (f.spe as f32 * 1.10).round() as i32; }
                            upgrades.push("+10% Speed".into());
                            return true;
                        }
                        KeyCode::Char('5') => {
                            for f in p_team.iter_mut() {
                                let gain = (f.max_hp as f32 * 0.12).round() as i32;
                                f.max_hp += gain;
                                if f.hp > 0 { f.hp = (f.hp + gain).min(f.max_hp); }
                                f.atk = (f.atk as f32 * 1.10).round() as i32;
                                f.def = (f.def as f32 * 1.10).round() as i32;
                                f.spa = (f.spa as f32 * 1.10).round() as i32;
                                f.spd = (f.spd as f32 * 1.10).round() as i32;
                                f.spe = (f.spe as f32 * 1.10).round() as i32;
                            }
                            upgrades.push("Rare Candy".into());
                            return true;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn load_tower_floor_opponents(floor: u32) -> (Vec<Fighter>, u8, bool) {
    const BOSSES: &[&str] = &[
        "mewtwo-mega-x", "mewtwo-mega-y", "rayquaza-mega", "charizard-gmax", "gengar-gmax",
        "charizard-mega-x", "charizard-mega-y", "garchomp-mega", "metagross-mega", "lucario-mega",
    ];
    let is_boss = floor % 7 == 0;
    let seed = rand_seed().wrapping_add(floor.wrapping_mul(7919));
    let mut names: Vec<String> = Vec::new();
    let count = if is_boss { 2 } else if floor <= 2 { 1 } else if floor <= 5 { 2 } else { 3 };

    if is_boss { names.push(BOSSES[(seed as usize) % BOSSES.len()].to_string()); }
    while names.len() < count {
        let idx = names.len() as u32 + 1;
        names.push(((seed.wrapping_add(idx.wrapping_mul(2654435761)) % 1025) + 1).to_string());
    }

    let stat_mul = if is_boss { 1.28 + ((floor / 7).saturating_sub(1) as f32 * 0.06) }
        else { 1.04 + (floor.saturating_sub(1) as f32 * 0.04) };
    let spe_mul = if is_boss { 1.12 } else { 1.0 + (floor.saturating_sub(1) as f32 * 0.02) };
    let give_sash = is_boss || floor >= 5;
    let give_berry = is_boss || floor >= 3;
    let restores = if is_boss { 2 } else if floor >= 4 { 1 } else { 0 };

    let team: Vec<Fighter> = thread::scope(|s| {
        let hs: Vec<_> = names.into_iter().map(|n| {
            s.spawn(move || fetch_pokemon(&n, false).map(|d| build_fighter_scaled(d, false, false, stat_mul, spe_mul, give_sash, give_berry)))
        }).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    (team, restores, is_boss)
}

pub fn run_tower_mode(team_spec: Option<&str>, start_muted: bool, shiny_mode: bool, bgm_override: Option<BgmTrack>) {
    let p_names = match team_spec {
        Some(s) => parse_team_arg(s),
        None => {
            let s = rand_seed();
            (0..3u32).map(|i| ((s.wrapping_add((i + 1).wrapping_mul(2654435761)) % 1025) + 1).to_string()).collect()
        }
    };

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.yellow} Preparing Battle Tower squad ({msg})...").unwrap());
    pb.set_message(p_names.join(", "));
    pb.enable_steady_tick(Duration::from_millis(80));

    let mut p_team: Vec<Fighter> = thread::scope(|s| {
        let hs: Vec<_> = p_names.into_iter().map(|n| s.spawn(move || fetch_pokemon(&n, false).map(|d| build_fighter(d, true, shiny_mode)))).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    pb.finish_and_clear();

    if p_team.is_empty() {
        eprintln!("  {}", "Could not load squad. Try: pokefact --tower gengar,charizard,lucario".red().bold());
        return;
    }

    let _guard = ScreenGuard::enter();
    let mut bag = Bag { potions: 2, heals: 1, balls: 2 };
    let mut stats = MatchStats { turns: 1, total_dmg: 0, super_hits: 0, crits: 0, caught: 0 };
    let mut upgrades: Vec<String> = Vec::new();
    let mut floor: u32 = 1;
    let mut muted = start_muted;
    let anim_start = Instant::now();

    loop {
        let is_boss = floor % 7 == 0;
        let (tw, _) = term_dims();
        let cw = tw.saturating_sub(4).clamp(36, 98) - 4;
        let load_lines = vec![
            center_str(&format!("Preparing {}...", if is_boss { "MEGA / GMAX CHAMPION BOSS" } else { "Floor Challengers" }), cw).truecolor(255, 220, 80).bold().to_string(),
            center_str(&format!("Squad Ready: {}/{} | Relics: {}", p_team.iter().filter(|f| f.hp > 0).count(), p_team.len(), if upgrades.is_empty() { "None".into() } else { upgrades.join(", ") }), cw).dimmed().to_string(),
        ];
        draw_tower_intermission(
            &if floor <= 7 { format!("BATTLE TOWER — ASCENDING TO FLOOR {}/7", floor) } else { format!("ENDLESS GAUNTLET — FLOOR {}", floor) },
            &load_lines,
            "Loading opponent team & optimal movesets...",
            if is_boss { (255, 95, 95) } else { (80, 240, 255) },
        );

        let (mut e_team, opp_restores, _) = load_tower_floor_opponents(floor);
        if e_team.is_empty() { break; }

        let track = bgm_override.unwrap_or_else(|| auto_select_track(&e_team[0].types, floor, is_boss, true));
        let bgm = BgmPlayer::start(track, muted);
        let hdr = if is_boss { format!("TOWER BOSS FLOOR {} | {}!", floor, e_team[0].name) }
            else if floor <= 7 { format!("BATTLE TOWER | FLOOR {}/7", floor) }
            else { format!("ENDLESS GAUNTLET | FLOOR {}", floor) };
        let defeat_note = format!("TOWER RUN ENDED AT FLOOR {} | Relics: {}", floor, upgrades.len());

        let outcome = run_encounter(
            &mut p_team, &mut e_team, &mut bag, opp_restores, &bgm,
            false, floor, &hdr, &mut stats, anim_start, false, Some(&defeat_note),
        );
        muted = bgm.is_muted();
        bgm.stop();

        match outcome {
            EncounterOutcome::Won => {
                let (best_fl, clears) = record_tower_progress(floor, is_boss);
                if is_boss {
                    play_victory_fanfare(muted);
                    let c_lines = vec![
                        center_str(&format!("YOU CONQUERED FLOOR {} CHAMPION BOSS {}!", floor, e_team[0].name), cw).truecolor(255, 215, 70).bold().to_string(),
                        " ".repeat(cw),
                        center_str(&format!("Best Tower Floor: {} | Boss Clears: {} | Total Damage: {} HP", best_fl, clears, stats.total_dmg), cw).truecolor(90, 235, 115).to_string(),
                        center_str(&format!("Relics Collected: {}", if upgrades.is_empty() { "None".into() } else { upgrades.join(", ") }), cw).dimmed().to_string(),
                        " ".repeat(cw),
                        center_str("[E] Claim Upgrade & Enter Endless Floor 8+   |   [Q] Claim Trophy & Exit", cw).truecolor(80, 240, 255).bold().to_string(),
                    ];
                    draw_tower_intermission("★ ★ BATTLE TOWER CHAMPION! ★ ★", &c_lines, "Press [E] to continue Endless Gauntlet or [Q] to exit", (255, 215, 70));
                    drain_events();
                    let keep_going = loop {
                        if event::poll(Duration::from_millis(40)).unwrap_or(false) {
                            if let Ok(Event::Key(k)) = event::read() {
                                if k.kind == KeyEventKind::Press {
                                    if matches!(k.code, KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter) { break true; }
                                    if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                                        || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                                    { break false; }
                                }
                            }
                        }
                    };
                    if !keep_going { break; }
                }
                if !pick_tower_upgrade(floor, &mut p_team, &mut bag, &mut upgrades) { break; }
                floor += 1;
            }
            EncounterOutcome::Lost | EncounterOutcome::Fled => break,
        }
    }
}
