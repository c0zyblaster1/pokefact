use std::collections::HashMap;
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
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::{json, Value};

use crate::audio::{auto_select_track, BgmPlayer, BgmTrack};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_opaque, fetch_animated_form_frames, render_image_halfblock,
    resize_hq, scale_pixel_art_for_gfx,
};
use crate::{
    center_str, defensive_multipliers, fetch_pokemon, get_stat, gmax_signature_move, hp_bar,
    pad_right, rand_seed, signature_move_for_type, spawn_play_cry, term_dims, type_rgb, wrap_text,
    Capitalize, Rgb,
};

#[derive(Clone)]
pub struct BattleMove {
    pub name: String,
    pub mtype: String,
    pub power: i32,
    pub accuracy: i32,
    pub pp: i32,
    pub max_pp: i32,
    pub is_physical: bool,
    pub is_status: bool,
    pub priority: i32,
    pub drain: i32,
    pub healing: i32,
    pub ailment: String,
    pub stat_changes: Vec<(String, i32)>,
    pub target_self: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Status { None, Burn, Paralyze, Sleep(u8), Poison(u8) }

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Status::None => "", Status::Burn => " [BRN]", Status::Paralyze => " [PAR]",
            Status::Sleep(_) => " [SLP]", Status::Poison(_) => " [PSN]",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Weather { None, Sun(u8), Rain(u8), Sand(u8) }

impl Weather {
    fn tag(self) -> &'static str {
        match self {
            Weather::None => "CLEAR",
            Weather::Sun(_) => "SUN",
            Weather::Rain(_) => "RAIN",
            Weather::Sand(_) => "SAND",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum HeldItem { None, Leftovers, SitrusBerry, LifeOrb, FocusSash }

impl HeldItem {
    fn tag(self) -> &'static str {
        match self {
            HeldItem::None => "None",
            HeldItem::Leftovers => "Leftovers",
            HeldItem::SitrusBerry => "Sitrus Berry",
            HeldItem::LifeOrb => "Life Orb",
            HeldItem::FocusSash => "Focus Sash",
        }
    }
}

#[derive(Clone)]
struct Fighter {
    data: Value,
    id: i64,
    name: String,
    raw_slug: String,
    cry_url: String,
    height_m: f32,
    types: Vec<String>,
    ability: String,
    color: Rgb,
    hp: i32,
    max_hp: i32,
    atk: i32,
    def: i32,
    spa: i32,
    spd: i32,
    spe: i32,
    stages: [i32; 5],
    status: Status,
    item: HeldItem,
    flash_fire: bool,
    moves: Vec<BattleMove>,
}

struct SpritePack {
    raw: Vec<(DynamicImage, u64)>,
    gfx: Vec<(String, u64)>,
    hb: Vec<(usize, Vec<String>, u64)>,
    uc: usize,
    ur: usize,
    idx: usize,
    next_at: Instant,
}

impl SpritePack {
    fn load(data: &Value, back: bool, shiny: bool) -> Self {
        let raw = fetch_animated_form_frames(data, back, shiny, 36);
        Self {
            raw,
            gfx: Vec::new(),
            hb: Vec::new(),
            uc: 1,
            ur: 1,
            idx: 0,
            next_at: Instant::now(),
        }
    }
}

struct BattleGuard { used_stty: bool }

impl BattleGuard {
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

impl Drop for BattleGuard {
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

enum PlayerAction {
    Move(usize),
    Heal,
    Cure,
    Catch,
    Switch(usize),
    Quit,
}

enum MatchOutcome {
    Win,
    Caught,
    Loss,
    Quit,
}

fn stats_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_stats.json");
    d
}

fn moves_cache_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_moves_cache.json");
    d
}

fn box_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_box.json");
    d
}

fn load_stats() -> Value {
    fs::read_to_string(stats_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({
            "streak": 0, "best_streak": 0, "wins": 0, "losses": 0,
            "best_tower": 0, "history": []
        }))
}

fn save_stats(v: &Value) {
    let _ = fs::write(stats_path(), serde_json::to_string_pretty(v).unwrap_or_default());
}

fn record_battle_result(ranked: bool, player: &str, enemy: &str, won: bool, turns: u32, mode_lbl: &str) {
    let mut st = load_stats();
    if ranked {
        if won {
            let cur = st["streak"].as_u64().unwrap_or(0) + 1;
            let best = st["best_streak"].as_u64().unwrap_or(0).max(cur);
            st["streak"] = json!(cur);
            st["best_streak"] = json!(best);
            st["wins"] = json!(st["wins"].as_u64().unwrap_or(0) + 1);
        } else {
            st["streak"] = json!(0);
            st["losses"] = json!(st["losses"].as_u64().unwrap_or(0) + 1);
        }
    }
    let entry = format!(
        "[{}] {} vs {} -> {} ({} turns)",
        mode_lbl,
        player,
        enemy,
        if won { "WIN" } else { "LOSS" },
        turns
    );
    let mut hist: Vec<Value> = st["history"].as_array().cloned().unwrap_or_default();
    hist.insert(0, Value::String(entry));
    hist.truncate(40);
    st["history"] = Value::Array(hist);
    save_stats(&st);
}

fn record_tower_floor(floor: u32) {
    let mut st = load_stats();
    let best = st["best_tower"].as_u64().unwrap_or(0).max(floor as u64);
    st["best_tower"] = json!(best);
    save_stats(&st);
}

fn save_to_pc_box(data: &Value) {
    let path = box_path();
    let mut list: Vec<Value> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let slug = data["raw_slug"].as_str().unwrap_or("").to_string();
    let name = data["name"].as_str().unwrap_or(&slug).to_string();
    let id = data["id"].as_i64().unwrap_or(0);
    let types = data["types"].clone();
    let exists = list.iter().any(|it| {
        it.as_str().map(|s| s.eq_ignore_ascii_case(&slug)).unwrap_or(false)
            || it["raw_slug"].as_str().map(|s| s.eq_ignore_ascii_case(&slug)).unwrap_or(false)
            || it["name"].as_str().map(|s| s.eq_ignore_ascii_case(&name)).unwrap_or(false)
    });
    if !exists && !slug.is_empty() {
        list.push(json!({ "id": id, "name": name, "raw_slug": slug, "types": types }));
        let _ = fs::write(path, serde_json::to_string_pretty(&list).unwrap_or_default());
    }
}

fn load_box_slugs() -> Vec<String> {
    let Ok(s) = fs::read_to_string(box_path()) else { return vec![]; };
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return vec![]; };
    let Some(arr) = v.as_array() else { return vec![]; };
    arr.iter().filter_map(|it| {
        it.as_str().map(String::from)
            .or_else(|| it["raw_slug"].as_str().map(String::from))
            .or_else(|| it["name"].as_str().map(|n| n.to_lowercase().replace(' ', "-")))
    }).collect()
}

pub fn show_streak() {
    let st = load_stats();
    let cur = st["streak"].as_u64().unwrap_or(0);
    let best = st["best_streak"].as_u64().unwrap_or(0);
    let wins = st["wins"].as_u64().unwrap_or(0);
    let losses = st["losses"].as_u64().unwrap_or(0);
    let tower = st["best_tower"].as_u64().unwrap_or(0);
    let total = wins + losses;
    let wr = if total > 0 { (wins as f64 / total as f64) * 100.0 } else { 0.0 };

    println!("\n  {}", "POKEFACT BATTLE RECORDS".truecolor(255, 215, 70).bold());
    println!("  {}", "────────────────────────────────────────────".truecolor(255, 215, 70));
    println!("  Current Ranked Streak : {}", cur.to_string().bright_green().bold());
    println!("  Best Ranked Streak    : {}", best.to_string().bright_cyan().bold());
    println!("  Ranked Win / Loss     : {}W - {}L ({:.1}%)", wins, losses, wr);
    println!("  Highest Tower Floor   : Floor {}", tower.to_string().bright_magenta().bold());
    println!();
}

pub fn show_history() {
    let st = load_stats();
    println!("\n  {}", "RECENT BATTLE HISTORY".truecolor(80, 240, 255).bold());
    println!("  {}", "────────────────────────────────────────────".truecolor(80, 240, 255));
    let hist = st["history"].as_array().cloned().unwrap_or_default();
    if hist.is_empty() {
        println!("  No battles recorded yet. Try: pokefact --battle gengar");
    } else {
        for (i, item) in hist.iter().take(20).enumerate() {
            if let Some(line) = item.as_str() {
                let colored = if line.contains("WIN") { line.bright_green() } else { line.bright_red() };
                println!("  {:>2}. {}", i + 1, colored);
            }
        }
    }
    println!();
}

fn load_moves_cache() -> HashMap<String, Value> {
    fs::read_to_string(moves_cache_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().map(|m| m.iter().map(|(k, val)| (k.clone(), val.clone())).collect()))
        .unwrap_or_default()
}

fn save_moves_cache(map: &HashMap<String, Value>) {
    let obj: serde_json::Map<String, Value> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let _ = fs::write(moves_cache_path(), serde_json::to_string(&Value::Object(obj)).unwrap_or_default());
}

fn fetch_move_json(slug: &str) -> Option<Value> {
    let url = format!("https://pokeapi.co/api/v2/move/{}", slug);
    for _ in 0..2 {
        if let Ok(r) = ureq::get(&url).set("User-Agent", "pokefact/1.0").call() {
            if let Ok(j) = r.into_json::<Value>() {
                let mtype = j["type"]["name"].as_str().unwrap_or("normal").capitalize();
                let dc = j["damage_class"]["name"].as_str().unwrap_or("physical");
                let power = j["power"].as_i64().unwrap_or(0) as i32;
                let acc = j["accuracy"].as_i64().unwrap_or(100) as i32;
                let pp = j["pp"].as_i64().unwrap_or(15).clamp(5, 35) as i32;
                let prio = j["priority"].as_i64().unwrap_or(0) as i32;
                let drain = j["meta"]["drain"].as_i64().unwrap_or(0) as i32;
                let healing = j["meta"]["healing"].as_i64().unwrap_or(0) as i32;
                let ail = j["meta"]["ailment"]["name"].as_str().unwrap_or("none");
                let target = j["target"]["name"].as_str().unwrap_or("selected-pokemon");
                let target_self = matches!(target, "user" | "users-field" | "user-and-allies");
                let stat_changes: Vec<Value> = j["stat_changes"].as_array().unwrap_or(&vec![]).iter().filter_map(|sc| {
                    Some(json!([sc["stat"]["name"].as_str()?, sc["change"].as_i64()?]))
                }).collect();
                let clean_name = slug.split('-').map(|p| p.capitalize()).collect::<Vec<_>>().join(" ");
                return Some(json!({
                    "name": clean_name, "type": mtype, "dc": dc, "power": power, "acc": acc,
                    "pp": pp, "prio": prio, "drain": drain, "healing": healing,
                    "ail": ail, "target_self": target_self, "sc": stat_changes
                }));
            }
        }
    }
    None
}

fn move_from_cached(v: &Value) -> BattleMove {
    let dc = v["dc"].as_str().unwrap_or("physical");
    let pp = v["pp"].as_i64().unwrap_or(15).clamp(5, 35) as i32;
    let stat_changes: Vec<(String, i32)> = v["sc"].as_array().unwrap_or(&vec![]).iter().filter_map(|it| {
        Some((it[0].as_str()?.to_string(), it[1].as_i64()? as i32))
    }).collect();
    BattleMove {
        name: v["name"].as_str().unwrap_or("Tackle").to_string(),
        mtype: v["type"].as_str().unwrap_or("Normal").to_string(),
        power: v["power"].as_i64().unwrap_or(0) as i32,
        accuracy: v["acc"].as_i64().unwrap_or(100) as i32,
        pp,
        max_pp: pp,
        is_physical: dc == "physical",
        is_status: dc == "status",
        priority: v["prio"].as_i64().unwrap_or(0) as i32,
        drain: v["drain"].as_i64().unwrap_or(0) as i32,
        healing: v["healing"].as_i64().unwrap_or(0) as i32,
        ailment: v["ail"].as_str().unwrap_or("").to_string(),
        stat_changes,
        target_self: v["target_self"].as_bool().unwrap_or(false),
    }
}

fn staple_move_slugs() -> &'static [&'static str] {
    &[
        "earthquake", "close-combat", "flare-blitz", "flamethrower", "fire-blast", "overheat",
        "hydro-pump", "surf", "scald", "liquidation", "waterfall", "thunderbolt", "thunder",
        "volt-tackle", "wild-charge", "ice-beam", "blizzard", "icicle-crash", "energy-ball",
        "leaf-blade", "giga-drain", "leaf-storm", "psychic", "psyshock", "psystrike", "shadow-ball",
        "poltergeist", "phantom-force", "crunch", "dark-pulse", "knock-off", "sucker-punch",
        "dragon-claw", "dragon-pulse", "outrage", "draco-meteor", "moonblast", "play-rough",
        "dazzling-gleam", "iron-head", "flash-cannon", "meteor-mash", "bullet-punch", "brave-bird",
        "hurricane", "air-slash", "stone-edge", "rock-slide", "power-gem", "sludge-bomb",
        "gunk-shot", "x-scissor", "bug-buzz", "u-turn", "body-slam", "hyper-voice", "extreme-speed",
        "quick-attack", "aqua-jet", "ice-shard", "mach-punch", "shadow-sneak", "drain-punch",
        "aura-sphere", "focus-blast", "earth-power", "headlong-rush", "superpower", "v-create",
        "swords-dance", "dragon-dance", "nasty-plot", "calm-mind", "bulk-up", "quiver-dance",
        "shell-smash", "coil", "recover", "roost", "soft-boiled", "slack-off", "moonlight",
        "synthesis", "will-o-wisp", "thunder-wave", "toxic", "spore", "sleep-powder", "hypnosis",
    ]
}

fn make_fallback_move(name: &str, mtype: &str, power: i32, physical: bool) -> BattleMove {
    BattleMove {
        name: name.to_string(),
        mtype: mtype.to_string(),
        power,
        accuracy: 100,
        pp: 15,
        max_pp: 15,
        is_physical: physical,
        is_status: false,
        priority: 0,
        drain: 0,
        healing: 0,
        ailment: String::new(),
        stat_changes: vec![],
        target_self: false,
    }
}

pub fn build_optimal_movepool(data: &Value, types: &[String], atk: i32, spa: i32, include_status: bool) -> Vec<BattleMove> {
    let raw_slug = data["raw_slug"].as_str().unwrap_or("");
    let primary_type = types.first().map(|s| s.as_str()).unwrap_or("Normal");
    let prefer_phys = atk >= spa;

    let learnset: Vec<String> = data["all_learnset"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();

    let mut candidates: Vec<String> = Vec::new();
    for &st in staple_move_slugs() {
        if learnset.iter().any(|m| m == st) {
            candidates.push(st.to_string());
        }
    }
    if candidates.len() < 8 {
        if let Some(lvls) = data["level_moves"].as_array() {
            for m in lvls.iter().rev() {
                if let Some(nm) = m[1].as_str() {
                    let sl = nm.to_lowercase().replace(' ', "-");
                    if !candidates.contains(&sl) {
                        candidates.push(sl);
                        if candidates.len() >= 14 { break; }
                    }
                }
            }
        }
    }
    candidates.truncate(14);

    let mut cache = load_moves_cache();
    let missing: Vec<String> = candidates.iter().filter(|c| !cache.contains_key(*c)).cloned().collect();
    if !missing.is_empty() {
        let fetched: Vec<(String, Value)> = thread::scope(|s| {
            let hs: Vec<_> = missing.iter().map(|slug| {
                let sl = slug.clone();
                s.spawn(move || fetch_move_json(&sl).map(|v| (sl, v)))
            }).collect();
            hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
        });
        let changed = !fetched.is_empty();
        for (k, v) in fetched { cache.insert(k, v); }
        if changed { save_moves_cache(&cache); }
    }

    let mut pool: Vec<BattleMove> = candidates.iter().filter_map(|c| cache.get(c).map(move_from_cached)).collect();
    let mut chosen: Vec<BattleMove> = Vec::new();

    if let Some((gm_name, gm_type, gm_pow)) = gmax_signature_move(raw_slug, primary_type) {
        chosen.push(make_fallback_move(gm_name, gm_type, gm_pow, prefer_phys));
    }

    let score_atk = |mv: &BattleMove| -> i32 {
        if mv.is_status || mv.power <= 0 { return -1000; }
        let is_stab = types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype));
        let off_fit = if mv.is_physical { atk } else { spa };
        let base = (mv.power as f32 * (mv.accuracy as f32 / 100.0) * if is_stab { 1.45 } else { 1.0 }) as i32;
        base + off_fit / 4 + mv.priority * 18 + if mv.drain > 0 { 12 } else { 0 }
    };

    for t in types {
        if chosen.len() >= 4 { break; }
        if chosen.iter().any(|m| m.mtype.eq_ignore_ascii_case(t)) { continue; }
        if let Some(best_i) = pool.iter().enumerate()
            .filter(|(_, m)| !m.is_status && m.power > 0 && m.mtype.eq_ignore_ascii_case(t) && !chosen.iter().any(|c| c.name == m.name))
            .max_by_key(|(_, m)| score_atk(m))
            .map(|(i, _)| i)
        {
            chosen.push(pool.remove(best_i));
        }
    }

    if include_status && chosen.len() < 4 {
        let best_st = pool.iter().enumerate()
            .filter(|(_, m)| m.is_status && (m.healing > 0 || (m.target_self && !m.stat_changes.is_empty()) || matches!(m.ailment.as_str(), "sleep" | "burn" | "paralysis" | "poison")))
            .max_by_key(|(_, m)| {
                if m.target_self && !m.stat_changes.is_empty() { 100 }
                else if m.healing > 0 { 90 }
                else if m.ailment == "sleep" { 85 }
                else { 70 }
            })
            .map(|(i, _)| i);
        if let Some(si) = best_st {
            chosen.push(pool.remove(si));
        }
    }

    while chosen.len() < 4 {
        let best_cov = pool.iter().enumerate()
            .filter(|(_, m)| !m.is_status && m.power > 0 && !chosen.iter().any(|c| c.name == m.name))
            .max_by_key(|(_, m)| {
                let dup_pen = if chosen.iter().any(|c| c.mtype.eq_ignore_ascii_case(&m.mtype)) { -45 } else { 20 };
                score_atk(m) + dup_pen
            })
            .map(|(i, _)| i);
        if let Some(bi) = best_cov {
            chosen.push(pool.remove(bi));
        } else {
            break;
        }
    }

    if chosen.is_empty() {
        let sig = signature_move_for_type(primary_type, prefer_phys);
        chosen.push(make_fallback_move(sig, primary_type, 90, prefer_phys));
    }
    let fallbacks = [
        ("Quick Attack", "Normal", 40, true, 1),
        ("Earthquake", "Ground", 100, true, 0),
        ("Shadow Ball", "Ghost", 80, false, 0),
        ("Ice Beam", "Ice", 90, false, 0),
    ];
    for &(nm, tp, pw, ph, pr) in &fallbacks {
        if chosen.len() >= 4 { break; }
        if !chosen.iter().any(|m| m.name.eq_ignore_ascii_case(nm)) {
            let mut m = make_fallback_move(nm, tp, pw, ph);
            m.priority = pr;
            chosen.push(m);
        }
    }
    chosen.truncate(4);
    chosen
}

fn visual_scale(height_m: f32) -> f32 { height_m.clamp(0.15, 8.0).powf(0.38) }

fn stage_mult(s: i32) -> f32 {
    let c = s.clamp(-6, 6);
    if c >= 0 { (2.0 + c as f32) / 2.0 } else { 2.0 / (2.0 - c as f32) }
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

fn ability_is(f: &Fighter, key: &str) -> bool { f.ability.to_lowercase().contains(key) }

fn eff_speed(f: &Fighter) -> i32 {
    ((f.spe as f32) * stage_mult(f.stages[4]) * if f.status == Status::Paralyze { 0.5 } else { 1.0 }).round() as i32
}

fn pick_item(hp_b: i32, def_b: i32, spd_b: i32, spe_b: i32) -> HeldItem {
    let bulk = hp_b + def_b + spd_b;
    if bulk >= 290 { HeldItem::Leftovers }
    else if bulk < 215 && spe_b >= 90 { HeldItem::FocusSash }
    else if spe_b >= 100 { HeldItem::LifeOrb }
    else { HeldItem::SitrusBerry }
}

fn build_fighter(data: &Value, power_mult: f32) -> Fighter {
    let id = data["id"].as_i64().unwrap_or(0);
    let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
    let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
    let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();
    let height_m = data["height"].as_f64().unwrap_or(1.0) as f32;
    let is_gmax = data["is_gmax"].as_bool().unwrap_or(false);
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let ability = data["abilities"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("Inner Focus").replace(" (Hidden)", "");
    let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
    let color = type_rgb(types.first().map(|s| s.as_str()).unwrap_or("cyan"));

    let (hp_b, atk_b, def_b, spa_b, spd_b, spe_b) = (
        get_stat(&stats, "HP"), get_stat(&stats, "Attack"), get_stat(&stats, "Defense"),
        get_stat(&stats, "Sp. Atk"), get_stat(&stats, "Sp. Def"), get_stat(&stats, "Speed"),
    );
    let base_hp = ((hp_b * 2 + 125) as f32 * 1.35 * power_mult).round() as i32;
    let max_hp = if is_gmax { (base_hp as f32 * 1.25).round() as i32 } else { base_hp };
    let atk = ((atk_b * 2 + 36) as f32 * power_mult).round() as i32;
    let def = ((def_b * 2 + 36) as f32 * power_mult).round() as i32;
    let spa = ((spa_b * 2 + 36) as f32 * power_mult).round() as i32;
    let spd = ((spd_b * 2 + 36) as f32 * power_mult).round() as i32;
    let spe = ((spe_b * 2 + 36) as f32 * power_mult).round() as i32;
    let item = pick_item(hp_b, def_b, spd_b, spe_b);
    let moves = build_optimal_movepool(data, &types, atk, spa, true);

    Fighter {
        data: data.clone(), id, name, raw_slug, cry_url, height_m, types, ability, color,
        hp: max_hp, max_hp, atk, def, spa, spd, spe,
        stages: [0; 5], status: Status::None, item, flash_fire: false, moves,
    }
}

fn calc_dmg(mv: &BattleMove, atk: &Fighter, def: &Fighter, weather: Weather, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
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
    if atk.flash_fire && mv.mtype.eq_ignore_ascii_case("Fire") { pow *= 1.5; }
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
    let mut off = (if mv.is_physical { atk.atk } else { atk.spa } as f32) * stage_mult(if crit && atk_stage < 0 { 0 } else { atk_stage });
    if mv.is_physical && atk.status == Status::Burn { off *= 0.5; }
    let mut df = ((if mv.is_physical { def.def } else { def.spd } as f32) * stage_mult(if crit && def_stage > 0 { 0 } else { def_stage })).max(1.0);
    if matches!(weather, Weather::Sand(_)) && !mv.is_physical && def.types.iter().any(|t| t.eq_ignore_ascii_case("Rock")) { df *= 1.5; }

    let stab = if atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) { if ability_is(atk, "adaptability") { 2.0 } else { 1.5 } } else { 1.0 };
    let item_m = if atk.item == HeldItem::LifeOrb { 1.3 } else { 1.0 };
    let shield_m = if def.hp == def.max_hp && (ability_is(def, "multiscale") || ability_is(def, "shadow shield")) { 0.5 } else { 1.0 };
    let dmg = ((((22.0 * pow * (off / df)) / 50.0) + 2.0) * stab * eff * weather_m * item_m * shield_m * (if crit { 1.5 } else { 1.0 }) * roll).round().max(1.0) as i32;
    (dmg, eff, None)
}

fn ai_pick_move(atk: &Fighter, def: &Fighter, weather: Weather) -> usize {
    let def_threat = def.moves.iter().filter(|m| !m.is_status && m.pp > 0)
        .map(|m| calc_dmg(m, def, atk, weather, false, 0.95).0).max().unwrap_or(55);
    let atk_faster = eff_speed(atk) >= eff_speed(def);
    let (mut best_i, mut best_s) = (0usize, -10_000i32);

    for (i, mv) in atk.moves.iter().enumerate() {
        if mv.pp <= 0 { continue; }
        let mut sc = -40i32;
        if mv.is_status {
            if mv.healing > 0 && atk.hp * 100 <= atk.max_hp * 50 && (atk.hp + atk.max_hp / 2).min(atk.max_hp) > def_threat {
                sc = 210;
            } else if mv.target_self && !mv.stat_changes.is_empty() && atk.stages.iter().sum::<i32>() < 3 && atk.hp > (def_threat * 3 / 2) {
                sc = 165;
            } else if !mv.target_self && def.status == Status::None && def.hp * 100 > def.max_hp * 45 {
                sc = match mv.ailment.as_str() {
                    "sleep" => 170, "burn" if def.atk >= def.spa => 160,
                    "paralysis" if !atk_faster => 155, "poison" => 130, _ => -40,
                };
            }
        } else {
            let (dmg, eff, ab) = calc_dmg(mv, atk, def, weather, false, 0.93);
            if ab.is_some() || eff == 0.0 { sc = -5000; }
            else {
                sc = (dmg as f32 * (mv.accuracy as f32 / 100.0)) as i32;
                if dmg >= def.hp { sc += 900 + mv.priority * 200; }
                if mv.drain > 0 && atk.hp < atk.max_hp { sc += (dmg * mv.drain / 140).min(55); }
                if mv.priority > 0 && !atk_faster && atk.hp <= def_threat { sc += 70; }
            }
        }
        if sc > best_s { best_s = sc; best_i = i; }
    }
    best_i
}

fn bake_battle_gfx(
    frames: &[(DynamicImage, u64)],
    slot_w: usize,
    arena_h: usize,
    h_frac: f32,
    is_kitty: bool,
    is_sixel: bool,
    kitty_id: u32,
) -> (usize, usize, Vec<(String, u64)>) {
    if frames.is_empty() || (!is_kitty && !is_sixel) {
        return (1, 1, vec![]);
    }
    let safe_cols = slot_w.saturating_sub(2).max(6);
    let safe_rows = arena_h.max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let max_px_w = (safe_cols as u32) * cell_w;
    let max_px_h = (((safe_rows as f32) * (cell_h as f32) * h_frac).round() as u32)
        .clamp(36, (safe_rows as u32) * cell_h);

    let first_r = scale_pixel_art_for_gfx(&frames[0].0, max_px_w, max_px_h);
    let (rw, rh) = first_r.dimensions();
    let used_cols = ((rw + cell_w - 1) / cell_w).clamp(1, safe_cols as u32) as usize;
    let used_rows = ((rh + cell_h - 1) / cell_h).clamp(1, safe_rows as u32) as usize;
    let bg: Rgb = if env::var("WT_SESSION").is_ok() { (12, 12, 12) } else { (0, 0, 0) };

    let encoded: Vec<(String, u64)> = thread::scope(|s| {
        let hs: Vec<_> = frames.iter().map(|(im, delay)| {
            let d = *delay;
            s.spawn(move || {
                let mut resized = scale_pixel_art_for_gfx(im, max_px_w, max_px_h);
                if resized.width() != rw || resized.height() != rh {
                    resized = DynamicImage::ImageRgba8(resized)
                        .resize_exact(rw, rh, FilterType::Nearest)
                        .to_rgba8();
                }
                let payload = if is_kitty {
                    let mut png_buf = Vec::new();
                    let mut out = String::new();
                    if DynamicImage::ImageRgba8(resized).write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png).is_ok() {
                        let b64 = STANDARD.encode(&png_buf);
                        let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
                        out.push_str(&format!("\x1b_Ga=d,d=i,i={},q=2\x1b\\", kitty_id));
                        for (i, ch) in chunks.iter().enumerate() {
                            let more = usize::from(i + 1 < chunks.len());
                            let st = std::str::from_utf8(ch).unwrap_or("");
                            if i == 0 {
                                out.push_str(&format!("\x1b_Ga=T,f=100,i={},q=2,c={},r={},m={};{}\x1b\\", kitty_id, used_cols, used_rows, more, st));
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
        }).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).filter(|(p, _)| !p.is_empty()).collect()
    });
    (used_cols, used_rows, encoded)
}

fn bake_battle_hb(
    frames: &[(DynamicImage, u64)],
    slot_w: usize,
    arena_h: usize,
    h_frac: f32,
) -> Vec<(usize, Vec<String>, u64)> {
    if frames.is_empty() { return vec![(8, vec!["[Sprite]".into()], 160)]; }
    let mw = slot_w.saturating_sub(2).clamp(6, 72) as u32;
    let mh = ((((arena_h as f32 * 2.0 * h_frac).round() as u32 + 1) / 2) * 2).clamp(6, (arena_h as u32) * 2);
    let (rw, rh) = frames[0].0.dimensions();
    let (fw, fh) = if rw <= mw && rh <= mh {
        let k = (mw / rw.max(1)).min(mh / rh.max(1)).clamp(1, 3);
        ((rw * k).min(mw), (((rh * k + 1) / 2) * 2).min(mh))
    } else {
        let sc = (mw as f32 / rw.max(1) as f32).min(mh as f32 / rh.max(1) as f32);
        (((rw as f32 * sc).round() as u32).clamp(4, mw), ((((rh as f32 * sc).round() as u32 + 1) / 2) * 2).clamp(4, mh))
    };
    frames.iter().map(|(im, d)| {
        let (sw, rows) = render_image_halfblock(&resize_hq(im, fw, fh), false);
        (sw, rows, *d)
    }).collect()
}

fn fx_beam(mv_name: &str, mtype: &str, is_status: bool, p_atk: bool, step: usize, w: usize) -> String {
    if is_status {
        let pulses = ["✦  +  ◈  +  ✦", "  +  ✦  ★  ✦  +  ", "✦ ◈ ★ ◈ ★ ◈ ✦", "  ✦   ★   ✦  "];
        return center_str(pulses[step % pulses.len()], w);
    }
    let sym = match mtype.to_lowercase().as_str() {
        "fire" => "▲▲***▲▲", "water" => "≈≈~~~≈≈", "electric" => "»/\\/\\/«", "grass" => "///****",
        "ice" => "♦♦**♦♦", "ghost" | "dark" | "psychic" => "░◎◉◎◉◎░", "dragon" | "fairy" => "══★✦★══", _ => "»»»✦»»»",
    };
    if step >= 3 { return center_str(&format!("✦ ══ {}! ══ ✦", mv_name.to_uppercase()), w); }
    let travel = w.saturating_sub(10);
    let frac = step as f32 / 2.0;
    let pos = if p_atk { (frac * travel as f32).round() as usize } else { ((1.0 - frac) * travel as f32).round() as usize };
    format!("{}{}", " ".repeat(pos), sym)
}

struct ArenaUi {
    gfx_proto: Option<(bool, bool)>,
    cache_dims: (usize, usize),
    cache_pair: (String, String),
    p_sp: SpritePack,
    e_sp: SpritePack,
    prev_p_pose: (bool, usize),
    prev_e_pose: (bool, usize),
    full_clear: bool,
    ui_dirty: bool,
    p_dirty: bool,
    e_dirty: bool,
    logs: Vec<(String, Rgb)>,
    fx_text: String,
    fx_col: Rgb,
    p_hide: bool,
    e_hide: bool,
    p_shift: usize,
    e_shift: usize,
    switch_menu: bool,
}

impl ArenaUi {
    fn new(p_sp: SpritePack, e_sp: SpritePack) -> Self {
        Self {
            gfx_proto: detect_terminal_gfx(),
            cache_dims: (0, 0),
            cache_pair: (String::new(), String::new()),
            p_sp,
            e_sp,
            prev_p_pose: (false, 0),
            prev_e_pose: (false, 0),
            full_clear: true,
            ui_dirty: true,
            p_dirty: true,
            e_dirty: true,
            logs: Vec::new(),
            fx_text: String::new(),
            fx_col: (255, 215, 70),
            p_hide: false,
            e_hide: false,
            p_shift: 0,
            e_shift: 0,
            switch_menu: false,
        }
    }

    fn log(&mut self, msg: String, col: Rgb) {
        self.logs.push((msg, col));
        if self.logs.len() > 24 { self.logs.remove(0); }
        self.ui_dirty = true;
    }

    fn set_pose(&mut self, p_hide: bool, e_hide: bool, p_shift: usize, e_shift: usize, fx: String, fx_col: Rgb) {
        self.p_hide = p_hide;
        self.e_hide = e_hide;
        self.p_shift = p_shift;
        self.e_shift = e_shift;
        self.fx_text = fx;
        self.fx_col = fx_col;
        self.ui_dirty = true;
    }

    fn swap_player_sprite(&mut self, sp: SpritePack) {
        self.p_sp = sp;
        self.cache_pair = (String::new(), String::new());
        self.full_clear = true;
        self.ui_dirty = true;
        self.p_dirty = true;
    }

    fn draw(
        &mut self,
        out: &mut io::Stdout,
        banner: &str,
        team: &[Fighter],
        active_i: usize,
        enemy: &Fighter,
        weather: Weather,
        potions: u8,
        heals: u8,
        can_catch: bool,
        bgm_label: &str,
        show_menu: bool,
    ) {
        let now = Instant::now();
        let pf = &team[active_i];
        let (tw, th) = term_dims();
        let box_w = tw.saturating_sub(2).clamp(36, 152).min(tw);
        let inner = box_w.saturating_sub(2);
        let cw = inner.saturating_sub(2).max(16);
        let col0 = tw.saturating_sub(box_w) / 2 + 1;
        let is_wide = cw >= 74;

        let log_rows: usize = if th >= 36 { 4 } else if th >= 26 { 3 } else { 2 };
        let menu_rows: usize = if show_menu { if is_wide { 3 } else { 4 } } else { 1 };
        let hud_rows: usize = if is_wide { 3 } else { 2 };
        let fixed_rows = 2 + 1 + 1 + hud_rows + 1 + 1 + log_rows + 1 + menu_rows + 1;
        let arena_h = th.saturating_sub(fixed_rows).clamp(4, 24);
        let slot_w = cw.saturating_sub(4) / 2;
        let use_gfx = self.gfx_proto.is_some() && slot_w >= 12 && arena_h >= 5;

        let pair_key = (pf.raw_slug.clone(), enemy.raw_slug.clone());
        if self.cache_dims != (tw, th) || self.cache_pair != pair_key {
            self.cache_dims = (tw, th);
            self.cache_pair = pair_key;
            let (v1, v2) = (visual_scale(pf.height_m), visual_scale(enemy.height_m));
            let ref_v = v1.max(v2).max(0.95);
            let (hf1, hf2) = ((v1 / ref_v).clamp(0.58, 1.0), (v2 / ref_v).clamp(0.58, 1.0));
            if use_gfx {
                let (is_kitty, is_sixel) = self.gfx_proto.unwrap();
                let ((c1, r1, g1), (c2, r2, g2)) = thread::scope(|s| {
                    let j1 = s.spawn(|| bake_battle_gfx(&self.p_sp.raw, slot_w, arena_h, hf1, is_kitty, is_sixel, 80));
                    let j2 = s.spawn(|| bake_battle_gfx(&self.e_sp.raw, slot_w, arena_h, hf2, is_kitty, is_sixel, 81));
                    (j1.join().unwrap(), j2.join().unwrap())
                });
                self.p_sp.uc = c1; self.p_sp.ur = r1; self.p_sp.gfx = g1;
                self.e_sp.uc = c2; self.e_sp.ur = r2; self.e_sp.gfx = g2;
            } else {
                self.p_sp.hb = bake_battle_hb(&self.p_sp.raw, slot_w, arena_h, hf1);
                self.e_sp.hb = bake_battle_hb(&self.e_sp.raw, slot_w, arena_h, hf2);
            }
            self.p_sp.idx = 0; self.e_sp.idx = 0;
            self.p_sp.next_at = now; self.e_sp.next_at = now;
            self.full_clear = true;
            self.ui_dirty = true;
            self.p_dirty = true;
            self.e_dirty = true;
        }

        let p_hide = self.p_hide || pf.hp <= 0;
        let e_hide = self.e_hide || enemy.hp <= 0;
        let p_pose = (p_hide, self.p_shift);
        let e_pose = (e_hide, self.e_shift);
        let p_pose_changed = p_pose != self.prev_p_pose;
        let e_pose_changed = e_pose != self.prev_e_pose;
        if p_pose_changed { self.prev_p_pose = p_pose; self.p_dirty = true; }
        if e_pose_changed { self.prev_e_pose = e_pose; self.e_dirty = true; }

        if now >= self.p_sp.next_at {
            let len = if use_gfx { self.p_sp.gfx.len() } else { self.p_sp.hb.len() };
            if len > 1 && !p_hide {
                self.p_sp.idx = (self.p_sp.idx + 1) % len;
                let d = if use_gfx { self.p_sp.gfx[self.p_sp.idx].1 } else { self.p_sp.hb[self.p_sp.idx].2 };
                self.p_sp.next_at = now + Duration::from_millis(d.clamp(40, 220));
                self.p_dirty = true;
                if !use_gfx { self.ui_dirty = true; }
            } else {
                self.p_sp.next_at = now + Duration::from_millis(100);
            }
        }
        if now >= self.e_sp.next_at {
            let len = if use_gfx { self.e_sp.gfx.len() } else { self.e_sp.hb.len() };
            if len > 1 && !e_hide {
                self.e_sp.idx = (self.e_sp.idx + 1) % len;
                let d = if use_gfx { self.e_sp.gfx[self.e_sp.idx].1 } else { self.e_sp.hb[self.e_sp.idx].2 };
                self.e_sp.next_at = now + Duration::from_millis(d.clamp(40, 220));
                self.e_dirty = true;
                if !use_gfx { self.ui_dirty = true; }
            } else {
                self.e_sp.next_at = now + Duration::from_millis(100);
            }
        }

        if !self.full_clear && !self.ui_dirty && !self.p_dirty && !self.e_dirty { return; }

        let gold: Rgb = (255, 215, 70);
        let bv = "│".truecolor(gold.0, gold.1, gold.2).to_string();
        let top = format!("╭{}╮", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2);
        let sep = format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2);
        let bot = format!("╰{}╯", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2);
        let right_b_col = col0 + box_w - 1;

        let mut buf = String::with_capacity(24576);
        buf.push_str("\x1b[?2026h");
        if self.full_clear {
            buf.push_str("\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
            self.ui_dirty = true;
            self.p_dirty = true;
            self.e_dirty = true;
        }

        let arena_start_row = 4 + hud_rows;

        if self.ui_dirty {
            let mut r = 1usize;
            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, top)); r += 1;

            let hdr = format!("{}  |  WEATHER: {}  |  BGM: {}", banner, weather.tag(), bgm_label);
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&hdr, cw).truecolor(gold.0, gold.1, gold.2).bold(), bv)); r += 1;
            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep)); r += 1;

            if is_wide {
                let side_w = (cw.saturating_sub(4)) / 2;
                let mid = cw.saturating_sub(side_w * 2);
                let p_lbl = format!("YOU: {}{}", pf.name, pf.status.tag());
                let e_lbl = format!("FOE: {}{}", enemy.name, enemy.status.tag());
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {}{}{} {}",
                    r, col0, bv,
                    pad_right(&p_lbl, side_w).truecolor(pf.color.0, pf.color.1, pf.color.2).bold(),
                    " ".repeat(mid),
                    pad_right(&e_lbl, side_w).truecolor(enemy.color.0, enemy.color.1, enemy.color.2).bold(),
                    bv
                ));
                r += 1;

                let (hp1_s, hp2_s) = (format!("{}/{}", pf.hp, pf.max_hp), format!("{}/{}", enemy.hp, enemy.max_hp));
                let hp_w = 18usize.min(side_w.saturating_sub(6 + hp1_s.len().max(hp2_s.len())).max(6));
                let h1 = format!("HP {} {}", hp_bar(pf.hp, pf.max_hp, hp_w), hp1_s);
                let h2 = format!("HP {} {}", hp_bar(enemy.hp, enemy.max_hp, hp_w), hp2_s);
                let (v1, v2) = (6 + hp_w + hp1_s.len(), 6 + hp_w + hp2_s.len());
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {}{}{}{}{} {}",
                    r, col0, bv,
                    h1, " ".repeat(side_w.saturating_sub(v1)), " ".repeat(mid),
                    h2, " ".repeat(side_w.saturating_sub(v2)), bv
                ));
                r += 1;

                let p_inf = format!("{} | {} | {} {}", pf.types.join("/"), pf.ability, pf.item.tag(), format_stages(&pf.stages));
                let e_inf = format!("{} | {} | {} {}", enemy.types.join("/"), enemy.ability, enemy.item.tag(), format_stages(&enemy.stages));
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {}{}{} {}",
                    r, col0, bv,
                    pad_right(&p_inf, side_w).dimmed(), " ".repeat(mid), pad_right(&e_inf, side_w).dimmed(), bv
                ));
                r += 1;
            } else {
                let (hp1_s, hp2_s) = (format!("{}/{}", pf.hp, pf.max_hp), format!("{}/{}", enemy.hp, enemy.max_hp));
                let hp_w = 10usize.min(cw.saturating_sub(18).max(4));
                let nw = cw.saturating_sub(hp_w + 4 + hp1_s.len().max(hp2_s.len())).max(6);
                let n1 = pad_right(&format!("{}{}", pf.name, pf.status.tag()), nw);
                let n2 = pad_right(&format!("{}{}", enemy.name, enemy.status.tag()), nw);
                let (v1, v2) = (nw + hp_w + 4 + hp1_s.len(), nw + hp_w + 4 + hp2_s.len());
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {} {}{} {}",
                    r, col0, bv, n1.truecolor(pf.color.0, pf.color.1, pf.color.2).bold(),
                    hp_bar(pf.hp, pf.max_hp, hp_w), hp1_s, " ".repeat(cw.saturating_sub(v1)), bv
                ));
                r += 1;
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {} {}{} {}",
                    r, col0, bv, n2.truecolor(enemy.color.0, enemy.color.1, enemy.color.2).bold(),
                    hp_bar(enemy.hp, enemy.max_hp, hp_w), hp2_s, " ".repeat(cw.saturating_sub(v2)), bv
                ));
                r += 1;
            }

            if use_gfx {
                for _ in 0..arena_h {
                    buf.push_str(&format!("\x1b[{};{}H{}\x1b[{};{}H{}", r, col0, bv, r, right_b_col, bv));
                    r += 1;
                }
            } else {
                let (w1, l1, _) = &self.p_sp.hb[self.p_sp.idx % self.p_sp.hb.len().max(1)];
                let (w2, l2, _) = &self.e_sp.hb[self.e_sp.idx % self.e_sp.hb.len().max(1)];
                let avail = cw.saturating_sub(*w1 + *w2);
                let lm = (avail / 5 + self.p_shift).min(avail);
                let rm = (avail / 5 + self.e_shift).min(avail.saturating_sub(lm));
                let mid = avail.saturating_sub(lm + rm);
                for ar in 0..arena_h {
                    let (t1, t2) = (arena_h.saturating_sub(l1.len()), arena_h.saturating_sub(l2.len()));
                    let s1 = if p_hide || ar < t1 { " ".repeat(*w1) } else { l1[ar - t1].clone() };
                    let s2 = if e_hide || ar < t2 { " ".repeat(*w2) } else { l2[ar - t2].clone() };
                    buf.push_str(&format!("\x1b[{};{}H{} {}{}{}{}{} {}", r, col0, bv, " ".repeat(lm), s1, " ".repeat(mid), s2, " ".repeat(rm), bv));
                    r += 1;
                }
            }

            let fx_line = if self.fx_text.is_empty() { " ".repeat(cw) } else { center_str(&self.fx_text, cw) };
            buf.push_str(&format!(
                "\x1b[{};{}H{} {} {}",
                r, col0, bv, fx_line.truecolor(self.fx_col.0, self.fx_col.1, self.fx_col.2).bold(), bv
            ));
            r += 1;

            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep)); r += 1;

            let mut flat: Vec<(String, Rgb)> = Vec::new();
            for (txt, col) in &self.logs {
                for line in wrap_text(txt, cw) { flat.push((line, *col)); }
            }
            let start_l = flat.len().saturating_sub(log_rows);
            for i in 0..log_rows {
                if let Some((txt, col)) = flat.get(start_l + i) {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, pad_right(txt, cw).truecolor(col.0, col.1, col.2), bv));
                } else {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, " ".repeat(cw), bv));
                }
                r += 1;
            }

            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep)); r += 1;

            if show_menu {
                if self.switch_menu && team.len() > 1 {
                    let mut opts = Vec::new();
                    for (idx, m) in team.iter().enumerate() {
                        let tag = if idx == active_i { "*" } else if m.hp <= 0 { "KO" } else { "" };
                        opts.push(format!("[{}] {} {}/{}{}", idx + 1, m.name, m.hp, m.max_hp, tag));
                    }
                    let joined = opts.join("   ");
                    let wrapped = wrap_text(&joined, cw);
                    for i in 0..menu_rows {
                        let line = if i == menu_rows - 1 {
                            center_str("SELECT POKEMON TO SWITCH IN  |  [ESC/S] Cancel", cw).truecolor(175, 205, 235).to_string()
                        } else {
                            pad_right(wrapped.get(i).map(|s| s.as_str()).unwrap_or(""), cw).truecolor(255, 230, 120).bold().to_string()
                        };
                        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, line, bv));
                        r += 1;
                    }
                } else if is_wide {
                    let half = (cw.saturating_sub(2)) / 2;
                    let fmt_m = |idx: usize| -> String {
                        if let Some(m) = pf.moves.get(idx) {
                            let mc = type_rgb(&m.mtype);
                            let pow_s = if m.is_status { "STAT".into() } else { format!("{}BP", m.power) };
                            let s = format!("[{}] {} ({} {} {}/{}PP)", idx + 1, m.name, m.mtype, pow_s, m.pp, m.max_pp);
                            pad_right(&s, half).truecolor(mc.0, mc.1, mc.2).bold().to_string()
                        } else { " ".repeat(half) }
                    };
                    let gap = " ".repeat(cw.saturating_sub(half * 2));
                    buf.push_str(&format!("\x1b[{};{}H{} {}{}{} {}", r, col0, bv, fmt_m(0), gap, fmt_m(1), bv)); r += 1;
                    buf.push_str(&format!("\x1b[{};{}H{} {}{}{} {}", r, col0, bv, fmt_m(2), gap, fmt_m(3), bv)); r += 1;
                    let sw_s = if team.len() > 1 { "[S] Switch  " } else { "" };
                    let cap_s = if can_catch { "[7] Ball  " } else { "" };
                    let ctrl = format!("[5] Potion({})  [6] FullHeal({})  {}{}[C] Cry  [M] Mute  [B] Track  [Q] Quit", potions, heals, cap_s, sw_s);
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&ctrl, cw).truecolor(175, 205, 235), bv)); r += 1;
                } else {
                    for i in 0..3 {
                        let line = if let Some(m) = pf.moves.get(i) {
                            let mc = type_rgb(&m.mtype);
                            pad_right(&format!("[{}] {} ({} {}/{}PP)", i + 1, m.name, m.mtype, m.pp, m.max_pp), cw).truecolor(mc.0, mc.1, mc.2).bold().to_string()
                        } else { " ".repeat(cw) };
                        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, line, bv)); r += 1;
                    }
                    let m4 = pf.moves.get(3).map(|m| format!("[4]{} ", m.name)).unwrap_or_default();
                    let ctrl = format!("{}[5]Heal({}) [6]Cure({}) {}[Q]Quit", m4, potions, heals, if team.len() > 1 { "[S]Sw " } else { "" });
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, pad_right(&ctrl, cw).truecolor(175, 205, 235), bv)); r += 1;
                }
            } else {
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str("BATTLE IN PROGRESS...  [M] Mute  [B] Track  [Q] Quit", cw).dimmed(), bv));
                r += 1;
            }

            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, bot));
            self.ui_dirty = false;
        }

        if use_gfx {
            let (is_kitty, _) = self.gfx_proto.unwrap();
            let p_slot_col = col0 + 2;
            let e_slot_col = col0 + 2 + cw.saturating_sub(slot_w);

            if self.p_dirty {
                if p_pose_changed && !self.full_clear {
                    if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=80,q=2\x1b\\"); }
                    let blanks = " ".repeat(slot_w);
                    for ar in 0..arena_h {
                        buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + ar, p_slot_col, blanks));
                    }
                }
                if !p_hide && !self.p_sp.gfx.is_empty() {
                    let base_x = p_slot_col + slot_w.saturating_sub(self.p_sp.uc) / 2;
                    let px = (base_x + self.p_shift).min(p_slot_col + slot_w.saturating_sub(self.p_sp.uc));
                    let py = arena_start_row + arena_h.saturating_sub(self.p_sp.ur);
                    let (payload, _) = &self.p_sp.gfx[self.p_sp.idx % self.p_sp.gfx.len()];
                    buf.push_str(&format!("\x1b[{};{}H{}", py, px, payload));
                }
                self.p_dirty = false;
            }
            if self.e_dirty {
                if e_pose_changed && !self.full_clear {
                    if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=81,q=2\x1b\\"); }
                    let blanks = " ".repeat(slot_w);
                    for ar in 0..arena_h {
                        buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + ar, e_slot_col, blanks));
                    }
                }
                if !e_hide && !self.e_sp.gfx.is_empty() {
                    let base_x = e_slot_col + slot_w.saturating_sub(self.e_sp.uc) / 2;
                    let ex = base_x.saturating_sub(self.e_shift).max(e_slot_col);
                    let ey = arena_start_row + arena_h.saturating_sub(self.e_sp.ur);
                    let (payload, _) = &self.e_sp.gfx[self.e_sp.idx % self.e_sp.gfx.len()];
                    buf.push_str(&format!("\x1b[{};{}H{}", ey, ex, payload));
                }
                self.e_dirty = false;
            }
        } else {
            self.p_dirty = false;
            self.e_dirty = false;
        }

        self.full_clear = false;
        buf.push_str("\x1b[?2026l");
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();
    }
}

fn animate_wait(
    ui: &mut ArenaUi,
    out: &mut io::Stdout,
    ms: u64,
    banner: &str,
    team: &[Fighter],
    active_i: usize,
    enemy: &Fighter,
    weather: Weather,
    potions: u8,
    heals: u8,
    can_catch: bool,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> bool {
    let start = Instant::now();
    let dur = Duration::from_millis(ms);
    while start.elapsed() < dur {
        let bgm_lbl = if bgm.is_muted() { "OFF" } else { track.name() };
        ui.draw(out, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm_lbl, false);
        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        { return true; }
                        match k.code {
                            KeyCode::Char('m') | KeyCode::Char('M') => { bgm.toggle_mute(); ui.ui_dirty = true; }
                            KeyCode::Char('b') | KeyCode::Char('B') => {
                                let was_m = bgm.is_muted();
                                bgm.stop();
                                *track = track.next();
                                *bgm = BgmPlayer::start(*track, was_m);
                                ui.ui_dirty = true;
                            }
                            _ => {}
                        }
                    }
                    Event::Resize(_, _) => { ui.cache_dims = (0, 0); }
                    _ => {}
                }
            }
        }
    }
    false
}

fn wait_player_action(
    ui: &mut ArenaUi,
    out: &mut io::Stdout,
    banner: &str,
    team: &[Fighter],
    active_i: usize,
    enemy: &Fighter,
    weather: Weather,
    potions: u8,
    heals: u8,
    can_catch: bool,
    force_switch: bool,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> PlayerAction {
    ui.switch_menu = force_switch;
    ui.ui_dirty = true;
    loop {
        let bgm_lbl = if bgm.is_muted() { "OFF" } else { track.name() };
        ui.draw(out, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm_lbl, true);
        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q'))
                        { return PlayerAction::Quit; }

                        if ui.switch_menu {
                            match k.code {
                                KeyCode::Esc | KeyCode::Char('s') | KeyCode::Char('S') if !force_switch => {
                                    ui.switch_menu = false;
                                    ui.ui_dirty = true;
                                }
                                KeyCode::Char(c) if ('1'..='6').contains(&c) => {
                                    let idx = (c as usize) - ('1' as usize);
                                    if idx < team.len() && idx != active_i && team[idx].hp > 0 {
                                        ui.switch_menu = false;
                                        return PlayerAction::Switch(idx);
                                    }
                                }
                                _ => {}
                            }
                            continue;
                        }

                        match k.code {
                            KeyCode::Esc => return PlayerAction::Quit,
                            KeyCode::Char('1') => if team[active_i].moves.get(0).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(0); },
                            KeyCode::Char('2') => if team[active_i].moves.get(1).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(1); },
                            KeyCode::Char('3') => if team[active_i].moves.get(2).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(2); },
                            KeyCode::Char('4') => if team[active_i].moves.get(3).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(3); },
                            KeyCode::Char('5') => if potions > 0 && team[active_i].hp < team[active_i].max_hp { return PlayerAction::Heal; },
                            KeyCode::Char('6') => if heals > 0 && team[active_i].status != Status::None { return PlayerAction::Cure; },
                            KeyCode::Char('7') => if can_catch { return PlayerAction::Catch; },
                            KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Tab => {
                                if team.len() > 1 && team.iter().enumerate().any(|(i, m)| i != active_i && m.hp > 0) {
                                    ui.switch_menu = true;
                                    ui.ui_dirty = true;
                                }
                            }
                            KeyCode::Char('c') | KeyCode::Char('C') => {
                                let pf = &team[active_i];
                                let _ = spawn_play_cry(pf.id, pf.raw_slug.clone(), pf.cry_url.clone());
                            }
                            KeyCode::Char('m') | KeyCode::Char('M') => { bgm.toggle_mute(); ui.ui_dirty = true; }
                            KeyCode::Char('b') | KeyCode::Char('B') => {
                                let was_m = bgm.is_muted();
                                bgm.stop();
                                *track = track.next();
                                *bgm = BgmPlayer::start(*track, was_m);
                                ui.ui_dirty = true;
                            }
                            _ => {}
                        }
                    }
                    Event::Resize(_, _) => { ui.cache_dims = (0, 0); }
                    _ => {}
                }
            }
        }
    }
}

fn execute_move(
    p_atk: bool,
    m_idx: usize,
    team: &mut [Fighter],
    active_i: usize,
    enemy: &mut Fighter,
    weather: Weather,
    ui: &mut ArenaUi,
    out: &mut io::Stdout,
    banner: &str,
    potions: u8,
    heals: u8,
    can_catch: bool,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
    seed: &mut u32,
) -> bool {
    let mut next_rng = || -> u32 { *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); *seed >> 16 };
    let r = next_rng();

    let (atk_name, atk_col) = if p_atk { (team[active_i].name.clone(), team[active_i].color) } else { (enemy.name.clone(), enemy.color) };
    let blocked = {
        let atk = if p_atk { &mut team[active_i] } else { &mut *enemy };
        match atk.status {
            Status::Sleep(rem) if rem > 1 => { atk.status = Status::Sleep(rem - 1); Some(format!("{} is fast asleep!", atk.name)) }
            Status::Sleep(_) => { atk.status = Status::None; None }
            Status::Paralyze if r % 4 == 0 => Some(format!("{} is paralyzed and couldn't move!", atk.name)),
            _ => None,
        }
    };
    if let Some(msg) = blocked {
        ui.log(msg, atk_col);
        return animate_wait(ui, out, 650, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track);
    }

    let mv = {
        let atk = if p_atk { &mut team[active_i] } else { &mut *enemy };
        let idx = m_idx.min(atk.moves.len().saturating_sub(1));
        if atk.moves[idx].pp > 0 { atk.moves[idx].pp -= 1; }
        atk.moves[idx].clone()
    };

    let fx_w = term_dims().0.saturating_sub(8).clamp(24, 120);
    let mcol = type_rgb(&mv.mtype);
    for step in 0..4usize {
        let (ps, es) = if !mv.is_status && step < 2 {
            if p_atk { (3, 0) } else { (0, 3) }
        } else { (0, 0) };
        let beam = fx_beam(&mv.name, &mv.mtype, mv.is_status, p_atk, step, fx_w);
        ui.set_pose(false, false, ps, es, beam, mcol);
        if animate_wait(ui, out, 140, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track) {
            return true;
        }
    }

    if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
        ui.set_pose(false, false, 0, 0, format!("{} MISSED!", mv.name.to_uppercase()), (210, 210, 220));
        ui.log(format!("{} used {} — MISSED!", atk_name, mv.name), atk_col);
        return animate_wait(ui, out, 600, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track);
    }

    if mv.is_status {
        let mut msg = format!("{} used {}!", atk_name, mv.name);
        if mv.healing > 0 {
            let h = {
                let atk = if p_atk { &mut team[active_i] } else { &mut *enemy };
                let heal = (atk.max_hp * mv.healing / 100).max(25);
                atk.hp = (atk.hp + heal).min(atk.max_hp);
                heal
            };
            msg = format!("{} used {} and recovered +{} HP!", atk_name, mv.name, h);
        } else if !mv.stat_changes.is_empty() {
            let note = {
                let tgt = if mv.target_self == p_atk { &mut team[active_i] } else { &mut *enemy };
                let mut parts = Vec::new();
                for (sn, d) in &mv.stat_changes {
                    let idx = match sn.as_str() { "attack" => Some(0), "defense" => Some(1), "special-attack" => Some(2), "special-defense" => Some(3), "speed" => Some(4), _ => None };
                    if let Some(i) = idx {
                        tgt.stages[i] = (tgt.stages[i] + d).clamp(-6, 6);
                        parts.push(format!("{} {}{}", sn, if *d > 0 { "+" } else { "" }, d));
                    }
                }
                parts.join(", ")
            };
            msg = format!("{} used {} ({})!", atk_name, mv.name, note);
        } else {
            let def = if p_atk { &mut *enemy } else { &mut team[active_i] };
            if def.status == Status::None {
                match mv.ailment.as_str() {
                    "burn" => { def.status = Status::Burn; msg = format!("{} used {} -> {} was BURNED!", atk_name, mv.name, def.name); }
                    "paralysis" => { def.status = Status::Paralyze; msg = format!("{} used {} -> {} was PARALYZED!", atk_name, mv.name, def.name); }
                    "sleep" => { def.status = Status::Sleep(((r % 3) + 1) as u8); msg = format!("{} used {} -> {} fell ASLEEP!", atk_name, mv.name, def.name); }
                    "poison" => { def.status = Status::Poison(1); msg = format!("{} used {} -> {} was POISONED!", atk_name, mv.name, def.name); }
                    _ => {}
                }
            }
        }
        ui.set_pose(false, false, 0, 0, "✦ EFFECT APPLIED ✦".into(), mcol);
        ui.log(msg, atk_col);
        return animate_wait(ui, out, 650, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track);
    }

    let crit = r % 16 == 0;
    let roll = 0.85 + ((r % 16) as f32 * 0.01);
    let (mut dmg, eff, ab) = if p_atk {
        calc_dmg(&mv, &team[active_i], enemy, weather, crit, roll)
    } else {
        calc_dmg(&mv, enemy, &team[active_i], weather, crit, roll)
    };

    if let Some(ab_name) = ab {
        let def = if p_atk { &mut *enemy } else { &mut team[active_i] };
        if ab_name == "Flash Fire" { def.flash_fire = true; }
        else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
        ui.set_pose(false, false, 0, 0, format!("BLOCKED BY {}!", ab_name.to_uppercase()), (110, 235, 255));
        ui.log(format!("{}'s {} blocked {}!", def.name, ab_name, mv.name), (110, 235, 255));
        return animate_wait(ui, out, 650, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track);
    }

    if dmg > 0 {
        for blink in 0..3usize {
            let hide = blink % 2 == 0;
            ui.set_pose(!p_atk && hide, p_atk && hide, 0, 0, format!("✖  -{} HP!  ✖", dmg), (255, 95, 95));
            if animate_wait(ui, out, 120, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track) {
                return true;
            }
        }
    }

    let mut notes = String::new();
    {
        let def = if p_atk { &mut *enemy } else { &mut team[active_i] };
        if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 {
            if ability_is(def, "sturdy") { dmg = def.hp - 1; notes.push_str(" [Sturdy!]"); }
            else if def.item == HeldItem::FocusSash { def.item = HeldItem::None; dmg = def.hp - 1; notes.push_str(" [Focus Sash!]"); }
        }
        def.hp = (def.hp - dmg).max(0);
        if def.hp > 0 && def.item == HeldItem::SitrusBerry && def.hp * 2 <= def.max_hp {
            def.item = HeldItem::None;
            let bh = (def.max_hp / 4).max(30);
            def.hp = (def.hp + bh).min(def.max_hp);
            notes.push_str(&format!(" [Sitrus +{}]", bh));
        }
    }
    {
        let atk = if p_atk { &mut team[active_i] } else { &mut *enemy };
        if mv.drain > 0 && dmg > 0 {
            let heal = (dmg * mv.drain / 100).max(1);
            atk.hp = (atk.hp + heal).min(atk.max_hp);
            notes.push_str(&format!(" (+{} drain)", heal));
        } else if mv.drain < 0 && dmg > 0 {
            let rec = (dmg * (-mv.drain) / 100).max(1);
            atk.hp = (atk.hp - rec).max(0);
            notes.push_str(&format!(" (-{} recoil)", rec));
        }
        if atk.item == HeldItem::LifeOrb && dmg > 0 && atk.hp > 0 {
            let lo = (atk.max_hp / 10).max(1);
            atk.hp = (atk.hp - lo).max(0);
            notes.push_str(&format!(" (-{} Orb)", lo));
        }
    }

    let eff_tag = if eff >= 3.9 { " SUPER EFFECTIVE (4x)!" } else if eff >= 1.9 { " SUPER EFFECTIVE (2x)!" } else if eff == 0.0 { " NO EFFECT!" } else if eff <= 0.51 { " Not very effective..." } else { "" };
    let crit_tag = if crit && dmg > 0 { " CRIT!" } else { "" };
    ui.set_pose(false, false, 0, 0, format!("{} -> -{} HP!{}", mv.name.to_uppercase(), dmg, crit_tag), atk_col);
    ui.log(format!("{} used {} -> -{} HP{}{}{}", atk_name, mv.name, dmg, crit_tag, eff_tag, notes), atk_col);
    animate_wait(ui, out, 650, banner, team, active_i, enemy, weather, potions, heals, can_catch, bgm, track)
}

fn run_match_loop(
    out: &mut io::Stdout,
    banner: &str,
    team: &mut [Fighter],
    active_i: &mut usize,
    enemy: &mut Fighter,
    shiny_p: bool,
    shiny_e: bool,
    can_catch: bool,
    potions: &mut u8,
    heals: &mut u8,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> (MatchOutcome, u32) {
    let (p_sp, e_sp) = thread::scope(|s| {
        let h1 = s.spawn(|| SpritePack::load(&team[*active_i].data, true, shiny_p));
        let h2 = s.spawn(|| SpritePack::load(&enemy.data, false, shiny_e));
        (h1.join().unwrap(), h2.join().unwrap())
    });

    let mut ui = ArenaUi::new(p_sp, e_sp);
    let mut weather = Weather::None;
    let mut seed = rand_seed();
    let mut turn: u32 = 0;

    for p_side in [true, false] {
        let (nm, ab, col) = if p_side {
            (team[*active_i].name.clone(), team[*active_i].ability.clone(), team[*active_i].color)
        } else {
            (enemy.name.clone(), enemy.ability.clone(), enemy.color)
        };
        let low = ab.to_lowercase();
        if low.contains("drought") || low.contains("desolate land") {
            weather = Weather::Sun(6);
            ui.log(format!("{}'s {} intensified the sun!", nm, ab), col);
        } else if low.contains("drizzle") || low.contains("primordial sea") {
            weather = Weather::Rain(6);
            ui.log(format!("{}'s {} summoned heavy rain!", nm, ab), col);
        } else if low.contains("sand stream") {
            weather = Weather::Sand(6);
            ui.log(format!("{}'s {} whipped up a sandstorm!", nm, ab), col);
        } else if low.contains("intimidate") {
            let tgt = if p_side { &mut *enemy } else { &mut team[*active_i] };
            tgt.stages[0] = (tgt.stages[0] - 1).clamp(-6, 6);
            ui.log(format!("{}'s Intimidate cut {}'s Attack!", nm, tgt.name), col);
        }
    }
    ui.log(format!("A wild/rival {} appeared! Choose your move!", enemy.name), enemy.color);

    loop {
        if enemy.hp <= 0 {
            ui.set_pose(false, true, 0, 0, format!("★ {} FAINTED! VICTORY! ★", enemy.name), (90, 235, 115));
            let _ = animate_wait(&mut ui, out, 1300, banner, team, *active_i, enemy, weather, *potions, *heals, can_catch, bgm, track);
            return (MatchOutcome::Win, turn.max(1));
        }

        if team[*active_i].hp <= 0 {
            if !team.iter().any(|m| m.hp > 0) {
                ui.set_pose(true, false, 0, 0, "✖ ALL POKEMON FAINTED! DEFEAT! ✖".into(), (255, 95, 95));
                let _ = animate_wait(&mut ui, out, 1300, banner, team, *active_i, enemy, weather, *potions, *heals, can_catch, bgm, track);
                return (MatchOutcome::Loss, turn.max(1));
            }
            ui.log(format!("{} fainted! Pick your next Pokemon!", team[*active_i].name), (255, 110, 110));
            match wait_player_action(&mut ui, out, banner, team, *active_i, enemy, weather, *potions, *heals, can_catch, true, bgm, track) {
                PlayerAction::Switch(ni) => {
                    *active_i = ni;
                    ui.log(format!("Go, {}!", team[*active_i].name), team[*active_i].color);
                    let sp = SpritePack::load(&team[*active_i].data, true, shiny_p);
                    ui.swap_player_sprite(sp);
                    continue;
                }
                _ => return (MatchOutcome::Quit, turn),
            }
        }

        let action = wait_player_action(&mut ui, out, banner, team, *active_i, enemy, weather, *potions, *heals, can_catch, false, bgm, track);
        turn += 1;
        let e_mv = ai_pick_move(enemy, &team[*active_i], weather);

        match action {
            PlayerAction::Quit => return (MatchOutcome::Quit, turn),
            PlayerAction::Switch(ni) => {
                *active_i = ni;
                ui.log(format!("Switched in {}!", team[*active_i].name), team[*active_i].color);
                let sp = SpritePack::load(&team[*active_i].data, true, shiny_p);
                ui.swap_player_sprite(sp);
                if execute_move(false, e_mv, team, *active_i, enemy, weather, &mut ui, out, banner, *potions, *heals, can_catch, bgm, track, &mut seed) {
                    return (MatchOutcome::Quit, turn);
                }Here is **Step 2: `src/battle.rs`** (complete, comment-free, zero warnings on Windows & Termux).

It brings the exact same razor-sharp **Sixel/Kitty pixel animation engine** from `pokefact <name> --animate` into both **`--battle`** and **`--tower`**:
* **Live Dual-Sprite Pixel Animations:** Player (back sprite) and Opponent (front sprite) run independently at their native GIF frame rates using exact integer nearest-neighbor scaling + opaque Sixel/Kitty frames—zero half-block mush and zero flicker while navigating menus or executing attacks.
* **Crisp Combat FX:** Smooth attack lunges, type-colored projectile bars, defender impact blink, status/heal hops, KO clears, dynamic terminal-resize rebaking (works in maximized or compact windows), and automatic half-block fallback on Termux.
* **Complete Ranked `--battle` & 7-Floor + Endless `--tower`:** Full move/ability/weather/status/stage mechanics, live `[M]` Mute & `[B]` Track controls, `--box` team support, between-floor roguelike relics, and persistent streak/tower/history logs.

---

### Step 2: Replace `src/battle.rs`

Open **`src/battle.rs`** on **github.com/c0zyblaster1/pokefact**, select all, paste the complete file below, and commit:

```rust
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{self, Cursor, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::audio::{auto_select_track, BgmPlayer, BgmTrack};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_opaque, fetch_animated_form_frames, render_image_halfblock,
    resize_hq, scale_pixel_art_for_gfx,
};
use crate::{
    center_str, defensive_multipliers, fetch_pokemon, get_stat, gmax_signature_move, hp_bar,
    pad_right, rand_seed, signature_move_for_type, spawn_play_cry, term_dims, type_rgb, wrap_text,
    Rgb,
};

#[derive(Clone)]
pub struct BattleMove {
    pub name: String,
    pub mtype: String,
    pub power: i32,
    pub accuracy: i32,
    pub pp: i32,
    pub max_pp: i32,
    pub is_physical: bool,
    pub is_status: bool,
    pub priority: i32,
    pub drain: i32,
    pub healing: i32,
    pub ailment: String,
    pub target_self: bool,
    pub stat_changes: Vec<(String, i32)>,
}

struct MoveSpec {
    slug: &'static str,
    name: &'static str,
    mtype: &'static str,
    power: i32,
    acc: i32,
    pp: i32,
    phys: bool,
    status: bool,
    prio: i32,
    drain: i32,
    heal: i32,
    ailment: &'static str,
    target_self: bool,
    boosts: &'static [(&'static str, i32)],
}

const MOVE_DB: &[MoveSpec] = &[
    MoveSpec { slug: "flare-blitz", name: "Flare Blitz", mtype: "Fire", power: 120, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: -33, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "v-create", name: "V-Create", mtype: "Fire", power: 180, acc: 95, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "pyro-ball", name: "Pyro Ball", mtype: "Fire", power: 120, acc: 90, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "sacred-fire", name: "Sacred Fire", mtype: "Fire", power: 100, acc: 95, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "blaze-kick", name: "Blaze Kick", mtype: "Fire", power: 85, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "fire-punch", name: "Fire Punch", mtype: "Fire", power: 75, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "flamethrower", name: "Flamethrower", mtype: "Fire", power: 90, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "fire-blast", name: "Fire Blast", mtype: "Fire", power: 110, acc: 85, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "overheat", name: "Overheat", mtype: "Fire", power: 130, acc: 90, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "heat-wave", name: "Heat Wave", mtype: "Fire", power: 95, acc: 90, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "fiery-dance", name: "Fiery Dance", mtype: "Fire", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "lava-plume", name: "Lava Plume", mtype: "Fire", power: 80, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "will-o-wisp", name: "Will-O-Wisp", mtype: "Fire", power: 0, acc: 85, pp: 15, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "burn", target_self: false, boosts: &[] },

    MoveSpec { slug: "wave-crash", name: "Wave Crash", mtype: "Water", power: 120, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: -33, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "liquidation", name: "Liquidation", mtype: "Water", power: 85, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "waterfall", name: "Waterfall", mtype: "Water", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "crabhammer", name: "Crabhammer", mtype: "Water", power: 100, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "surging-strikes", name: "Surging Strikes", mtype: "Water", power: 85, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "jet-punch", name: "Jet Punch", mtype: "Water", power: 60, acc: 100, pp: 15, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "aqua-jet", name: "Aqua Jet", mtype: "Water", power: 40, acc: 100, pp: 20, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "origin-pulse", name: "Origin Pulse", mtype: "Water", power: 110, acc: 85, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "hydro-pump", name: "Hydro Pump", mtype: "Water", power: 110, acc: 80, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "surf", name: "Surf", mtype: "Water", power: 90, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "scald", name: "Scald", mtype: "Water", power: 80, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "hydro-steam", name: "Hydro Steam", mtype: "Water", power: 80, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "muddy-water", name: "Muddy Water", mtype: "Water", power: 90, acc: 85, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },

    MoveSpec { slug: "wood-hammer", name: "Wood Hammer", mtype: "Grass", power: 120, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: -33, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "power-whip", name: "Power Whip", mtype: "Grass", power: 120, acc: 85, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "leaf-blade", name: "Leaf Blade", mtype: "Grass", power: 90, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "seed-bomb", name: "Seed Bomb", mtype: "Grass", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "horn-leech", name: "Horn Leech", mtype: "Grass", power: 75, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 50, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "flower-trick", name: "Flower Trick", mtype: "Grass", power: 75, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "leaf-storm", name: "Leaf Storm", mtype: "Grass", power: 130, acc: 90, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "energy-ball", name: "Energy Ball", mtype: "Grass", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "giga-drain", name: "Giga Drain", mtype: "Grass", power: 75, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 50, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "spore", name: "Spore", mtype: "Grass", power: 0, acc: 100, pp: 15, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "sleep", target_self: false, boosts: &[] },
    MoveSpec { slug: "sleep-powder", name: "Sleep Powder", mtype: "Grass", power: 0, acc: 75, pp: 15, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "sleep", target_self: false, boosts: &[] },
    MoveSpec { slug: "synthesis", name: "Synthesis", mtype: "Grass", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },

    MoveSpec { slug: "volt-tackle", name: "Volt Tackle", mtype: "Electric", power: 120, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: -33, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "fusion-bolt", name: "Fusion Bolt", mtype: "Electric", power: 100, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "plasma-fists", name: "Plasma Fists", mtype: "Electric", power: 100, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "supercell-slam", name: "Supercell Slam", mtype: "Electric", power: 100, acc: 95, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "wild-charge", name: "Wild Charge", mtype: "Electric", power: 90, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: -25, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "zing-zap", name: "Zing Zap", mtype: "Electric", power: 80, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "thunder-punch", name: "Thunder Punch", mtype: "Electric", power: 75, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "electro-drift", name: "Electro Drift", mtype: "Electric", power: 100, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "thunderbolt", name: "Thunderbolt", mtype: "Electric", power: 90, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "thunder", name: "Thunder", mtype: "Electric", power: 110, acc: 70, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "discharge", name: "Discharge", mtype: "Electric", power: 80, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "volt-switch", name: "Volt Switch", mtype: "Electric", power: 70, acc: 100, pp: 20, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "thunder-wave", name: "Thunder Wave", mtype: "Electric", power: 0, acc: 90, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "paralysis", target_self: false, boosts: &[] },

    MoveSpec { slug: "glacial-lance", name: "Glacial Lance", mtype: "Ice", power: 120, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "icicle-crash", name: "Icicle Crash", mtype: "Ice", power: 85, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "ice-spinner", name: "Ice Spinner", mtype: "Ice", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "triple-axel", name: "Triple Axel", mtype: "Ice", power: 95, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "ice-punch", name: "Ice Punch", mtype: "Ice", power: 75, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "ice-shard", name: "Ice Shard", mtype: "Ice", power: 40, acc: 100, pp: 30, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "ice-beam", name: "Ice Beam", mtype: "Ice", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "blizzard", name: "Blizzard", mtype: "Ice", power: 110, acc: 70, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "freeze-dry", name: "Freeze-Dry", mtype: "Ice", power: 70, acc: 100, pp: 20, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },

    MoveSpec { slug: "close-combat", name: "Close Combat", mtype: "Fighting", power: 120, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "high-jump-kick", name: "High Jump Kick", mtype: "Fighting", power: 130, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "superpower", name: "Superpower", mtype: "Fighting", power: 120, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "collision-course", name: "Collision Course", mtype: "Fighting", power: 100, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "sacred-sword", name: "Sacred Sword", mtype: "Fighting", power: 90, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "drain-punch", name: "Drain Punch", mtype: "Fighting", power: 75, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 50, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "brick-break", name: "Brick Break", mtype: "Fighting", power: 75, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "mach-punch", name: "Mach Punch", mtype: "Fighting", power: 40, acc: 100, pp: 30, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "aura-sphere", name: "Aura Sphere", mtype: "Fighting", power: 80, acc: 100, pp: 20, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "focus-blast", name: "Focus Blast", mtype: "Fighting", power: 120, acc: 70, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "vacuum-wave", name: "Vacuum Wave", mtype: "Fighting", power: 40, acc: 100, pp: 30, phys: false, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "bulk-up", name: "Bulk Up", mtype: "Fighting", power: 0, acc: 100, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("attack", 1), ("defense", 1)] },

    MoveSpec { slug: "gunk-shot", name: "Gunk Shot", mtype: "Poison", power: 120, acc: 80, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "poison-jab", name: "Poison Jab", mtype: "Poison", power: 80, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "cross-poison", name: "Cross Poison", mtype: "Poison", power: 70, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "sludge-wave", name: "Sludge Wave", mtype: "Poison", power: 95, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "sludge-bomb", name: "Sludge Bomb", mtype: "Poison", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "toxic", name: "Toxic", mtype: "Poison", power: 0, acc: 90, pp: 10, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "poison", target_self: false, boosts: &[] },

    MoveSpec { slug: "headlong-rush", name: "Headlong Rush", mtype: "Ground", power: 120, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "precipice-blades", name: "Precipice Blades", mtype: "Ground", power: 120, acc: 85, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "earthquake", name: "Earthquake", mtype: "Ground", power: 100, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "high-horsepower", name: "High Horsepower", mtype: "Ground", power: 95, acc: 95, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "drill-run", name: "Drill Run", mtype: "Ground", power: 80, acc: 95, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "stomping-tantrum", name: "Stomping Tantrum", mtype: "Ground", power: 75, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "earth-power", name: "Earth Power", mtype: "Ground", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "scorching-sands", name: "Scorching Sands", mtype: "Ground", power: 70, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },

    MoveSpec { slug: "dragon-ascent", name: "Dragon Ascent", mtype: "Flying", power: 120, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "brave-bird", name: "Brave Bird", mtype: "Flying", power: 120, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: -33, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "acrobatics", name: "Acrobatics", mtype: "Flying", power: 85, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dual-wingbeat", name: "Dual Wingbeat", mtype: "Flying", power: 80, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "drill-peck", name: "Drill Peck", mtype: "Flying", power: 80, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "oblivion-wing", name: "Oblivion Wing", mtype: "Flying", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 75, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "hurricane", name: "Hurricane", mtype: "Flying", power: 110, acc: 70, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "bleakwind-storm", name: "Bleakwind Storm", mtype: "Flying", power: 100, acc: 80, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "air-slash", name: "Air Slash", mtype: "Flying", power: 75, acc: 95, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "roost", name: "Roost", mtype: "Flying", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },

    MoveSpec { slug: "psychic-fangs", name: "Psychic Fangs", mtype: "Psychic", power: 85, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "zen-headbutt", name: "Zen Headbutt", mtype: "Psychic", power: 80, acc: 90, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "psycho-cut", name: "Psycho Cut", mtype: "Psychic", power: 70, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "psystrike", name: "Psystrike", mtype: "Psychic", power: 100, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "photon-geyser", name: "Photon Geyser", mtype: "Psychic", power: 100, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "psychic", name: "Psychic", mtype: "Psychic", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "psyshock", name: "Psyshock", mtype: "Psychic", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "lumina-crash", name: "Lumina Crash", mtype: "Psychic", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "calm-mind", name: "Calm Mind", mtype: "Psychic", power: 0, acc: 100, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("special-attack", 1), ("special-defense", 1)] },
    MoveSpec { slug: "agility", name: "Agility", mtype: "Psychic", power: 0, acc: 100, pp: 30, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("speed", 2)] },
    MoveSpec { slug: "hypnosis", name: "Hypnosis", mtype: "Psychic", power: 0, acc: 60, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "sleep", target_self: false, boosts: &[] },

    MoveSpec { slug: "megahorn", name: "Megahorn", mtype: "Bug", power: 120, acc: 85, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "first-impression", name: "First Impression", mtype: "Bug", power: 90, acc: 100, pp: 10, phys: true, status: false, prio: 2, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "leech-life", name: "Leech Life", mtype: "Bug", power: 80, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 50, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "x-scissor", name: "X-Scissor", mtype: "Bug", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "u-turn", name: "U-Turn", mtype: "Bug", power: 70, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "bug-buzz", name: "Bug Buzz", mtype: "Bug", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "pollen-puff", name: "Pollen Puff", mtype: "Bug", power: 90, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "quiver-dance", name: "Quiver Dance", mtype: "Bug", power: 0, acc: 100, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("special-attack", 1), ("special-defense", 1), ("speed", 1)] },

    MoveSpec { slug: "head-smash", name: "Head Smash", mtype: "Rock", power: 150, acc: 80, pp: 5, phys: true, status: false, prio: 0, drain: -50, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "diamond-storm", name: "Diamond Storm", mtype: "Rock", power: 100, acc: 95, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "stone-edge", name: "Stone Edge", mtype: "Rock", power: 100, acc: 80, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "rock-slide", name: "Rock Slide", mtype: "Rock", power: 75, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "accelerock", name: "Accelerock", mtype: "Rock", power: 40, acc: 100, pp: 20, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "power-gem", name: "Power Gem", mtype: "Rock", power: 80, acc: 100, pp: 20, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "meteor-beam", name: "Meteor Beam", mtype: "Rock", power: 120, acc: 90, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },

    MoveSpec { slug: "poltergeist", name: "Poltergeist", mtype: "Ghost", power: 110, acc: 90, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "rage-fist", name: "Rage Fist", mtype: "Ghost", power: 100, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "spectral-thief", name: "Spectral Thief", mtype: "Ghost", power: 90, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "phantom-force", name: "Phantom Force", mtype: "Ghost", power: 90, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "shadow-claw", name: "Shadow Claw", mtype: "Ghost", power: 70, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "shadow-sneak", name: "Shadow Sneak", mtype: "Ghost", power: 40, acc: 100, pp: 30, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "astral-barrage", name: "Astral Barrage", mtype: "Ghost", power: 120, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "moongeist-beam", name: "Moongeist Beam", mtype: "Ghost", power: 100, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "shadow-ball", name: "Shadow Ball", mtype: "Ghost", power: 80, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },

    MoveSpec { slug: "outrage", name: "Outrage", mtype: "Dragon", power: 120, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "glaive-rush", name: "Glaive Rush", mtype: "Dragon", power: 120, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dragon-darts", name: "Dragon Darts", mtype: "Dragon", power: 100, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dragon-claw", name: "Dragon Claw", mtype: "Dragon", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "draco-meteor", name: "Draco Meteor", mtype: "Dragon", power: 130, acc: 90, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "roar-of-time", name: "Roar of Time", mtype: "Dragon", power: 150, acc: 90, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "spacial-rend", name: "Spacial Rend", mtype: "Dragon", power: 100, acc: 95, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dynamax-cannon", name: "Dynamax Cannon", mtype: "Dragon", power: 100, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "clanging-scales", name: "Clanging Scales", mtype: "Dragon", power: 110, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dragon-pulse", name: "Dragon Pulse", mtype: "Dragon", power: 85, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dragon-dance", name: "Dragon Dance", mtype: "Dragon", power: 0, acc: 100, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("attack", 1), ("speed", 1)] },

    MoveSpec { slug: "wicked-blow", name: "Wicked Blow", mtype: "Dark", power: 95, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "kowtow-cleave", name: "Kowtow Cleave", mtype: "Dark", power: 85, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "knock-off", name: "Knock Off", mtype: "Dark", power: 85, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "darkest-lariat", name: "Darkest Lariat", mtype: "Dark", power: 85, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "crunch", name: "Crunch", mtype: "Dark", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "sucker-punch", name: "Sucker Punch", mtype: "Dark", power: 70, acc: 100, pp: 5, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "night-slash", name: "Night Slash", mtype: "Dark", power: 70, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "fiery-wrath", name: "Fiery Wrath", mtype: "Dark", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "night-daze", name: "Night Daze", mtype: "Dark", power: 85, acc: 95, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dark-pulse", name: "Dark Pulse", mtype: "Dark", power: 80, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "nasty-plot", name: "Nasty Plot", mtype: "Dark", power: 0, acc: 100, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("special-attack", 2)] },

    MoveSpec { slug: "gigaton-hammer", name: "Gigaton Hammer", mtype: "Steel", power: 160, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "behemoth-blade", name: "Behemoth Blade", mtype: "Steel", power: 100, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "behemoth-bash", name: "Behemoth Bash", mtype: "Steel", power: 100, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "sunsteel-strike", name: "Sunsteel Strike", mtype: "Steel", power: 100, acc: 100, pp: 5, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "meteor-mash", name: "Meteor Mash", mtype: "Steel", power: 90, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "iron-head", name: "Iron Head", mtype: "Steel", power: 80, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "heavy-slam", name: "Heavy Slam", mtype: "Steel", power: 90, acc: 100, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "bullet-punch", name: "Bullet Punch", mtype: "Steel", power: 40, acc: 100, pp: 30, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "make-it-rain", name: "Make It Rain", mtype: "Steel", power: 120, acc: 100, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "tachyon-cutter", name: "Tachyon Cutter", mtype: "Steel", power: 100, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "flash-cannon", name: "Flash Cannon", mtype: "Steel", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "iron-defense", name: "Iron Defense", mtype: "Steel", power: 0, acc: 100, pp: 15, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("defense", 2)] },

    MoveSpec { slug: "play-rough", name: "Play Rough", mtype: "Fairy", power: 90, acc: 90, pp: 10, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "spirit-break", name: "Spirit Break", mtype: "Fairy", power: 75, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "fleur-cannon", name: "Fleur Cannon", mtype: "Fairy", power: 130, acc: 90, pp: 5, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "moonblast", name: "Moonblast", mtype: "Fairy", power: 95, acc: 100, pp: 15, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "dazzling-gleam", name: "Dazzling Gleam", mtype: "Fairy", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "draining-kiss", name: "Draining Kiss", mtype: "Fairy", power: 50, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 75, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "moonlight", name: "Moonlight", mtype: "Fairy", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },

    MoveSpec { slug: "extreme-speed", name: "Extreme Speed", mtype: "Normal", power: 80, acc: 100, pp: 5, phys: true, status: false, prio: 2, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "double-edge", name: "Double-Edge", mtype: "Normal", power: 120, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: -33, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "body-slam", name: "Body Slam", mtype: "Normal", power: 85, acc: 100, pp: 15, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "facade", name: "Facade", mtype: "Normal", power: 70, acc: 100, pp: 20, phys: true, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "quick-attack", name: "Quick Attack", mtype: "Normal", power: 40, acc: 100, pp: 30, phys: true, status: false, prio: 1, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "boomburst", name: "Boomburst", mtype: "Normal", power: 140, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "judgment", name: "Judgment", mtype: "Normal", power: 100, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "hyper-voice", name: "Hyper Voice", mtype: "Normal", power: 90, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "tri-attack", name: "Tri Attack", mtype: "Normal", power: 80, acc: 100, pp: 10, phys: false, status: false, prio: 0, drain: 0, heal: 0, ailment: "", target_self: false, boosts: &[] },
    MoveSpec { slug: "swords-dance", name: "Swords Dance", mtype: "Normal", power: 0, acc: 100, pp: 20, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("attack", 2)] },
    MoveSpec { slug: "shell-smash", name: "Shell Smash", mtype: "Normal", power: 0, acc: 100, pp: 15, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "", target_self: true, boosts: &[("attack", 2), ("special-attack", 2), ("speed", 2)] },
    MoveSpec { slug: "recover", name: "Recover", mtype: "Normal", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },
    MoveSpec { slug: "soft-boiled", name: "Soft-Boiled", mtype: "Normal", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },
    MoveSpec { slug: "slack-off", name: "Slack Off", mtype: "Normal", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },
    MoveSpec { slug: "milk-drink", name: "Milk Drink", mtype: "Normal", power: 0, acc: 100, pp: 5, phys: false, status: true, prio: 0, drain: 0, heal: 50, ailment: "", target_self: true, boosts: &[] },
    MoveSpec { slug: "glare", name: "Glare", mtype: "Normal", power: 0, acc: 100, pp: 30, phys: false, status: true, prio: 0, drain: 0, heal: 0, ailment: "paralysis", target_self: false, boosts: &[] },
];

fn spec_to_move(s: &MoveSpec) -> BattleMove {
    BattleMove {
        name: s.name.to_string(),
        mtype: s.mtype.to_string(),
        power: s.power,
        accuracy: s.acc,
        pp: s.pp,
        max_pp: s.pp,
        is_physical: s.phys,
        is_status: s.status,
        priority: s.prio,
        drain: s.drain,
        healing: s.heal,
        ailment: s.ailment.to_string(),
        target_self: s.target_self,
        stat_changes: s.boosts.iter().map(|&(k, v)| (k.to_string(), v)).collect(),
    }
}

pub fn build_optimal_movepool(data: &Value, types: &[String], atk: i32, spa: i32, allow_gmax: bool) -> Vec<BattleMove> {
    let prefer_phys = atk >= spa;
    let mixed = (atk - spa).abs() <= 24;
    let raw_slug = data["raw_slug"].as_str().unwrap_or("");
    let learnset: HashSet<String> = data["all_learnset"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_lowercase())).collect())
        .unwrap_or_default();

    let mut chosen: Vec<BattleMove> = Vec::new();
    let mut used_names: HashSet<String> = HashSet::new();

    if allow_gmax {
        if let Some(pt) = types.first() {
            if let Some((gn, gt, gp)) = gmax_signature_move(raw_slug, pt) {
                used_names.insert(gn.to_string());
                chosen.push(BattleMove {
                    name: gn.to_string(),
                    mtype: gt.to_string(),
                    power: gp,
                    accuracy: 100,
                    pp: 5,
                    max_pp: 5,
                    is_physical: prefer_phys,
                    is_status: false,
                    priority: 0,
                    drain: 0,
                    healing: 0,
                    ailment: String::new(),
                    target_self: false,
                    stat_changes: vec![],
                });
            }
        }
    }

    let score_attack = |s: &MoveSpec, is_stab: bool| -> i32 {
        let mut sc = (s.power as f32 * (s.acc as f32 / 100.0)) as i32;
        if is_stab { sc += 45; }
        let stat_fit = if s.phys == prefer_phys { 35 } else if mixed { 10 } else { -40 };
        sc += stat_fit;
        if s.drain > 0 { sc += 14; }
        if s.drain < 0 { sc -= 8; }
        if s.prio > 0 { sc += 15; }
        sc
    };

    for t in types {
        if chosen.len() >= 4 { break; }
        let best = MOVE_DB.iter()
            .filter(|s| !s.status && s.mtype.eq_ignore_ascii_case(t) && learnset.contains(s.slug) && !used_names.contains(s.name))
            .max_by_key(|s| score_attack(s, true));
        if let Some(s) = best {
            used_names.insert(s.name.to_string());
            chosen.push(spec_to_move(s));
        }
    }

    let mut coverage: Vec<(&MoveSpec, i32)> = MOVE_DB.iter()
        .filter(|s| !s.status && learnset.contains(s.slug) && !used_names.contains(s.name))
        .map(|s| {
            let stab = types.iter().any(|t| t.eq_ignore_ascii_case(s.mtype));
            let dup_type = chosen.iter().any(|c| !c.is_status && c.mtype.eq_ignore_ascii_case(s.mtype));
            let mut sc = score_attack(s, stab);
            if dup_type { sc -= 35; }
            (s, sc)
        })
        .collect();
    coverage.sort_by(|a, b| b.1.cmp(&a.1));

    let best_status = MOVE_DB.iter()
        .filter(|s| s.status && learnset.contains(s.slug) && !used_names.contains(s.name))
        .max_by_key(|s| {
            if s.heal > 0 { 110 }
            else if s.target_self {
                let good_boost = s.boosts.iter().any(|&(k, _)| {
                    (prefer_phys && k == "attack") || (!prefer_phys && k == "special-attack") || k == "speed"
                });
                if good_boost { 125 } else { 75 }
            } else if s.ailment == "sleep" { 105 }
            else if s.ailment == "burn" || s.ailment == "paralysis" { 95 }
            else { 80 }
        });

    let target_attacks = if best_status.is_some() { 3 } else { 4 };
    for (s, _) in coverage {
        if chosen.len() >= target_attacks { break; }
        if used_names.insert(s.name.to_string()) {
            chosen.push(spec_to_move(s));
        }
    }
    if chosen.len() < 4 {
        if let Some(s) = best_status {
            if used_names.insert(s.name.to_string()) {
                chosen.push(spec_to_move(s));
            }
        }
    }

    let mut fb_idx = 0usize;
    let fallback_types = ["Normal", "Fighting", "Dark", "Ground", "Ice", "Electric"];
    while chosen.len() < 4 {
        let t = types.get(fb_idx).map(|s| s.as_str()).unwrap_or(fallback_types[fb_idx % fallback_types.len()]);
        fb_idx += 1;
        let mname = signature_move_for_type(t, prefer_phys);
        if used_names.insert(mname.to_string()) {
            chosen.push(BattleMove {
                name: mname.to_string(),
                mtype: t.to_string(),
                power: 85,
                accuracy: 100,
                pp: 15,
                max_pp: 15,
                is_physical: prefer_phys,
                is_status: false,
                priority: 0,
                drain: 0,
                healing: 0,
                ailment: String::new(),
                target_self: false,
                stat_changes: vec![],
            });
        } else {
            let generic = format!("Strike {}", chosen.len() + 1);
            used_names.insert(generic.clone());
            chosen.push(BattleMove {
                name: generic,
                mtype: "Normal".into(),
                power: 75,
                accuracy: 100,
                pp: 20,
                max_pp: 20,
                is_physical: prefer_phys,
                is_status: false,
                priority: 0,
                drain: 0,
                healing: 0,
                ailment: String::new(),
                target_self: false,
                stat_changes: vec![],
            });
        }
    }
    chosen
}

#[derive(Clone, Copy, PartialEq)]
enum Status { None, Burn, Paralyze, Sleep(u8), Poison(u8) }

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Status::None => "",
            Status::Burn => " [BRN]",
            Status::Paralyze => " [PAR]",
            Status::Sleep(_) => " [SLP]",
            Status::Poison(_) => " [PSN]",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Weather { None, Sun(u8), Rain(u8), Sand(u8) }

impl Weather {
    fn tag(self) -> &'static str {
        match self {
            Weather::None => "CLEAR",
            Weather::Sun(_) => "SUN",
            Weather::Rain(_) => "RAIN",
            Weather::Sand(_) => "SAND",
        }
    }
}

#[derive(Clone)]
struct Fighter {
    data: Value,
    id: i64,
    name: String,
    raw_slug: String,
    cry_url: String,
    types: Vec<String>,
    ability: String,
    color: Rgb,
    hp: i32,
    max_hp: i32,
    atk: i32,
    def: i32,
    spa: i32,
    spd: i32,
    spe: i32,
    stages: [i32; 5],
    status: Status,
    flash_fire: bool,
    moves: Vec<BattleMove>,
    raw_frames: Vec<(DynamicImage, u64)>,
}

impl Fighter {
    fn build(data: Value, is_player: bool, shiny: bool, stat_mult: f32) -> Self {
        let id = data["id"].as_i64().unwrap_or(0);
        let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
        let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
        let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();
        let is_gmax = data["is_gmax"].as_bool().unwrap_or(false);
        let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
        let ability = data["abilities"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("Inner Focus").replace(" (Hidden)", "");
        let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
        let color = if shiny { (255, 215, 70) } else { type_rgb(types.first().map(|s| s.as_str()).unwrap_or("cyan")) };

        let (hp_b, atk_b, def_b, spa_b, spd_b, spe_b) = (
            get_stat(&stats, "HP"), get_stat(&stats, "Attack"), get_stat(&stats, "Defense"),
            get_stat(&stats, "Sp. Atk"), get_stat(&stats, "Sp. Def"), get_stat(&stats, "Speed"),
        );
        let base_hp = ((hp_b * 2 + 125) as f32 * 1.25 * stat_mult).round() as i32;
        let max_hp = if is_gmax { (base_hp as f32 * 1.25).round() as i32 } else { base_hp };
        let scale = |b: i32| -> i32 { (((b * 2 + 36) as f32) * stat_mult).round().max(20.0) as i32 };
        let (atk, spa) = (scale(atk_b), scale(spa_b));
        let moves = build_optimal_movepool(&data, &types, atk, spa, true);
        let raw_frames = fetch_animated_form_frames(&data, is_player, shiny, 36);

        Self {
            data, id, name, raw_slug, cry_url, types, ability, color,
            hp: max_hp, max_hp, atk, spa,
            def: scale(def_b), spd: scale(spd_b), spe: scale(spe_b),
            stages: [0; 5], status: Status::None, flash_fire: false,
            moves, raw_frames,
        }
    }

    fn ability_is(&self, key: &str) -> bool { self.ability.to_lowercase().contains(key) }
}

#[derive(Clone, Copy, Default)]
struct TowerRelics {
    atk_pct: i32,
    hp_pct: i32,
    spe_pct: i32,
    crit_bonus: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Pose {
    hide: bool,
    shift: usize,
    hop: usize,
}

impl Default for Pose {
    fn default() -> Self { Self { hide: false, shift: 0, hop: 0 } }
}

struct BattleScreenGuard { used_stty: bool }

impl BattleScreenGuard {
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

impl Drop for BattleScreenGuard {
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

struct ArenaGfx {
    proto: Option<(bool, bool)>,
    cache_key: (usize, usize, String, String),
    use_gfx: bool,
    uc1: usize,
    ur1: usize,
    uc2: usize,
    ur2: usize,
    gfx1: Vec<(String, u64)>,
    gfx2: Vec<(String, u64)>,
    hb1: Vec<(usize, Vec<String>, u64)>,
    hb2: Vec<(usize, Vec<String>, u64)>,
    f1_idx: usize,
    f2_idx: usize,
    next_f1: Instant,
    next_f2: Instant,
    prev_p1: Pose,
    prev_p2: Pose,
    full_clear: bool,
}

impl ArenaGfx {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            proto: detect_terminal_gfx(),
            cache_key: (0, 0, String::new(), String::new()),
            use_gfx: false,
            uc1: 1, ur1: 1, uc2: 1, ur2: 1,
            gfx1: vec![], gfx2: vec![],
            hb1: vec![], hb2: vec![],
            f1_idx: 0, f2_idx: 0,
            next_f1: now, next_f2: now,
            prev_p1: Pose::default(),
            prev_p2: Pose::default(),
            full_clear: true,
        }
    }

    fn invalidate(&mut self) {
        self.cache_key = (0, 0, String::new(), String::new());
        self.full_clear = true;
    }
}

fn bake_battle_gfx(
    frames: &[(DynamicImage, u64)],
    slot_w: usize,
    arena_h: usize,
    is_kitty: bool,
    is_sixel: bool,
    kitty_id: u32,
) -> (usize, usize, Vec<(String, u64)>) {
    if frames.is_empty() || (!is_kitty && !is_sixel) { return (1, 1, vec![]); }
    let safe_cols = slot_w.saturating_sub(3).max(6);
    let safe_rows = arena_h.saturating_sub(1).max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let max_px_w = (safe_cols as u32) * cell_w;
    let max_px_h = (safe_rows as u32) * cell_h;

    let first_r = scale_pixel_art_for_gfx(&frames[0].0, max_px_w, max_px_h);
    let (rw, rh) = first_r.dimensions();
    let used_cols = ((rw + cell_w - 1) / cell_w).clamp(1, safe_cols as u32) as usize;
    let used_rows = ((rh + cell_h - 1) / cell_h).clamp(1, safe_rows as u32) as usize;
    let bg: Rgb = if env::var("WT_SESSION").is_ok() { (12, 12, 12) } else { (0, 0, 0) };

    let encoded: Vec<(String, u64)> = thread::scope(|s| {
        let hs: Vec<_> = frames.iter().map(|(im, delay)| {
            let d = *delay;
            s.spawn(move || {
                let mut resized = scale_pixel_art_for_gfx(im, max_px_w, max_px_h);
                if resized.width() != rw || resized.height() != rh {
                    resized = DynamicImage::ImageRgba8(resized)
                        .resize_exact(rw, rh, FilterType::Nearest)
                        .to_rgba8();
                }
                let payload = if is_kitty {
                    let mut png_buf = Vec::new();
                    let mut out = String::new();
                    if DynamicImage::ImageRgba8(resized).write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png).is_ok() {
                        let b64 = STANDARD.encode(&png_buf);
                        let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
                        out.push_str(&format!("\x1b_Ga=d,d=i,i={},q=2\x1b\\", kitty_id));
                        for (i, ch) in chunks.iter().enumerate() {
                            let more = usize::from(i + 1 < chunks.len());
                            let st = std::str::from_utf8(ch).unwrap_or("");
                            if i == 0 {
                                out.push_str(&format!("\x1b_Ga=T,f=100,i={},q=2,c={},r={},m={};{}\x1b\\", kitty_id, used_cols, used_rows, more, st));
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
        }).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).filter(|(p, _)| !p.is_empty()).collect()
    });
    (used_cols, used_rows, encoded)
}

fn bake_battle_hb(frames: &[(DynamicImage, u64)], slot_w: usize, arena_h: usize) -> Vec<(usize, Vec<String>, u64)> {
    if frames.is_empty() { return vec![(6, vec!["[Art]".into()], 160)]; }
    let mw = slot_w.saturating_sub(2).max(6) as u32;
    let mh = (arena_h.max(3) * 2) as u32;
    let (rw, rh) = frames[0].0.dimensions();
    let (fw, fh) = if rw <= mw && rh <= mh {
        let k = (mw / rw.max(1)).min(mh / rh.max(1)).clamp(1, 2);
        ((rw * k).clamp(4, mw), ((((rh * k) + 1) / 2) * 2).clamp(4, mh))
    } else {
        let sc = (mw as f32 / rw.max(1) as f32).min(mh as f32 / rh.max(1) as f32);
        (((rw as f32 * sc).round() as u32).clamp(4, mw), ((((rh as f32 * sc).round() as u32 + 1) / 2) * 2).clamp(4, mh))
    };
    frames.iter().map(|(im, d)| {
        let (sw, rows) = render_image_halfblock(&resize_hq(im, fw, fh), false);
        (sw, rows, *d)
    }).collect()
}

fn stage_mult(s: i32) -> f32 {
    let c = s.clamp(-6, 6);
    if c >= 0 { (2.0 + c as f32) / 2.0 } else { 2.0 / (2.0 - c as f32) }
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

fn eff_speed(f: &Fighter) -> i32 {
    ((f.spe as f32) * stage_mult(f.stages[4]) * if f.status == Status::Paralyze { 0.5 } else { 1.0 }).round() as i32
}

fn calc_dmg(mv: &BattleMove, atk: &Fighter, def: &Fighter, weather: Weather, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
    if mv.is_status || mv.power <= 0 { return (0, 1.0, None); }
    if mv.mtype.eq_ignore_ascii_case("Ground") && def.ability_is("levitate") { return (0, 0.0, Some("Levitate")); }
    if mv.mtype.eq_ignore_ascii_case("Fire") && def.ability_is("flash fire") { return (0, 0.0, Some("Flash Fire")); }
    if mv.mtype.eq_ignore_ascii_case("Water") && def.ability_is("water absorb") { return (0, 0.0, Some("Water Absorb")); }
    if mv.mtype.eq_ignore_ascii_case("Electric") && def.ability_is("volt absorb") { return (0, 0.0, Some("Volt Absorb")); }

    let mults = defensive_multipliers(&def.types);
    let eff = mults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype)).map(|(_, &m)| m).unwrap_or(1.0);
    if def.ability_is("wonder guard") && eff < 1.9 { return (0, 0.0, Some("Wonder Guard")); }
    if eff == 0.0 { return (0, 0.0, None); }

    let mut pow = mv.power as f32;
    if atk.ability_is("technician") && mv.power <= 60 { pow *= 1.5; }
    if atk.ability_is("tough claws") && mv.is_physical { pow *= 1.3; }
    if (atk.ability_is("huge power") || atk.ability_is("pure power")) && mv.is_physical { pow *= 1.75; }
    if atk.flash_fire && mv.mtype.eq_ignore_ascii_case("Fire") { pow *= 1.5; }
    if atk.hp * 3 <= atk.max_hp
        && ((atk.ability_is("blaze") && mv.mtype.eq_ignore_ascii_case("Fire"))
            || (atk.ability_is("torrent") && mv.mtype.eq_ignore_ascii_case("Water"))
            || (atk.ability_is("overgrow") && mv.mtype.eq_ignore_ascii_case("Grass"))
            || (atk.ability_is("swarm") && mv.mtype.eq_ignore_ascii_case("Bug")))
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
    let mut off = (if mv.is_physical { atk.atk } else { atk.spa } as f32) * stage_mult(if crit && atk_stage < 0 { 0 } else { atk_stage });
    if mv.is_physical && atk.status == Status::Burn { off *= 0.5; }
    let mut df = ((if mv.is_physical { def.def } else { def.spd } as f32) * stage_mult(if crit && def_stage > 0 { 0 } else { def_stage })).max(1.0);
    if matches!(weather, Weather::Sand(_)) && !mv.is_physical && def.types.iter().any(|t| t.eq_ignore_ascii_case("Rock")) { df *= 1.5; }

    let stab = if atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) { if atk.ability_is("adaptability") { 2.0 } else { 1.5 } } else { 1.0 };
    let shield_m = if def.hp == def.max_hp && (def.ability_is("multiscale") || def.ability_is("shadow shield")) { 0.5 } else { 1.0 };
    let dmg = ((((22.0 * pow * (off / df)) / 50.0) + 2.0) * stab * eff * weather_m * shield_m * (if crit { 1.5 } else { 1.0 }) * roll).round().max(1.0) as i32;
    (dmg, eff, None)
}

fn ai_pick_move(atk: &Fighter, def: &Fighter, weather: Weather) -> usize {
    let def_threat = def.moves.iter().filter(|m| !m.is_status && m.pp > 0)
        .map(|m| calc_dmg(m, def, atk, weather, false, 0.95).0).max().unwrap_or(50);
    let atk_faster = eff_speed(atk) >= eff_speed(def);
    let (mut best_i, mut best_s) = (0usize, -10_000i32);

    for (i, mv) in atk.moves.iter().enumerate() {
        if mv.pp <= 0 { continue; }
        let mut sc = -30i32;
        if mv.is_status {
            if mv.healing > 0 && atk.hp * 100 <= atk.max_hp * 50 && (atk.hp + atk.max_hp / 2).min(atk.max_hp) > def_threat {
                sc = 205;
            } else if mv.target_self && !mv.stat_changes.is_empty() && atk.stages.iter().sum::<i32>() < 3 && atk.hp > (def_threat * 3 / 2) {
                sc = 155;
            } else if !mv.target_self && def.status == Status::None && def.hp * 100 > def.max_hp * 45 {
                sc = match mv.ailment.as_str() {
                    "sleep" => 165, "burn" if def.atk >= def.spa => 150,
                    "paralysis" if !atk_faster => 145, "poison" => 125, _ => -30,
                };
            }
        } else {
            let (dmg, eff, ab) = calc_dmg(mv, atk, def, weather, false, 0.93);
            if ab.is_some() || eff == 0.0 { sc = -5000; }
            else {
                sc = (dmg as f32 * (mv.accuracy as f32 / 100.0)) as i32;
                if dmg >= def.hp { sc += 900 + mv.priority * 200; }
                if mv.drain > 0 && atk.hp < atk.max_hp { sc += (dmg * mv.drain / 150).min(45); }
                if mv.priority > 0 && !atk_faster && atk.hp <= def_threat { sc += 65; }
            }
        }
        if sc > best_s { best_s = sc; best_i = i; }
    }
    best_i
}

fn fx_beam(mv_name: &str, mtype: &str, is_status: bool, p1_atk: bool, step: usize, w: usize) -> String {
    if is_status {
        let pulses = ["✦  +  ◈  +  ✦", "  +  ✦  ★  ✦  +  ", "✦ ◈ ★ ◈ ★ ◈ ✦", "  ✦   ★   ✦  "];
        return center_str(pulses[step % pulses.len()], w);
    }
    let sym = match mtype.to_lowercase().as_str() {
        "fire" => "▲▲***▲▲", "water" => "≈≈~~~≈≈", "electric" => "»/\\/\\/«", "grass" => "///****",
        "ice" => "♦♦**♦♦", "ghost" | "dark" | "psychic" => "░◎◉◎◉◎░", "dragon" | "fairy" => "══★✦★══", _ => "»»»✦»»»",
    };
    if step >= 4 { return center_str(&format!("✦ ══ {}! ══ ✦", mv_name.to_uppercase()), w); }
    let travel = w.saturating_sub(10);
    let frac = step as f32 / 3.0;
    let pos = if p1_atk { (frac * travel as f32).round() as usize } else { ((1.0 - frac) * travel as f32).round() as usize };
    format!("{}{}", " ".repeat(pos), sym)
}

#[allow(clippy::too_many_arguments)]
fn draw_battle_frame(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    p1: &Fighter,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    fx_text: &str,
    fx_col: Rgb,
    menu_lines: &[String],
    pose1: Pose,
    pose2: Pose,
    force_ui: bool,
) {
    let now = Instant::now();
    let (tw, th) = term_dims();
    let is_micro = tw < 44 || th < 19;
    let total_w = if is_micro { tw.max(24) } else { tw.saturating_sub(4).clamp(58, 152).min(tw) };
    let inner_w = total_w.saturating_sub(2);
    let cw = inner_w.saturating_sub(2).max(18);
    let col0 = tw.saturating_sub(total_w) / 2 + 1;
    let show_hud3 = th >= 24 && cw >= 54;
    let menu_h = menu_lines.len().clamp(2, 4);
    let overhead = (if show_hud3 { 10 } else { 9 }) + menu_h;
    let arena_h = th.saturating_sub(overhead).clamp(5, 22);
    let arena_start_row = if show_hud3 { 7 } else { 6 };

    let slot_w = cw.saturating_sub(4) / 2;
    let use_gfx = gfx.proto.is_some() && !is_micro && slot_w >= 12 && arena_h >= 5;

    let key = (tw, th, p1.raw_slug.clone(), p2.raw_slug.clone());
    let mut ui_dirty = force_ui;
    let mut p1_dirty = false;
    let mut p2_dirty = false;

    if gfx.cache_key != key {
        gfx.cache_key = key;
        gfx.use_gfx = use_gfx;
        if use_gfx {
            let (is_kitty, is_sixel) = gfx.proto.unwrap();
            let ((c1, r1, g1), (c2, r2, g2)) = thread::scope(|s| {
                let j1 = s.spawn(|| bake_battle_gfx(&p1.raw_frames, slot_w, arena_h, is_kitty, is_sixel, 80));
                let j2 = s.spawn(|| bake_battle_gfx(&p2.raw_frames, slot_w, arena_h, is_kitty, is_sixel, 81));
                (j1.join().unwrap(), j2.join().unwrap())
            });
            gfx.uc1 = c1; gfx.ur1 = r1; gfx.gfx1 = g1;
            gfx.uc2 = c2; gfx.ur2 = r2; gfx.gfx2 = g2;
            gfx.hb1.clear(); gfx.hb2.clear();
        } else {
            gfx.hb1 = bake_battle_hb(&p1.raw_frames, slot_w, arena_h);
            gfx.hb2 = bake_battle_hb(&p2.raw_frames, slot_w, arena_h);
            gfx.gfx1.clear(); gfx.gfx2.clear();
        }
        gfx.f1_idx = 0; gfx.f2_idx = 0;
        gfx.next_f1 = now; gfx.next_f2 = now;
        gfx.full_clear = true;
        ui_dirty = true;
        p1_dirty = true;
        p2_dirty = true;
    }

    let p1_pose_chg = pose1 != gfx.prev_p1;
    let p2_pose_chg = pose2 != gfx.prev_p2;
    if p1_pose_chg { gfx.prev_p1 = pose1; p1_dirty = true; if !gfx.use_gfx { ui_dirty = true; } }
    if p2_pose_chg { gfx.prev_p2 = pose2; p2_dirty = true; if !gfx.use_gfx { ui_dirty = true; } }

    if now >= gfx.next_f1 {
        let len = if gfx.use_gfx { gfx.gfx1.len() } else { gfx.hb1.len() };
        if len > 1 && !pose1.hide {
            gfx.f1_idx = (gfx.f1_idx + 1) % len;
            let d = if gfx.use_gfx { gfx.gfx1[gfx.f1_idx].1 } else { gfx.hb1[gfx.f1_idx].2 };
            gfx.next_f1 = now + Duration::from_millis(d.clamp(40, 220));
            p1_dirty = true;
            if !gfx.use_gfx { ui_dirty = true; }
        } else {
            gfx.next_f1 = now + Duration::from_millis(120);
        }
    }
    if now >= gfx.next_f2 {
        let len = if gfx.use_gfx { gfx.gfx2.len() } else { gfx.hb2.len() };
        if len > 1 && !pose2.hide {
            gfx.f2_idx = (gfx.f2_idx + 1) % len;
            let d = if gfx.use_gfx { gfx.gfx2[gfx.f2_idx].1 } else { gfx.hb2[gfx.f2_idx].2 };
            gfx.next_f2 = now + Duration::from_millis(d.clamp(40, 220));
            p2_dirty = true;
            if !gfx.use_gfx { ui_dirty = true; }
        } else {
            gfx.next_f2 = now + Duration::from_millis(120);
        }
    }

    if !ui_dirty && !p1_dirty && !p2_dirty && !gfx.full_clear { return; }

    let accent = (80, 220, 255);
    let bv = "│".truecolor(accent.0, accent.1, accent.2).to_string();
    let right_edge = col0 + total_w - 1;

    let mut buf = String::with_capacity(20480);
    buf.push_str("\x1b[?2026h");
    if gfx.full_clear {
        buf.push_str("\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
        ui_dirty = true;
        p1_dirty = true;
        p2_dirty = true;
    }

    if ui_dirty {
        let top = format!("╭{}╮", "─".repeat(inner_w)).truecolor(accent.0, accent.1, accent.2);
        let sep = format!("├{}┤", "─".repeat(inner_w)).truecolor(accent.0, accent.1, accent.2);
        let bot = format!("╰{}╯", "─".repeat(inner_w)).truecolor(accent.0, accent.1, accent.2);

        let full_hdr = if weather == Weather::None { title.to_string() } else { format!("{}  |  WEATHER: {}", title, weather.tag()) };
        buf.push_str(&format!("\x1b[1;{}H{}", col0, top));
        buf.push_str(&format!("\x1b[2;{}H{} {} {}", col0, bv, center_str(&full_hdr, cw).truecolor(255, 215, 70).bold(), bv));
        buf.push_str(&format!("\x1b[3;{}H{}", col0, sep));

        let side_w = cw.saturating_sub(2) / 2;
        let mid_sp = cw.saturating_sub(side_w * 2);
        let st1 = format_stages(&p1.stages);
        let st2 = format_stages(&p2.stages);
        let n1 = pad_right(&format!("YOU: {}{}", p1.name, p1.status.tag()), side_w);
        let n2 = pad_right(&format!("FOE: {}{}", p2.name, p2.status.tag()), side_w);
        buf.push_str(&format!(
            "\x1b[4;{}H{} {}{}{} {}",
            col0, bv,
            n1.truecolor(p1.color.0, p1.color.1, p1.color.2).bold(),
            " ".repeat(mid_sp),
            n2.truecolor(p2.color.0, p2.color.1, p2.color.2).bold(),
            bv
        ));

        let (hp1_s, hp2_s) = (format!("{}/{}", p1.hp, p1.max_hp), format!("{}/{}", p2.hp, p2.max_hp));
        let hp_w = side_w.saturating_sub(6 + hp1_s.len().max(hp2_s.len())).clamp(5, 22);
        let h1_draw = format!("HP {} {}", hp_bar(p1.hp, p1.max_hp, hp_w), hp1_s);
        let h2_draw = format!("HP {} {}", hp_bar(p2.hp, p2.max_hp, hp_w), hp2_s);
        let (h1_vis, h2_vis) = (6 + hp_w + hp1_s.len(), 6 + hp_w + hp2_s.len());
        buf.push_str(&format!(
            "\x1b[5;{}H{} {}{}{}{}{} {}",
            col0, bv,
            h1_draw, " ".repeat(side_w.saturating_sub(h1_vis)),
            " ".repeat(mid_sp),
            h2_draw, " ".repeat(side_w.saturating_sub(h2_vis)),
            bv
        ));

        if show_hud3 {
            let sub1 = format!("{} | {} {}", p1.types.join("/"), p1.ability, st1);
            let sub2 = format!("{} | {} {}", p2.types.join("/"), p2.ability, st2);
            buf.push_str(&format!(
                "\x1b[6;{}H{} {}{}{} {}",
                col0, bv,
                pad_right(&sub1, side_w).dimmed(),
                " ".repeat(mid_sp),
                pad_right(&sub2, side_w).dimmed(),
                bv
            ));
        }

        if gfx.use_gfx {
            for r in 0..arena_h {
                let row1 = arena_start_row + r;
                buf.push_str(&format!("\x1b[{};{}H{}", row1, col0, bv));
                buf.push_str(&format!("\x1b[{};{}H{}", row1, right_edge, bv));
            }
        } else {
            let (w1, l1, _) = &gfx.hb1[gfx.f1_idx % gfx.hb1.len().max(1)];
            let (w2, l2, _) = &gfx.hb2[gfx.f2_idx % gfx.hb2.len().max(1)];
            let gap_mid = cw.saturating_sub(slot_w * 2);
            let p1_top = arena_h.saturating_sub(l1.len() + pose1.hop);
            let p2_top = (arena_h.saturating_sub(l2.len()) / 2).saturating_sub(pose2.hop);
            let p1_lp = (slot_w.saturating_sub(*w1) / 2 + pose1.shift).min(slot_w.saturating_sub(*w1));
            let p2_lp = (slot_w.saturating_sub(*w2) / 2).saturating_sub(pose2.shift);
            for r in 0..arena_h {
                let s1 = if !pose1.hide && r >= p1_top && r < p1_top + l1.len() {
                    format!("{}{}{}", " ".repeat(p1_lp), l1[r - p1_top], " ".repeat(slot_w.saturating_sub(*w1 + p1_lp)))
                } else { " ".repeat(slot_w) };
                let s2 = if !pose2.hide && r >= p2_top && r < p2_top + l2.len() {
                    format!("{}{}{}", " ".repeat(p2_lp), l2[r - p2_top], " ".repeat(slot_w.saturating_sub(*w2 + p2_lp)))
                } else { " ".repeat(slot_w) };
                buf.push_str(&format!("\x1b[{};{}H{} {}{}{} {}", arena_start_row + r, col0, bv, s1, " ".repeat(gap_mid), s2, bv));
            }
        }

        let fx_row = arena_start_row + arena_h;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", fx_row, col0, bv, pad_right(fx_text, cw).truecolor(fx_col.0, fx_col.1, fx_col.2).bold(), bv));
        buf.push_str(&format!("\x1b[{};{}H{}", fx_row + 1, col0, sep));
        for (mi, ml) in menu_lines.iter().take(menu_h).enumerate() {
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", fx_row + 2 + mi, col0, bv, pad_right(ml, cw), bv));
        }
        buf.push_str(&format!("\x1b[{};{}H{}", fx_row + 2 + menu_h, col0, bot));
    }

    if gfx.use_gfx {
        let (is_kitty, _) = gfx.proto.unwrap();
        let p1_slot_col = col0 + 2;
        let p2_slot_col = col0 + 2 + cw.saturating_sub(slot_w);

        if p1_dirty {
            if p1_pose_chg && !gfx.full_clear {
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=80,q=2\x1b\\"); }
                let blanks = " ".repeat(slot_w);
                for r in 0..arena_h {
                    buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + r, p1_slot_col, blanks));
                }
            }
            if !pose1.hide && !gfx.gfx1.is_empty() {
                let base_x = p1_slot_col + slot_w.saturating_sub(gfx.uc1) / 2;
                let x = (base_x + pose1.shift).min(p1_slot_col + slot_w.saturating_sub(gfx.uc1));
                let y = arena_start_row + arena_h.saturating_sub(gfx.ur1).saturating_sub(pose1.hop);
                let (payload, _) = &gfx.gfx1[gfx.f1_idx % gfx.gfx1.len()];
                buf.push_str(&format!("\x1b[{};{}H{}", y, x, payload));
            }
        }
        if p2_dirty {
            if p2_pose_chg && !gfx.full_clear {
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=81,q=2\x1b\\"); }
                let blanks = " ".repeat(slot_w);
                for r in 0..arena_h {
                    buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + r, p2_slot_col, blanks));
                }
            }
            if !pose2.hide && !gfx.gfx2.is_empty() {
                let base_x = p2_slot_col + slot_w.saturating_sub(gfx.uc2) / 2;
                let x = base_x.saturating_sub(pose2.shift).max(p2_slot_col);
                let y = arena_start_row + (arena_h.saturating_sub(gfx.ur2) / 2).saturating_sub(pose2.hop);
                let (payload, _) = &gfx.gfx2[gfx.f2_idx % gfx.gfx2.len()];
                buf.push_str(&format!("\x1b[{};{}H{}", y, x, payload));
            }
        }
    }

    gfx.full_clear = false;
    buf.push_str("\x1b[?2026l");
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

#[allow(clippy::too_many_arguments)]
fn animate_pause(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    p1: &Fighter,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    fx_text: &str,
    fx_col: Rgb,
    menu_lines: &[String],
    pose1: Pose,
    pose2: Pose,
    dur_ms: u64,
) {
    let start = Instant::now();
    let mut first = true;
    while start.elapsed() < Duration::from_millis(dur_ms) {
        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(Event::Resize(_, _)) = event::read() {
                gfx.invalidate();
                first = true;
            }
        }
        draw_battle_frame(out, gfx, p1, p2, title, weather, fx_text, fx_col, menu_lines, pose1, pose2, first);
        first = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn animate_attack_fx(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    p1: &Fighter,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    mv: &BattleMove,
    p1_attacks: bool,
    menu_lines: &[String],
) {
    let (tw, _) = term_dims();
    let cw = tw.saturating_sub(8).clamp(24, 146);
    let col = type_rgb(&mv.mtype);
    for step in 0..5usize {
        let (pose1, pose2) = if mv.is_status {
            if p1_attacks {
                (Pose { hide: false, shift: 0, hop: step % 2 }, Pose::default())
            } else {
                (Pose::default(), Pose { hide: false, shift: 0, hop: step % 2 })
            }
        } else if p1_attacks {
            (Pose { hide: false, shift: if step == 1 || step == 2 { 3 } else { 0 }, hop: 0 }, Pose::default())
        } else {
            (Pose::default(), Pose { hide: false, shift: if step == 1 || step == 2 { 3 } else { 0 }, hop: 0 })
        };
        let beam = fx_beam(&mv.name, &mv.mtype, mv.is_status, p1_attacks, step, cw);
        animate_pause(out, gfx, p1, p2, title, weather, &beam, col, menu_lines, pose1, pose2, if step == 4 { 260 } else { 120 });
    }
}

#[allow(clippy::too_many_arguments)]
fn animate_hit_blink(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    p1: &Fighter,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    msg: &str,
    msg_col: Rgb,
    target_p1: bool,
    menu_lines: &[String],
) {
    for blink in 0..4usize {
        let hide = blink % 2 == 0;
        let (pose1, pose2) = if target_p1 {
            (Pose { hide, shift: 0, hop: 0 }, Pose::default())
        } else {
            (Pose::default(), Pose { hide, shift: 0, hop: 0 })
        };
        animate_pause(out, gfx, p1, p2, title, weather, msg, msg_col, menu_lines, pose1, pose2, 115);
    }
    let final_p1 = Pose { hide: p1.hp == 0, shift: 0, hop: 0 };
    let final_p2 = Pose { hide: p2.hp == 0, shift: 0, hop: 0 };
    animate_pause(out, gfx, p1, p2, title, weather, msg, msg_col, menu_lines, final_p1, final_p2, 520);
}

fn build_move_menu(p1: &Fighter, potions: u32, can_catch: bool, can_switch: bool, bgm_label: &str) -> Vec<String> {
    let fmt_m = |idx: usize| -> String {
        if let Some(m) = p1.moves.get(idx) {
            let pow = if m.is_status { "STAT".to_string() } else { format!("{:>3}P", m.power) };
            format!("[{}] {:<16} {:<8} {} ({:>2}/{:>2})", idx + 1, m.name.chars().take(16).collect::<String>(), m.mtype, pow, m.pp, m.max_pp)
        } else {
            String::new()
        }
    };
    let r1 = format!("{}   {}", fmt_m(0), fmt_m(1));
    let r2 = format!("{}   {}", fmt_m(2), fmt_m(3));
    let extra = if can_switch { "[S] Switch  " } else if can_catch { "[6] Poke Ball  " } else { "" };
    let r3 = format!("[5] Potion({})  {}[M] {}  [B] Track  [Q] Flee", potions, extra, bgm_label);
    vec![r1, r2, r3]
}

enum PlayerAction {
    Move(usize),
    Potion,
    Catch,
    Switch,
    Quit,
}

#[allow(clippy::too_many_arguments)]
fn wait_player_action(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    p1: &Fighter,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    prompt_msg: &str,
    prompt_col: Rgb,
    potions: u32,
    can_catch: bool,
    can_switch: bool,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> PlayerAction {
    let mut force_ui = true;
    let p1_pose = Pose { hide: p1.hp == 0, shift: 0, hop: 0 };
    let p2_pose = Pose { hide: p2.hp == 0, shift: 0, hop: 0 };

    loop {
        let bgm_lbl = if bgm.is_muted() { "BGM:OFF" } else { track.name() };
        let menu = build_move_menu(p1, potions, can_catch, can_switch, bgm_lbl);
        draw_battle_frame(out, gfx, p1, p2, title, weather, prompt_msg, prompt_col, &menu, p1_pose, p2_pose, force_ui);
        force_ui = false;

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        { return PlayerAction::Quit; }
                        match k.code {
                            KeyCode::Char('1') => if p1.moves.first().map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(0); }
                            KeyCode::Char('2') => if p1.moves.get(1).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(1); }
                            KeyCode::Char('3') => if p1.moves.get(2).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(2); }
                            KeyCode::Char('4') => if p1.moves.get(3).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(3); }
                            KeyCode::Char('5') | KeyCode::Char('p') | KeyCode::Char('P') => if potions > 0 { return PlayerAction::Potion; }
                            KeyCode::Char('6') | KeyCode::Char('c') | KeyCode::Char('C') => if can_catch { return PlayerAction::Catch; }
                            KeyCode::Char('s') | KeyCode::Char('S') => if can_switch { return PlayerAction::Switch; }
                            KeyCode::Char('m') | KeyCode::Char('M') => { bgm.toggle_mute(); force_ui = true; }
                            KeyCode::Char('b') | KeyCode::Char('B') => {
                                let was_m = bgm.is_muted();
                                bgm.stop();
                                *track = track.next();
                                *bgm = BgmPlayer::start(*track, was_m);
                                force_ui = true;
                            }
                            _ => {}
                        }
                    }
                    Event::Resize(_, _) => { gfx.invalidate(); force_ui = true; }
                    _ => {}
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_move(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    p1: &mut Fighter,
    p2: &mut Fighter,
    p1_attacks: bool,
    m_idx: usize,
    title: &str,
    weather: Weather,
    menu_lines: &[String],
    rng: &mut u32,
    crit_bonus: bool,
) -> (String, Rgb) {
    let mut next_r = || -> u32 { *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223); *rng >> 16 };
    let r = next_r();

    let blocked = {
        let atk = if p1_attacks { &mut *p1 } else { &mut *p2 };
        match atk.status {
            Status::Sleep(rem) if rem > 1 => { atk.status = Status::Sleep(rem - 1); Some(format!("{} is fast asleep!", atk.name)) }
            Status::Sleep(_) => { atk.status = Status::None; None }
            Status::Paralyze if r % 4 == 0 => Some(format!("{} is paralyzed and can't move!", atk.name)),
            _ => None,
        }
    };
    if let Some(msg) = blocked {
        animate_pause(out, gfx, p1, p2, title, weather, &msg, (255, 215, 70), menu_lines, Pose::default(), Pose::default(), 750);
        return (msg, (255, 215, 70));
    }

    let mv = {
        let atk = if p1_attacks { &mut *p1 } else { &mut *p2 };
        if atk.moves[m_idx].pp > 0 { atk.moves[m_idx].pp -= 1; }
        atk.moves[m_idx].clone()
    };
    let atk_name = if p1_attacks { p1.name.clone() } else { p2.name.clone() };
    let atk_col = if p1_attacks { p1.color } else { p2.color };

    animate_attack_fx(out, gfx, p1, p2, title, weather, &mv, p1_attacks, menu_lines);

    if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
        let msg = format!("{} used {} — MISSED!", atk_name, mv.name);
        animate_pause(out, gfx, p1, p2, title, weather, &msg, (200, 200, 215), menu_lines, Pose::default(), Pose::default(), 680);
        return (msg, (200, 200, 215));
    }

    if mv.is_status {
        let mut msg = format!("{} used {}!", atk_name, mv.name);
        if mv.healing > 0 {
            let heal = {
                let atk = if p1_attacks { &mut *p1 } else { &mut *p2 };
                let h = (atk.max_hp * mv.healing / 100).max(25);
                atk.hp = (atk.hp + h).min(atk.max_hp);
                h
            };
            msg = format!("{} used {} and recovered +{} HP!", atk_name, mv.name, heal);
        } else if !mv.stat_changes.is_empty() {
            let tgt = if mv.target_self == p1_attacks { &mut *p1 } else { &mut *p2 };
            let mut notes = Vec::new();
            for (sn, d) in &mv.stat_changes {
                let idx = match sn.as_str() { "attack" => Some(0), "defense" => Some(1), "special-attack" => Some(2), "special-defense" => Some(3), "speed" => Some(4), _ => None };
                if let Some(i) = idx {
                    tgt.stages[i] = (tgt.stages[i] + d).clamp(-6, 6);
                    notes.push(format!("{} {}{}", sn, if *d > 0 { "+" } else { "" }, d));
                }
            }
            msg = format!("{} used {} ({})!", atk_name, mv.name, notes.join(", "));
        } else {
            let def = if p1_attacks { &mut *p2 } else { &mut *p1 };
            if def.status == Status::None {
                match mv.ailment.as_str() {
                    "burn" => { def.status = Status::Burn; msg = format!("{} burned {}!", atk_name, def.name); }
                    "paralysis" => { def.status = Status::Paralyze; msg = format!("{} paralyzed {}!", atk_name, def.name); }
                    "sleep" => { def.status = Status::Sleep(((r % 3) + 1) as u8); msg = format!("{} put {} to sleep!", atk_name, def.name); }
                    "poison" => { def.status = Status::Poison(1); msg = format!("{} badly poisoned {}!", atk_name, def.name); }
                    _ => {}
                }
            } else {
                msg = format!("{} used {}, but it failed!", atk_name, mv.name);
            }
        }
        animate_pause(out, gfx, p1, p2, title, weather, &msg, atk_col, menu_lines, Pose::default(), Pose::default(), 750);
        return (msg, atk_col);
    }

    let crit_mod = if p1_attacks && crit_bonus { 8 } else { 16 };
    let crit = r % crit_mod == 0;
    let roll = 0.85 + ((r % 16) as f32 * 0.01);
    let (mut dmg, eff, ab) = if p1_attacks { calc_dmg(&mv, p1, p2, weather, crit, roll) } else { calc_dmg(&mv, p2, p1, weather, crit, roll) };

    if let Some(ab_name) = ab {
        let def = if p1_attacks { &mut *p2 } else { &mut *p1 };
        if ab_name == "Flash Fire" { def.flash_fire = true; }
        else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
        let msg = format!("{}'s {} negated {}!", def.name, ab_name, mv.name);
        animate_pause(out, gfx, p1, p2, title, weather, &msg, (110, 235, 255), menu_lines, Pose::default(), Pose::default(), 780);
        return (msg, (110, 235, 255));
    }

    if eff == 0.0 {
        let def_name = if p1_attacks { &p2.name } else { &p1.name };
        let msg = format!("{} used {} — It doesn't affect {}!", atk_name, mv.name, def_name);
        animate_pause(out, gfx, p1, p2, title, weather, &msg, (180, 185, 200), menu_lines, Pose::default(), Pose::default(), 750);
        return (msg, (180, 185, 200));
    }

    let mut extra = String::new();
    {
        let def = if p1_attacks { &mut *p2 } else { &mut *p1 };
        if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 && def.ability_is("sturdy") {
            dmg = def.hp - 1;
            extra.push_str(" [Sturdy!]");
        }
        def.hp = (def.hp - dmg).max(0);
    }
    {
        let atk = if p1_attacks { &mut *p1 } else { &mut *p2 };
        if mv.drain > 0 && dmg > 0 {
            let h = (dmg * mv.drain / 100).max(1);
            atk.hp = (atk.hp + h).min(atk.max_hp);
            extra.push_str(&format!(" (+{} drain)", h));
        } else if mv.drain < 0 && dmg > 0 {
            let rec = (dmg * (-mv.drain) / 100).max(1);
            atk.hp = (atk.hp - rec).max(0);
            extra.push_str(&format!(" (-{} recoil)", rec));
        }
    }

    let eff_tag = if eff >= 3.9 { " SUPER EFFECTIVE (4x)!" }
        else if eff >= 1.9 { " Super Effective (2x)!" }
        else if eff <= 0.51 { " Not very effective..." }
        else { "" };
    let crit_tag = if crit { " CRITICAL HIT!" } else { "" };
    let msg = format!("{} used {} -> -{} HP!{}{}{}", atk_name, mv.name, dmg, crit_tag, eff_tag, extra);
    let col = if eff >= 1.9 || crit { (255, 110, 90) } else { type_rgb(&mv.mtype) };
    animate_hit_blink(out, gfx, p1, p2, title, weather, &msg, col, !p1_attacks, menu_lines);
    (msg, col)
}

fn end_of_turn_tick(f: &mut Fighter, weather: Weather) -> Option<String> {
    if f.hp <= 0 { return None; }
    if matches!(weather, Weather::Sand(_)) && !f.types.iter().any(|t| matches!(t.to_lowercase().as_str(), "rock" | "ground" | "steel")) {
        let d = (f.max_hp / 16).max(1);
        f.hp = (f.hp - d).max(0);
        return Some(format!("{} was buffeted by the sandstorm (-{} HP)!", f.name, d));
    }
    match f.status {
        Status::Burn => {
            let d = (f.max_hp / 16).max(1);
            f.hp = (f.hp - d).max(0);
            Some(format!("{} took burn damage (-{} HP)!", f.name, d))
        }
        Status::Poison(n) => {
            let d = (f.max_hp * n as i32 / 16).max(1);
            f.hp = (f.hp - d).max(0);
            f.status = Status::Poison(n.saturating_add(1).min(6));
            Some(format!("{} took poison damage (-{} HP)!", f.name, d))
        }
        _ => None,
    }
}

fn trigger_entry_weather(p1: &mut Fighter, p2: &mut Fighter) -> (Weather, Option<String>) {
    let mut weather = Weather::None;
    let mut note = None;
    for p1_e in [true, false] {
        let (aname, ab) = if p1_e { (p1.name.clone(), p1.ability.clone()) } else { (p2.name.clone(), p2.ability.clone()) };
        let low = ab.to_lowercase();
        if low.contains("drought") || low.contains("desolate land") {
            weather = Weather::Sun(6);
            note = Some(format!("{}'s {} intensified the sun!", aname, ab));
        } else if low.contains("drizzle") || low.contains("primordial sea") {
            weather = Weather::Rain(6);
            note = Some(format!("{}'s {} summoned heavy rain!", aname, ab));
        } else if low.contains("sand stream") {
            weather = Weather::Sand(6);
            note = Some(format!("{}'s {} whipped up a sandstorm!", aname, ab));
        } else if low.contains("intimidate") {
            let tgt = if p1_e { &mut *p2 } else { &mut *p1 };
            tgt.stages[0] = (tgt.stages[0] - 1).clamp(-6, 6);
            note = Some(format!("{}'s Intimidate lowered {}'s Attack!", aname, tgt.name));
        }
    }
    (weather, note)
}

fn streak_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_streak.json"); d }
fn history_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_history.json"); d }
fn box_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_box.json"); d }

fn load_box_slugs() -> Vec<String> {
    let Ok(raw) = fs::read_to_string(box_path()) else { return vec![]; };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else { return vec![]; };
    let Some(arr) = val.as_array() else { return vec![]; };
    arr.iter().filter_map(|v| {
        v.as_str().map(String::from)
            .or_else(|| v["raw_slug"].as_str().map(String::from))
            .or_else(|| v["name"].as_str().map(|s| s.to_lowercase()))
    }).collect()
}

fn read_streak_json() -> Value {
    fs::read_to_string(streak_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| serde_json::json!({ "current": 0, "best": 0, "wins": 0, "losses": 0, "tower_best": 0 }))
}

fn record_ranked_result(won: bool, p1_name: &str, p2_name: &str, turns: u32) {
    let mut s = read_streak_json();
    let cur = s["current"].as_i64().or_else(|| s["current_streak"].as_i64()).unwrap_or(0);
    let best = s["best"].as_i64().or_else(|| s["best_streak"].as_i64()).unwrap_or(0);
    let wins = s["wins"].as_i64().unwrap_or(0);
    let losses = s["losses"].as_i64().unwrap_or(0);
    let tower_best = s["tower_best"].as_i64().unwrap_or(0);
    let (new_cur, new_best, new_w, new_l) = if won {
        let nc = cur + 1;
        (nc, best.max(nc), wins + 1, losses)
    } else {
        (0, best, wins, losses + 1)
    };
    s = serde_json::json!({
        "current": new_cur, "best": new_best, "wins": new_w, "losses": new_l, "tower_best": tower_best
    });
    let _ = fs::write(streak_path(), serde_json::to_string_pretty(&s).unwrap_or_default());

    let mut hist: Vec<Value> = fs::read_to_string(history_path())
        .ok()
        .and_then(|c| serde_json::from_str::<Vec<Value>>(&c).ok())
        .unwrap_or_default();
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    hist.push(serde_json::json!({
        "ts": ts, "player": p1_name, "opponent": p2_name,
        "result": if won { "WIN" } else { "LOSS" }, "turns": turns
    }));
    if hist.len() > 50 { hist.drain(0..(hist.len() - 50)); }
    let _ = fs::write(history_path(), serde_json::to_string_pretty(&hist).unwrap_or_default());
}

fn record_tower_floor(floor_cleared: u32) {
    let mut s = read_streak_json();
    let cur = s["current"].as_i64().or_else(|| s["current_streak"].as_i64()).unwrap_or(0);
    let best = s["best"].as_i64().or_else(|| s["best_streak"].as_i64()).unwrap_or(0);
    let wins = s["wins"].as_i64().unwrap_or(0);
    let losses = s["losses"].as_i64().unwrap_or(0);
    let tower_best = s["tower_best"].as_i64().unwrap_or(0).max(floor_cleared as i64);
    s = serde_json::json!({
        "current": cur, "best": best, "wins": wins, "losses": losses, "tower_best": tower_best
    });
    let _ = fs::write(streak_path(), serde_json::to_string_pretty(&s).unwrap_or_default());
}

pub fn show_streak() {
    let s = read_streak_json();
    let cur = s["current"].as_i64().or_else(|| s["current_streak"].as_i64()).unwrap_or(0);
    let best = s["best"].as_i64().or_else(|| s["best_streak"].as_i64()).unwrap_or(0);
    let wins = s["wins"].as_i64().unwrap_or(0);
    let losses = s["losses"].as_i64().unwrap_or(0);
    let tower = s["tower_best"].as_i64().unwrap_or(0);
    println!("\n  {}", "POKEFACT BATTLE & TOWER RECORDS".bright_cyan().bold());
    println!("  {}", "──────────────────────────────────────────────".dimmed());
    println!("  Ranked Win Streak : {}  (Best: {})", cur.to_string().bright_yellow().bold(), best.to_string().bright_green().bold());
    println!("  Total W / L       : {} W  /  {} L", wins.to_string().green().bold(), losses.to_string().red().bold());
    println!("  Battle Tower Best : Floor {}\n", tower.to_string().bright_magenta().bold());
}

pub fn show_history() {
    let hist: Vec<Value> = fs::read_to_string(history_path())
        .ok()
        .and_then(|c| serde_json::from_str::<Vec<Value>>(&c).ok())
        .unwrap_or_default();
    println!("\n  {}", "RECENT BATTLE HISTORY".bright_cyan().bold());
    println!("  {}", "──────────────────────────────────────────────────────────".dimmed());
    if hist.is_empty() {
        println!("  No battles recorded yet. Run `pokefact --battle gengar` to start!\n");
        return;
    }
    for (i, item) in hist.iter().rev().take(20).enumerate() {
        if let Some(s) = item.as_str() {
            println!("  {:>2}. {}", i + 1, s);
        } else {
            let res = item["result"].as_str().unwrap_or("?");
            let res_col = if res == "WIN" { res.green().bold() } else { res.red().bold() };
            let p1 = item["player"].as_str().unwrap_or("?");
            let p2 = item["opponent"].as_str().unwrap_or("?");
            let turns = item["turns"].as_u64().unwrap_or(0);
            println!("  {:>2}. [{}] {} vs {} ({} turns)", i + 1, res_col, p1.bright_white().bold(), p2.bright_yellow(), turns);
        }
    }
    println!();
}

enum DuelOutcome {
    PlayerWon(u32),
    PlayerLost(u32),
    Caught(u32),
    Fled,
}

fn pick_switch_member(out: &mut io::Stdout, team: &[Fighter], active: usize) -> Option<usize> {
    let (tw, th) = term_dims();
    let w = tw.saturating_sub(6).clamp(44, 80);
    let col0 = tw.saturating_sub(w) / 2 + 1;
    let row0 = th.saturating_sub(team.len() + 6) / 2 + 1;
    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J");
    let _ = write!(out, "\x1b[{};{}H{}", row0, col0, format!("╭{}╮", "─".repeat(w - 2)).bright_cyan());
    let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 1, col0, center_str("SWITCH POKEMON (Press 1-3, Esc to cancel)", w - 4).bright_yellow().bold());
    let _ = write!(out, "\x1b[{};{}H{}", row0 + 2, col0, format!("├{}┤", "─".repeat(w - 2)).bright_cyan());
    for (i, f) in team.iter().enumerate() {
        let tag = if i == active { " [ACTIVE]" } else if f.hp <= 0 { " [FAINTED]" } else { "" };
        let line = format!("[{}] {:<16} HP {}/{}{}", i + 1, f.name, f.hp, f.max_hp, tag);
        let col = if f.hp <= 0 { (140, 80, 80) } else if i == active { (255, 215, 70) } else { (120, 235, 160) };
        let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 3 + i, col0, pad_right(&line, w - 4).truecolor(col.0, col.1, col.2));
    }
    let _ = write!(out, "\x1b[{};{}H{}", row0 + 3 + team.len(), col0, format!("╰{}╯", "─".repeat(w - 2)).bright_cyan());
    let _ = out.flush();

    loop {
        if event::poll(Duration::from_millis(30)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() {
                if k.kind == KeyEventKind::Press {
                    match k.code {
                        KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => return None,
                        KeyCode::Char('1') if team.first().map(|f| f.hp > 0).unwrap_or(false) && active != 0 => return Some(0),
                        KeyCode::Char('2') if team.get(1).map(|f| f.hp > 0).unwrap_or(false) && active != 1 => return Some(1),
                        KeyCode::Char('3') if team.get(2).map(|f| f.hp > 0).unwrap_or(false) && active != 2 => return Some(2),
                        _ => {}
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_interactive_duel(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &mut [Fighter],
    active: &mut usize,
    enemy: &mut Fighter,
    title: &str,
    potions: &mut u32,
    can_catch: bool,
    relics: TowerRelics,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> DuelOutcome {
    let mut rng = rand_seed();
    let (mut weather, entry_note) = trigger_entry_weather(&mut team[*active], enemy);
    let mut status_msg = entry_note.unwrap_or_else(|| format!("A wild {} appeared! Choose your move [1-4].", enemy.name));
    let mut status_col: Rgb = (255, 225, 110);
    let mut turns: u32 = 0;

    let _ = spawn_play_cry(enemy.id, enemy.raw_slug.clone(), enemy.cry_url.clone());

    loop {
        let can_switch = team.iter().enumerate().any(|(i, f)| i != *active && f.hp > 0);
        let action = wait_player_action(
            out, gfx, &team[*active], enemy, title, weather,
            &status_msg, status_col, *potions, can_catch, can_switch, bgm, track,
        );

        let bgm_lbl = if bgm.is_muted() { "BGM:OFF" } else { track.name() };
        let menu = build_move_menu(&team[*active], *potions, can_catch, can_switch, bgm_lbl);

        match action {
            PlayerAction::Quit => return DuelOutcome::Fled,
            PlayerAction::Switch => {
                if let Some(new_i) = pick_switch_member(out, team, *active) {
                    *active = new_i;
                    gfx.invalidate();
                    let msg = format!("Go! {}!", team[*active].name);
                    animate_pause(out, gfx, &team[*active], enemy, title, weather, &msg, team[*active].color, &menu, Pose::default(), Pose::default(), 650);
                    let ai_m = ai_pick_move(enemy, &team[*active], weather);
                    let (m2, c2) = execute_move(out, gfx, &mut team[*active], enemy, false, ai_m, title, weather, &menu, &mut rng, relics.crit_bonus);
                    status_msg = m2; status_col = c2;
                    turns += 1;
                } else {
                    gfx.invalidate();
                    continue;
                }
            }
            PlayerAction::Potion => {
                *potions = potions.saturating_sub(1);
                let heal = (team[*active].max_hp / 2).max(40);
                team[*active].hp = (team[*active].hp + heal).min(team[*active].max_hp);
                team[*active].status = Status::None;
                let msg = format!("Used Hyper Potion! {} recovered +{} HP!", team[*active].name, heal);
                animate_pause(out, gfx, &team[*active], enemy, title, weather, &msg, (90, 235, 115), &menu, Pose { hide: false, shift: 0, hop: 1 }, Pose::default(), 750);
                let ai_m = ai_pick_move(enemy, &team[*active], weather);
                let (m2, c2) = execute_move(out, gfx, &mut team[*active], enemy, false, ai_m, title, weather, &menu, &mut rng, relics.crit_bonus);
                status_msg = m2; status_col = c2;
                turns += 1;
            }
            PlayerAction::Catch => {
                let hp_frac = enemy.hp as f32 / enemy.max_hp.max(1) as f32;
                let catch_chance = ((1.0 - hp_frac * 0.72) * 85.0).clamp(15.0, 95.0) as u32;
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let roll = (rng >> 16) % 100;
                animate_pause(out, gfx, &team[*active], enemy, title, weather, "Threw a Poke Ball... shake... shake...", (255, 110, 110), &menu, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 950);
                if roll < catch_chance {
                    let msg = format!("★ Gotcha! {} was caught! ★", enemy.name);
                    animate_pause(out, gfx, &team[*active], enemy, title, weather, &msg, (90, 240, 125), &menu, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 1100);
                    return DuelOutcome::Caught(turns + 1);
                } else {
                    let msg = format!("Oh no! {} broke free!", enemy.name);
                    animate_pause(out, gfx, &team[*active], enemy, title, weather, &msg, (255, 160, 80), &menu, Pose::default(), Pose::default(), 750);
                    let ai_m = ai_pick_move(enemy, &team[*active], weather);
                    let (m2, c2) = execute_move(out, gfx, &mut team[*active], enemy, false, ai_m, title, weather, &menu, &mut rng, relics.crit_bonus);
                    status_msg = m2; status_col = c2;
                    turns += 1;
                }
            }
            PlayerAction::Move(p_idx) => {
                turns += 1;
                let ai_idx = ai_pick_move(enemy, &team[*active], weather);
                let p_prio = team[*active].moves[p_idx].priority;
                let e_prio = enemy.moves[ai_idx].priority;
                let p_first = if p_prio != e_prio { p_prio > e_prio }
                    else if eff_speed(&team[*active]) != eff_speed(enemy) { eff_speed(&team[*active]) > eff_speed(enemy) }
                    else { rng % 2 == 0 };

                if p_first {
                    let (m1, c1) = execute_move(out, gfx, &mut team[*active], enemy, true, p_idx, title, weather, &menu, &mut rng, relics.crit_bonus);
                    status_msg = m1; status_col = c1;
                    if enemy.hp > 0 && team[*active].hp > 0 {
                        let (m2, c2) = execute_move(out, gfx, &mut team[*active], enemy, false, ai_idx, title, weather, &menu, &mut rng, relics.crit_bonus);
                        status_msg = m2; status_col = c2;
                    }
                } else {
                    let (m1, c1) = execute_move(out, gfx, &mut team[*active], enemy, false, ai_idx, title, weather, &menu, &mut rng, relics.crit_bonus);
                    status_msg = m1; status_col = c1;
                    if team[*active].hp > 0 && enemy.hp > 0 {
                        let (m2, c2) = execute_move(out, gfx, &mut team[*active], enemy, true, p_idx, title, weather, &menu, &mut rng, relics.crit_bonus);
                        status_msg = m2; status_col = c2;
                    }
                }
            }
        }

        if enemy.hp > 0 && team[*active].hp > 0 {
            if let Some(m) = end_of_turn_tick(&mut team[*active], weather) {
                animate_pause(out, gfx, &team[*active], enemy, title, weather, &m, (255, 130, 90), &menu, Pose::default(), Pose::default(), 620);
                status_msg = m; status_col = (255, 130, 90);
            }
            if enemy.hp > 0 && team[*active].hp > 0 {
                if let Some(m) = end_of_turn_tick(enemy, weather) {
                    animate_pause(out, gfx, &team[*active], enemy, title, weather, &m, (255, 130, 90), &menu, Pose::default(), Pose::default(), 620);
                    status_msg = m; status_col = (255, 130, 90);
                }
            }
            weather = match weather {
                Weather::Sun(n) if n > 1 => Weather::Sun(n - 1),
                Weather::Rain(n) if n > 1 => Weather::Rain(n - 1),
                Weather::Sand(n) if n > 1 => Weather::Sand(n - 1),
                _ => Weather::None,
            };
        }

        if enemy.hp <= 0 {
            let win_msg = format!("★ {} fainted! {} WINS in {} turns! ★", enemy.name, team[*active].name, turns);
            animate_pause(out, gfx, &team[*active], enemy, title, weather, &win_msg, (90, 240, 125), &menu, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 1350);
            return DuelOutcome::PlayerWon(turns);
        }

        if team[*active].hp <= 0 {
            let faint_msg = format!("{} fainted!", team[*active].name);
            animate_pause(out, gfx, &team[*active], enemy, title, weather, &faint_msg, (255, 95, 95), &menu, Pose { hide: true, shift: 0, hop: 0 }, Pose::default(), 950);
            let alive: Vec<usize> = team.iter().enumerate().filter(|(_, f)| f.hp > 0).map(|(i, _)| i).collect();
            if alive.is_empty() {
                return DuelOutcome::PlayerLost(turns);
            } else if alive.len() == 1 {
                *active = alive[0];
                gfx.invalidate();
                status_msg = format!("Go! {}!", team[*active].name);
                status_col = team[*active].color;
            } else {
                loop {
                    if let Some(next_i) = pick_switch_member(out, team, *active) {
                        *active = next_i;
                        gfx.invalidate();
                        status_msg = format!("Go! {}!", team[*active].name);
                        status_col = team[*active].color;
                        break;
                    }
                }
            }
        }
    }
}

pub fn run_fight_mode(p1_opt: Option<&str>, p2_opt: Option<&str>, muted: bool, shiny: bool, bgm_override: Option<BgmTrack>) {
    let is_ranked = p2_opt.is_none();
    let p1_query = match p1_opt {
        Some("--box") => {
            let bx = load_box_slugs();
            if bx.is_empty() { ((rand_seed() % 1025) + 1).to_string() }
            else { bx[(rand_seed() as usize) % bx.len()].clone() }
        }
        Some(q) => q.to_string(),
        None => ((rand_seed() % 1025) + 1).to_string(),
    };
    let p2_query = match p2_opt {
        Some("--box") => {
            let bx = load_box_slugs();
            if bx.is_empty() { ((rand_seed() % 1025) + 1).to_string() }
            else { bx[(rand_seed().wrapping_add(7) as usize) % bx.len()].clone() }
        }
        Some(q) => q.to_string(),
        None => ((rand_seed().wrapping_mul(31) % 1025) + 1).to_string(),
    };

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Entering Battle Arena (loading animated sprites)...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));

    let (d1, d2) = thread::scope(|s| {
        let h1 = s.spawn(|| fetch_pokemon(&p1_query, false));
        let h2 = s.spawn(|| fetch_pokemon(&p2_query, false));
        (h1.join().ok().flatten(), h2.join().ok().flatten())
    });
    let (Some(d1), Some(d2)) = (d1, d2) else {
        pb.finish_and_clear();
        eprintln!("  {}", "Could not load one or both Pokemon for battle.".red().bold());
        return;
    };

    let opp_shiny = rand_seed() % 25 == 0;
    let (f1, mut f2) = thread::scope(|s| {
        let h1 = s.spawn(|| Fighter::build(d1, true, shiny, 1.0));
        let h2 = s.spawn(|| Fighter::build(d2, false, opp_shiny, 1.0));
        (h1.join().unwrap(), h2.join().unwrap())
    });
    pb.finish_and_clear();

    let (p1_name, p2_name, p2_data) = (f1.name.clone(), f2.name.clone(), f2.data.clone());
    let mut team = vec![f1];
    let mut active = 0usize;
    let mut potions = 2u32;

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&f2.types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, muted);
    let outcome = {
        let _guard = BattleScreenGuard::enter();
        let mut out = io::stdout();
        let mut gfx = ArenaGfx::new();
        let title = if is_ranked { format!("RANKED BATTLE  |  {} VS {}", p1_name, p2_name) }
            else { format!("CUSTOM BATTLE  |  {} VS {}", p1_name, p2_name) };
        run_interactive_duel(
            &mut out, &mut gfx, &mut team, &mut active, &mut f2,
            &title, &mut potions, is_ranked, TowerRelics::default(), &mut bgm, &mut track,
        )
    };
    bgm.stop();

    match outcome {
        DuelOutcome::PlayerWon(turns) => {
            println!("\n  {}", format!("VICTORY! {} defeated {} in {} turns!", p1_name, p2_name, turns).bright_green().bold());
            if is_ranked { record_ranked_result(true, &p1_name, &p2_name, turns); show_streak(); }
        }
        DuelOutcome::PlayerLost(turns) => {
            println!("\n  {}", format!("DEFEAT! {} was defeated by {} in {} turns.", p1_name, p2_name, turns).red().bold());
            if is_ranked { record_ranked_result(false, &p1_name, &p2_name, turns); show_streak(); }
        }
        DuelOutcome::Caught(turns) => {
            println!("\n  {}", format!("CAUGHT! {} joined your PC Box in {} turns!", p2_name, turns).bright_yellow().bold());
            crate::modes::catch_pokemon(&p2_data);
            if is_ranked { record_ranked_result(true, &p1_name, &p2_name, turns); show_streak(); }
        }
        DuelOutcome::Fled => {
            println!("\n  {}\n", "Got away safely!".yellow());
        }
    }
}

fn pick_tower_relic(out: &mut io::Stdout, floor: u32, team: &mut [Fighter], relics: &mut TowerRelics, potions: &mut u32) -> bool {
    let (tw, th) = term_dims();
    let w = tw.saturating_sub(6).clamp(52, 86);
    let col0 = tw.saturating_sub(w) / 2 + 1;
    let row0 = th.saturating_sub(11) / 2 + 1;
    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J");
    let _ = write!(out, "\x1b[{};{}H{}", row0, col0, format!("╭{}╮", "─".repeat(w - 2)).bright_yellow());
    let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 1, col0, center_str(&format!("FLOOR {} CLEARED! CHOOSE A TOWER RELIC", floor), w - 4).bright_cyan().bold());
    let _ = write!(out, "\x1b[{};{}H{}", row0 + 2, col0, format!("├{}┤", "─".repeat(w - 2)).bright_yellow());
    let opts = [
        "[1] Sacred Elixir   — Full Team Heal + Revive + Restore All PP + 1 Potion",
        "[2] Choice Relic    — +15% Attack & Sp. Atk permanently + Heal 50% HP",
        "[3] Aegis Relic     — +15% Max HP, Defense & Sp. Def + Heal 50% HP",
        "[4] Razor Relic     — +18% Speed & Double Crit Rate + Heal 50% HP",
        "[Q] Cash Out & Exit Battle Tower",
    ];
    for (i, o) in opts.iter().enumerate() {
        let lines = wrap_text(o, w - 4);
        let txt = lines.first().map(|s| s.as_str()).unwrap_or(o);
        let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 3 + i, col0, pad_right(txt, w - 4).bright_white());
    }
    let _ = write!(out, "\x1b[{};{}H{}", row0 + 8, col0, format!("╰{}╯", "─".repeat(w - 2)).bright_yellow());
    let _ = out.flush();

    loop {
        if event::poll(Duration::from_millis(30)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() {
                if k.kind == KeyEventKind::Press {
                    match k.code {
                        KeyCode::Char('1') => {
                            for f in team.iter_mut() {
                                f.hp = f.max_hp;
                                f.status = Status::None;
                                f.stages = [0; 5];
                                for m in &mut f.moves { m.pp = m.max_pp; }
                            }
                            *potions += 1;
                            return true;
                        }
                        KeyCode::Char('2') => {
                            relics.atk_pct += 15;
                            for f in team.iter_mut() {
                                f.atk = (f.atk as f32 * 1.15).round() as i32;
                                f.spa = (f.spa as f32 * 1.15).round() as i32;
                                if f.hp > 0 { f.hp = (f.hp + f.max_hp / 2).min(f.max_hp); }
                                f.stages = [0; 5];
                            }
                            return true;
                        }
                        KeyCode::Char('3') => {
                            relics.hp_pct += 15;
                            for f in team.iter_mut() {
                                f.max_hp = (f.max_hp as f32 * 1.15).round() as i32;
                                f.def = (f.def as f32 * 1.15).round() as i32;
                                f.spd = (f.spd as f32 * 1.15).round() as i32;
                                if f.hp > 0 { f.hp = (f.hp + f.max_hp / 2).min(f.max_hp); }
                                f.stages = [0; 5];
                            }
                            return true;
                        }
                        KeyCode::Char('4') => {
                            relics.spe_pct += 18;
                            relics.crit_bonus = true;
                            for f in team.iter_mut() {
                                f.spe = (f.spe as f32 * 1.18).round() as i32;
                                if f.hp > 0 { f.hp = (f.hp + f.max_hp / 2).min(f.max_hp); }
                                f.stages = [0; 5];
                            }
                            return true;
                        }
                        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => return false,
                        _ => {}
                    }
                }
            }
        }
    }
}

pub fn run_tower_mode(team_spec: Option<&str>, muted: bool, shiny: bool, bgm_override: Option<BgmTrack>) {
    let mut picks: Vec<String> = match team_spec {
        Some(spec) if spec.trim().eq_ignore_ascii_case("--box") => {
            let mut bx = load_box_slugs();
            bx.truncate(3);
            bx
        }
        Some(spec) => spec.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(3).collect(),
        None => vec![],
    };
    let defaults = ["gengar", "charizard-mega-x", "lucario"];
    while picks.len() < 3 {
        let fb = defaults[picks.len()].to_string();
        picks.push(fb);
    }

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.magenta} Assembling Battle Tower squad (loading animated sprites)...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));

    let mut team: Vec<Fighter> = thread::scope(|s| {
        let hs: Vec<_> = picks.iter().map(|q| {
            let q = q.clone();
            s.spawn(move || fetch_pokemon(&q, false).map(|d| Fighter::build(d, true, shiny, 1.0)))
        }).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    pb.finish_and_clear();

    if team.is_empty() {
        eprintln!("  {}", "Could not load your Battle Tower team.".red().bold());
        return;
    }

    let bosses = [
        "scizor", "garchomp", "tyranitar", "metagross-mega",
        "dragapult", "rayquaza", "mewtwo-mega-y", "arceus", "necrozma-ultra", "eternatus",
    ];
    let mut floor: u32 = 1;
    let mut cleared: u32 = 0;
    let mut active: usize = 0;
    let mut potions: u32 = 3;
    let mut relics = TowerRelics::default();

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&team[0].types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, muted);

    {
        let _guard = BattleScreenGuard::enter();
        let mut out = io::stdout();
        let mut gfx = ArenaGfx::new();

        loop {
            let is_boss = floor == 4 || floor >= 7;
            let is_champ = floor >= 7;
            let opp_query = if is_boss {
                bosses[((floor as usize).wrapping_add(rand_seed() as usize)) % bosses.len()].to_string()
            } else {
                ((rand_seed().wrapping_mul(17).wrapping_add(floor * 37) % 1025) + 1).to_string()
            };

            let (tw, th) = term_dims();
            let load_msg = center_str(&format!("BATTLE TOWER — FLOOR {} — Summoning Challenger...", floor), tw).bright_magenta().bold().to_string();
            let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[{};1H{}", th / 2, load_msg);
            let _ = out.flush();

            let Some(opp_data) = fetch_pokemon(&opp_query, false) else { break; };
            let mult = 0.90 + (floor as f32 * 0.06);
            let mut enemy = Fighter::build(opp_data, false, is_champ && rand_seed() % 3 == 0, mult);
            gfx.invalidate();

            if bgm_override.is_none() {
                let desired = auto_select_track(&enemy.types, if is_champ { 7 } else if is_boss { 4 } else { 0 }, is_boss, is_champ);
                if desired != track {
                    let was_m = bgm.is_muted();
                    bgm.stop();
                    track = desired;
                    bgm = BgmPlayer::start(track, was_m);
                }
            }

            let tier = if floor == 7 { "CHAMPION" } else if floor > 7 { "ENDLESS" } else if floor == 4 { "FRONTIER BOSS" } else { "CHALLENGER" };
            let relic_s = if relics.atk_pct + relics.hp_pct + relics.spe_pct > 0 {
                format!(" | +{}A/+{}H/+{}S", relics.atk_pct, relics.hp_pct, relics.spe_pct)
            } else { String::new() };
            let title = format!("TOWER F{} [{}]: {} VS {}{}", floor, tier, team[active].name, enemy.name, relic_s);

            match run_interactive_duel(
                &mut out, &mut gfx, &mut team, &mut active, &mut enemy,
                &title, &mut potions, false, relics, &mut bgm, &mut track,
            ) {
                DuelOutcome::PlayerWon(_) => {
                    cleared = floor;
                    record_tower_floor(cleared);
                    if !pick_tower_relic(&mut out, floor, &mut team, &mut relics, &mut potions) {
                        break;
                    }
                    if team[active].hp <= 0 {
                        if let Some(i) = team.iter().position(|f| f.hp > 0) { active = i; }
                    }
                    floor += 1;
                }
                DuelOutcome::PlayerLost(_) | DuelOutcome::Fled => break,
                DuelOutcome::Caught(_) => { cleared = floor; floor += 1; }
            }
        }
    }
    bgm.stop();

    println!("\n  {}", format!("BATTLE TOWER RUN COMPLETE — Cleared {} Floor(s)!", cleared).bright_magenta().bold());
    show_streak();
}
