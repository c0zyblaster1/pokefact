use std::env;
use std::io::{self, Cursor, Write};
use std::thread;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::battle::{build_optimal_movepool, BattleMove};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_opaque, fetch_animated_form_frames, render_image_halfblock,
    render_vs_hd_artwork, render_vs_pixel_artwork, resize_hq, scale_pixel_art_for_gfx, vs_emblem,
};
use crate::{
    center_str, defensive_multipliers, detect_archetype, fetch_bytes, fetch_pokemon, get_stat,
    hp_bar, pad_left, pad_right, rand_seed, spawn_play_cry, term_dims, type_rgb, wrap_text, Rgb,
};

#[derive(Clone, Copy, PartialEq)]
enum VsStatus { None, Burn, Paralyze, Sleep(u8), Poison(u8) }

impl VsStatus {
    fn tag(self) -> &'static str {
        match self {
            VsStatus::None => "", VsStatus::Burn => " [BRN]", VsStatus::Paralyze => " [PAR]",
            VsStatus::Sleep(_) => " [SLP]", VsStatus::Poison(_) => " [PSN]",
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

#[derive(Clone, Copy, PartialEq)]
enum VsItem { None, Leftovers, SitrusBerry, LifeOrb, FocusSash }

impl VsItem {
    fn tag(self) -> &'static str {
        match self {
            VsItem::None => "None",
            VsItem::Leftovers => "Leftovers",
            VsItem::SitrusBerry => "Sitrus Berry",
            VsItem::LifeOrb => "Life Orb",
            VsItem::FocusSash => "Focus Sash",
        }
    }
}

#[derive(Clone)]
struct VsFighter {
    name: String, height_m: f32, types: Vec<String>, ability: String, color: Rgb,
    hp: i32, max_hp: i32, atk: i32, def: i32, spa: i32, spd: i32, spe: i32,
    stages: [i32; 5], status: VsStatus, item: VsItem, flash_fire: bool,
    outrage_lock: Option<(usize, u8)>, confused: u8, moves: Vec<BattleMove>,
}

#[derive(Clone)]
struct VsStep {
    turn: u32, p1_attacks: bool, move_name: String, move_type: String, is_status: bool,
    dmg: i32, hp1_before: i32, hp2_before: i32, hp1_after: i32, hp2_after: i32,
    st1: VsStatus, st2: VsStatus, it1: VsItem, it2: VsItem,
    stg1: [i32; 5], stg2: [i32; 5], weather: Weather, log_text: String, col: Rgb,
}

enum PaneRow {
    Sep,
    Text(String),
}

struct VsScreenGuard { used_stty: bool }

impl VsScreenGuard {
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

impl Drop for VsScreenGuard {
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

fn ability_is(f: &VsFighter, key: &str) -> bool { f.ability.to_lowercase().contains(key) }

fn pick_optimal_item(hp_base: i32, def_base: i32, spd_base: i32, spe_base: i32) -> VsItem {
    let bulk = hp_base + def_base + spd_base;
    if bulk >= 290 { VsItem::Leftovers }
    else if bulk < 215 && spe_base >= 90 { VsItem::FocusSash }
    else if spe_base >= 100 { VsItem::LifeOrb }
    else { VsItem::SitrusBerry }
}

fn build_vs_fighter(data: &Value) -> VsFighter {
    let name = data["name"].as_str().unwrap_or("UNKNOWN").to_string();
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
    let duel_hp = ((hp_b * 2 + 125) as f32 * 1.45).round() as i32;
    let max_hp = if is_gmax { (duel_hp as f32 * 1.30).round() as i32 } else { duel_hp };
    let (atk, spa) = (atk_b * 2 + 36, spa_b * 2 + 36);
    let item = pick_optimal_item(hp_b, def_b, spd_b, spe_b);
    let moves = build_optimal_movepool(data, &types, atk, spa, true);

    VsFighter {
        name, height_m, types, ability, color, hp: max_hp, max_hp, atk, spa,
        def: def_b * 2 + 36, spd: spd_b * 2 + 36, spe: spe_b * 2 + 36,
        stages: [0; 5], status: VsStatus::None, item, flash_fire: false,
        outrage_lock: None, confused: 0, moves,
    }
}

fn calc_dmg(mv: &BattleMove, atk: &VsFighter, def: &VsFighter, weather: Weather, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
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
    if mv.is_physical && atk.status == VsStatus::Burn { off *= 0.5; }
    let mut df = ((if mv.is_physical { def.def } else { def.spd } as f32) * stage_mult(if crit && def_stage > 0 { 0 } else { def_stage })).max(1.0);
    if matches!(weather, Weather::Sand(_)) && !mv.is_physical && def.types.iter().any(|t| t.eq_ignore_ascii_case("Rock")) { df *= 1.5; }

    let stab = if atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) { if ability_is(atk, "adaptability") { 2.0 } else { 1.5 } } else { 1.0 };
    let item_m = if atk.item == VsItem::LifeOrb { 1.3 } else { 1.0 };
    let shield_m = if def.hp == def.max_hp && (ability_is(def, "multiscale") || ability_is(def, "shadow shield")) { 0.5 } else { 1.0 };
    let dmg = ((((22.0 * pow * (off / df)) / 50.0) + 2.0) * stab * eff * weather_m * item_m * shield_m * (if crit { 1.5 } else { 1.0 }) * roll).round().max(1.0) as i32;
    (dmg, eff, None)
}

fn best_move_index(atk: &VsFighter, def: &VsFighter, weather: Weather) -> usize {
    if let Some((locked_i, _)) = atk.outrage_lock { return locked_i; }
    let def_threat = def.moves.iter().filter(|m| !m.is_status && m.pp > 0)
        .map(|m| calc_dmg(m, def, atk, weather, false, 0.95).0).max().unwrap_or(55);
    let atk_faster = eff_speed(atk) >= eff_speed(def);
    let (mut best_i, mut best_s) = (0usize, -10_000i32);

    for (i, mv) in atk.moves.iter().enumerate() {
        if mv.pp <= 0 { continue; }
        let mut sc = -40i32;
        if mv.is_status {
            if mv.healing > 0 && atk.hp * 100 <= atk.max_hp * 52 && (atk.hp + atk.max_hp / 2).min(atk.max_hp) > def_threat {
                sc = 210;
            } else if mv.target_self && !mv.stat_changes.is_empty() && atk.stages.iter().sum::<i32>() < 3 && atk.hp > (def_threat * 3 / 2) {
                sc = 165;
            } else if !mv.target_self && def.status == VsStatus::None && def.hp * 100 > def.max_hp * 45 {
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
                if mv.drain < 0 && dmg < def.hp { sc -= (dmg * (-mv.drain) / 120).min(60); }
                if mv.name.eq_ignore_ascii_case("Outrage") && dmg < def.hp { sc -= 28; }
                if mv.priority > 0 && !atk_faster && atk.hp <= def_threat { sc += 70; }
            }
        }
        if sc > best_s { best_s = sc; best_i = i; }
    }
    best_i
}

fn eff_speed(f: &VsFighter) -> i32 {
    ((f.spe as f32) * stage_mult(f.stages[4]) * if f.status == VsStatus::Paralyze { 0.5 } else { 1.0 }).round() as i32
}

fn apply_move_self_drops(f: &mut VsFighter, mv_name: &str) -> &'static str {
    match mv_name.to_lowercase().as_str() {
        "close combat" | "headlong rush" => { f.stages[1] = (f.stages[1] - 1).clamp(-6, 6); f.stages[3] = (f.stages[3] - 1).clamp(-6, 6); " [-1 Def/SpD]" }
        "draco meteor" | "overheat" | "leaf storm" => { f.stages[2] = (f.stages[2] - 2).clamp(-6, 6); " [-2 SpA]" }
        "superpower" => { f.stages[0] = (f.stages[0] - 1).clamp(-6, 6); f.stages[1] = (f.stages[1] - 1).clamp(-6, 6); " [-1 Atk/Def]" }
        "v-create" => { f.stages[1] = (f.stages[1] - 1).clamp(-6, 6); f.stages[3] = (f.stages[3] - 1).clamp(-6, 6); f.stages[4] = (f.stages[4] - 1).clamp(-6, 6); " [-1 Def/SpD/Spe]" }
        _ => "",
    }
}

fn simulate_full_battle(mut f1: VsFighter, mut f2: VsFighter) -> (Vec<VsStep>, i32, i32, String) {
    let mut weather = Weather::None;
    let mut steps = Vec::new();

    for p1_entry in [true, false] {
        let (aname, ab, acol) = if p1_entry { (f1.name.clone(), f1.ability.clone(), f1.color) } else { (f2.name.clone(), f2.ability.clone(), f2.color) };
        let ab_low = ab.to_lowercase();
        let entry_msg = if ab_low.contains("drought") || ab_low.contains("desolate land") {
            weather = Weather::Sun(6);
            Some(format!("ENTRY: {}'s {} intensified the sun! (Fire 1.5x)", aname, ab))
        } else if ab_low.contains("drizzle") || ab_low.contains("primordial sea") {
            weather = Weather::Rain(6);
            Some(format!("ENTRY: {}'s {} summoned heavy rain! (Water 1.5x)", aname, ab))
        } else if ab_low.contains("sand stream") {
            weather = Weather::Sand(6);
            Some(format!("ENTRY: {}'s {} whipped up a sandstorm!", aname, ab))
        } else if ab_low.contains("intimidate") {
            let tgt_name = {
                let tgt = if p1_entry { &mut f2 } else { &mut f1 };
                tgt.stages[0] = (tgt.stages[0] - 1).clamp(-6, 6);
                tgt.name.clone()
            };
            Some(format!("ENTRY: {}'s Intimidate cut {}'s Attack (-1)!", aname, tgt_name))
        } else { None };
        if let Some(msg) = entry_msg {
            steps.push(VsStep {
                turn: 0, p1_attacks: p1_entry, move_name: ab, move_type: "Normal".into(), is_status: true,
                dmg: 0, hp1_before: f1.hp, hp2_before: f2.hp, hp1_after: f1.hp, hp2_after: f2.hp,
                st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                stg1: f1.stages, stg2: f2.stages, weather, log_text: msg, col: acol,
            });
        }
    }

    let mut seed = rand_seed();
    let mut next_rng = || -> u32 { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); seed >> 16 };

    for turn in 1..=80u32 {
        if f1.hp <= 0 || f2.hp <= 0 { break; }
        let (m1_i, m2_i) = (best_move_index(&f1, &f2, weather), best_move_index(&f2, &f1, weather));
        let (p1_p, p2_p) = (f1.moves[m1_i].priority, f2.moves[m2_i].priority);
        let p1_first = if p1_p != p2_p { p1_p > p2_p }
            else if eff_speed(&f1) != eff_speed(&f2) { eff_speed(&f1) > eff_speed(&f2) }
            else { next_rng() % 2 == 0 };

        for (p1_atk, m_idx) in if p1_first { [(true, m1_i), (false, m2_i)] } else { [(false, m2_i), (true, m1_i)] } {
            if f1.hp <= 0 || f2.hp <= 0 { break; }
            let (hp1_b, hp2_b) = (f1.hp, f2.hp);
            let r = next_rng();
            let atk_name = if p1_atk { f1.name.clone() } else { f2.name.clone() };
            let atk_col = if p1_atk { f1.color } else { f2.color };

            let blocked_msg = {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                if atk.confused > 0 {
                    atk.confused -= 1;
                    if r % 3 == 0 {
                        let self_dmg = (atk.max_hp / 10).max(15);
                        atk.hp = (atk.hp - self_dmg).max(0);
                        Some(format!("T{}: {} hurt itself in confusion (-{} HP)!", turn, atk.name, self_dmg))
                    } else { None }
                } else {
                    match atk.status {
                        VsStatus::Sleep(rem) if rem > 1 => { atk.status = VsStatus::Sleep(rem - 1); Some(format!("T{}: {} is fast asleep!", turn, atk.name)) }
                        VsStatus::Sleep(_) => { atk.status = VsStatus::None; None }
                        VsStatus::Paralyze if r % 4 == 0 => Some(format!("T{}: {} is paralyzed!", turn, atk.name)),
                        _ => None,
                    }
                }
            };
            if let Some(msg) = blocked_msg {
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: "Status".into(), move_type: "Normal".into(), is_status: true,
                    dmg: 0, hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, weather, log_text: msg, col: atk_col,
                });
                continue;
            }

            let mv = {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                if atk.moves[m_idx].pp > 0 { atk.moves[m_idx].pp -= 1; }
                atk.moves[m_idx].clone()
            };

            if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name.clone(), move_type: mv.mtype, is_status: true,
                    dmg: 0, hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, weather,
                    log_text: format!("T{}: {} used {} ({}% acc) — MISSED!", turn, atk_name, mv.name, mv.accuracy), col: atk_col,
                });
                continue;
            }

            if mv.is_status {
                let mut msg = format!("T{}: {} used {} ({})!", turn, atk_name, mv.name, mv.mtype);
                if mv.healing > 0 {
                    let h = {
                        let atk = if p1_atk { &mut f1 } else { &mut f2 };
                        let heal = (atk.max_hp * mv.healing / 100).max(25);
                        atk.hp = (atk.hp + heal).min(atk.max_hp);
                        heal
                    };
                    msg = format!("T{}: {} used {} -> recovered +{} HP!", turn, atk_name, mv.name, h);
                } else if !mv.stat_changes.is_empty() {
                    let note = {
                        let tgt = if mv.target_self == p1_atk { &mut f1 } else { &mut f2 };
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
                    msg = format!("T{}: {} used {} ({})!", turn, atk_name, mv.name, note);
                } else {
                    let def_msg = {
                        let def = if p1_atk { &mut f2 } else { &mut f1 };
                        if def.status == VsStatus::None {
                            match mv.ailment.as_str() {
                                "burn" => { def.status = VsStatus::Burn; Some(format!("T{}: {} used {} -> {} BURNED!", turn, atk_name, mv.name, def.name)) }
                                "paralysis" => { def.status = VsStatus::Paralyze; Some(format!("T{}: {} used {} -> {} PARALYZED!", turn, atk_name, mv.name, def.name)) }
                                "sleep" => { def.status = VsStatus::Sleep(((r % 3) + 1) as u8); Some(format!("T{}: {} used {} -> {} ASLEEP!", turn, atk_name, mv.name, def.name)) }
                                "poison" => { def.status = VsStatus::Poison(1); Some(format!("T{}: {} used {} -> {} POISONED!", turn, atk_name, mv.name, def.name)) }
                                _ => None,
                            }
                        } else { None }
                    };
                    if let Some(m) = def_msg { msg = m; }
                }
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: true,
                    dmg: 0, hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, weather, log_text: msg, col: atk_col,
                });
                continue;
            }

            let crit = r % 16 == 0;
            let roll = 0.85 + ((r % 16) as f32 * 0.01);
            let (mut dmg, eff, ab) = if p1_atk { calc_dmg(&mv, &f1, &f2, weather, crit, roll) } else { calc_dmg(&mv, &f2, &f1, weather, crit, roll) };

            if let Some(ab_name) = ab {
                let msg = {
                    let def = if p1_atk { &mut f2 } else { &mut f1 };
                    if ab_name == "Flash Fire" { def.flash_fire = true; }
                    else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
                    format!("T{}: {}'s {} blocked {}!", turn, def.name, ab_name, mv.name)
                };
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: false,
                    dmg: 0, hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, weather, log_text: msg, col: (110, 235, 255),
                });
                continue;
            }

            let mut notes = String::new();
            {
                let def = if p1_atk { &mut f2 } else { &mut f1 };
                if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 {
                    if ability_is(def, "sturdy") { dmg = def.hp - 1; notes.push_str(" [Sturdy!]"); }
                    else if def.item == VsItem::FocusSash { def.item = VsItem::None; dmg = def.hp - 1; notes.push_str(" [Focus Sash!]"); }
                }
                def.hp = (def.hp - dmg).max(0);
                if def.hp > 0 && def.item == VsItem::SitrusBerry && def.hp * 2 <= def.max_hp {
                    def.item = VsItem::None;
                    let bh = (def.max_hp / 4).max(30);
                    def.hp = (def.hp + bh).min(def.max_hp);
                    notes.push_str(&format!(" [Sitrus +{}]", bh));
                }
            }
            {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                if mv.drain > 0 && dmg > 0 {
                    let heal = (dmg * mv.drain / 100).max(1);
                    atk.hp = (atk.hp + heal).min(atk.max_hp);
                    notes.push_str(&format!(" (+{} drain)", heal));
                } else if mv.drain < 0 && dmg > 0 {
                    let rec = (dmg * (-mv.drain) / 100).max(1);
                    atk.hp = (atk.hp - rec).max(0);
                    notes.push_str(&format!(" (-{} recoil)", rec));
                }
                if atk.item == VsItem::LifeOrb && dmg > 0 && atk.hp > 0 {
                    let lo = (atk.max_hp / 10).max(1);
                    atk.hp = (atk.hp - lo).max(0);
                    notes.push_str(&format!(" (-{} Orb)", lo));
                }
                notes.push_str(apply_move_self_drops(atk, &mv.name));
                if mv.name.eq_ignore_ascii_case("Outrage") {
                    match atk.outrage_lock {
                        None => { atk.outrage_lock = Some((m_idx, 1)); }
                        Some((_, rem)) if rem > 0 => { atk.outrage_lock = Some((m_idx, rem - 1)); }
                        Some(_) => { atk.outrage_lock = None; atk.confused = 2; notes.push_str(" [Confused!]"); }
                    }
                }
            }

            let tag = if eff >= 3.9 { " [4x]" } else if eff >= 1.9 { " [2x]" } else if eff == 0.0 { " [0x]" } else if eff <= 0.51 { " [0.5x]" } else { " [1x]" };
            let ctag = if crit { " CRIT!" } else { "" };
            let cat = if mv.is_physical { "Phys" } else { "Spec" };
            let (dn, dhp, dmax) = if p1_atk { (&f2.name, f2.hp, f2.max_hp) } else { (&f1.name, f1.hp, f1.max_hp) };
            let pct_dmg = (dmg as f32 / dmax.max(1) as f32 * 100.0).round() as i32;
            let msg = format!("T{}: {} -> {} ({}/{} {}BP): -{} HP ({}%){}{}{} | {}: {}/{}", turn, atk_name, mv.name, mv.mtype, cat, mv.power, dmg, pct_dmg, ctag, tag, notes, dn, dhp, dmax);
            steps.push(VsStep {
                turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: false,
                dmg, hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                stg1: f1.stages, stg2: f2.stages, weather, log_text: msg, col: atk_col,
            });
        }

        for f in [&mut f1, &mut f2] {
            if f.hp == 0 { continue; }
            if f.item == VsItem::Leftovers && f.hp < f.max_hp { f.hp = (f.hp + (f.max_hp / 16).max(1)).min(f.max_hp); }
            if matches!(weather, Weather::Sand(_)) && !f.types.iter().any(|t| matches!(t.to_lowercase().as_str(), "rock" | "ground" | "steel")) {
                f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0);
            }
            match f.status {
                VsStatus::Burn => f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0),
                VsStatus::Poison(n) => { f.hp = (f.hp - (f.max_hp * n as i32 / 16).max(1)).max(0); f.status = VsStatus::Poison(n.saturating_add(1).min(6)); }
                _ => {}
            }
        }
        weather = match weather {
            Weather::Sun(n) if n > 1 => Weather::Sun(n - 1),
            Weather::Rain(n) if n > 1 => Weather::Rain(n - 1),
            Weather::Sand(n) if n > 1 => Weather::Sand(n - 1),
            _ => Weather::None,
        };
    }

    let winner = if f1.hp > 0 && f2.hp == 0 { f1.name.clone() }
        else if f2.hp > 0 && f1.hp == 0 { f2.name.clone() }
        else if (f1.hp as f32 / f1.max_hp as f32) > (f2.hp as f32 / f2.max_hp as f32) { f1.name.clone() }
        else if (f2.hp as f32 / f2.max_hp as f32) > (f1.hp as f32 / f1.max_hp as f32) { f2.name.clone() }
        else { "DRAW".into() };
    (steps, f1.hp, f2.hp, winner)
}

fn fx_projectile(mv_name: &str, mtype: &str, is_status: bool, p1_atk: bool, step: usize, w: usize) -> String {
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

fn fmt_hud_name(name: &str, height_m: f32, st: VsStatus, max_w: usize) -> String {
    let with_h = format!("{} ({:.1}m){}", name, height_m, st.tag());
    if with_h.chars().count() <= max_w { return pad_right(&with_h, max_w); }
    let no_h = format!("{}{}", name, st.tag());
    if no_h.chars().count() <= max_w { return pad_right(&no_h, max_w); }
    if max_w >= 4 {
        let cut: String = no_h.chars().take(max_w - 1).collect();
        format!("{}…", cut)
    } else {
        no_h.chars().take(max_w).collect()
    }
}

fn fetch_pixel_vs_frame(data: &Value, shiny: bool) -> Vec<(DynamicImage, u64)> {
    let url = if shiny {
        data["shiny_sprite"].as_str().filter(|s| !s.is_empty())
            .or_else(|| data["hd_artwork_shiny"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| data["normal_sprite"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| data["hd_artwork"].as_str())
            .unwrap_or("")
    } else {
        data["normal_sprite"].as_str().filter(|s| !s.is_empty())
            .or_else(|| data["hd_artwork"].as_str())
            .unwrap_or("")
    };
    if let Some(bytes) = fetch_bytes(url) {
        if let Ok(img) = image::load_from_memory(&bytes) {
            let (w, h) = img.dimensions();
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
            for (x, y, p) in img.pixels() {
                if p[3] > 20 {
                    x0 = x0.min(x); y0 = y0.min(y);
                    x1 = x1.max(x); y1 = y1.max(y);
                }
            }
            let cropped = if x1 >= x0 && y1 >= y0 {
                img.crop_imm(x0, y0, (x1 - x0) + 1, (y1 - y0) + 1)
            } else { img };
            return vec![(cropped, 160)];
        }
    }
    fetch_animated_form_frames(data, false, shiny, 1)
}

fn bake_proportional_frames(
    raw1: &[(DynamicImage, u64)], h1: f32,
    raw2: &[(DynamicImage, u64)], h2: f32,
    usable_w: usize, max_rows: usize, max_upscale: f32,
) -> (Vec<(usize, Vec<String>, u64)>, Vec<(usize, Vec<String>, u64)>) {
    let max_px_h = (max_rows.max(3) * 2) as f32;
    let (v1, v2) = (visual_scale(h1), visual_scale(h2));
    let ref_v = v1.max(v2).max(0.95);
    let (f1, f2) = ((v1 / ref_v).clamp(0.45, 1.0), (v2 / ref_v).clamp(0.45, 1.0));

    let aspect = |r: &[(DynamicImage, u64)]| -> f32 {
        r.first().map(|(im, _)| { let (w, h) = im.dimensions(); (w.max(1) as f32 / h.max(1) as f32).clamp(0.45, 2.2) }).unwrap_or(1.0)
    };
    let (w1_want, w2_want) = ((max_px_h * f1 * aspect(raw1)).max(6.0), (max_px_h * f2 * aspect(raw2)).max(6.0));
    let (total, uw) = ((w1_want + w2_want).max(1.0), usable_w.max(12) as f32);
    let (mw1, mw2) = if total <= uw {
        (w1_want.ceil() as u32, w2_want.ceil() as u32)
    } else {
        let r = uw / total;
        ((w1_want * r).floor().max(6.0) as u32, (w2_want * r).floor().max(6.0) as u32)
    };
    let mh_cap = (max_rows as u32) * 2;
    let mh1 = ((((max_px_h * f1).round() as u32 + 1) / 2) * 2).clamp(4, mh_cap);
    let mh2 = ((((max_px_h * f2).round() as u32 + 1) / 2) * 2).clamp(4, mh_cap);

    let bake = |raw: &[(DynamicImage, u64)], mw: u32, mh: u32| -> Vec<(usize, Vec<String>, u64)> {
        if raw.is_empty() { return vec![(6, vec!["[Art]".into()], 160)]; }
        let (rw, rh) = raw[0].0.dimensions();
        let (fw, fh) = if rw <= mw && rh <= mh {
            let k = (mw / rw.max(1)).min(mh / rh.max(1)).max(1);
            let sc_k = (k as f32).min(max_upscale).max(1.0);
            (((rw as f32 * sc_k).round() as u32).clamp(4, mw), ((((rh as f32 * sc_k).round() as u32 + 1) / 2) * 2).clamp(4, mh))
        } else {
            let sc = (mw as f32 / rw.max(1) as f32).min(mh as f32 / rh.max(1) as f32);
            (((rw as f32 * sc).round() as u32).clamp(4, mw), ((((rh as f32 * sc).round() as u32 + 1) / 2) * 2).clamp(4, mh))
        };
        raw.iter().map(|(im, d)| {
            let (sw, rows) = render_image_halfblock(&resize_hq(im, fw, fh), false);
            (sw, rows, *d)
        }).collect()
    };
    (bake(raw1, mw1, mh1), bake(raw2, mw2, mh2))
}

fn bake_fighter_gfx(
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

fn build_telemetry_rows(
    f1: &VsFighter, f2: &VsFighter,
    hp1: i32, hp2: i32,
    st1: VsStatus, st2: VsStatus,
    it1: VsItem, it2: VsItem,
    stg1: [i32; 5], stg2: [i32; 5],
    wth: Weather,
    active_step: Option<&VsStep>,
    tel_cw: usize,
) -> Vec<PaneRow> {
    let mut s1 = f1.clone();
    s1.hp = hp1; s1.status = st1; s1.item = it1; s1.stages = stg1;
    let mut s2 = f2.clone();
    s2.hp = hp2; s2.status = st2; s2.item = it2; s2.stages = stg2;

    let (sp1, sp2) = (eff_speed(&s1), eff_speed(&s2));
    let mut rows: Vec<PaneRow> = Vec::new();
    rows.push(PaneRow::Text(center_str("LIVE BATTLE TELEMETRY", tel_cw).truecolor(80, 240, 255).bold().to_string()));
    rows.push(PaneRow::Sep);

    rows.push(PaneRow::Text(pad_right("SPEED TIER", tel_cw).truecolor(255, 215, 70).bold().to_string()));
    let n1_short: String = f1.name.chars().take(12).collect();
    let n2_short: String = f2.name.chars().take(12).collect();
    rows.push(PaneRow::Text(pad_right(&format!("P1 {:<12} {:>3} SPE", n1_short, sp1), tel_cw).truecolor(f1.color.0, f1.color.1, f1.color.2).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("P2 {:<12} {:>3} SPE", n2_short, sp2), tel_cw).truecolor(f2.color.0, f2.color.1, f2.color.2).to_string()));
    let sp_lead = if sp1 > sp2 { format!("FASTER: {} (+{})", n1_short, sp1 - sp2) }
        else if sp2 > sp1 { format!("FASTER: {} (+{})", n2_short, sp2 - sp1) }
        else { "SPEED TIE (50/50)".into() };
    rows.push(PaneRow::Text(pad_right(&sp_lead, tel_cw).truecolor(90, 235, 115).bold().to_string()));
    rows.push(PaneRow::Sep);

    rows.push(PaneRow::Text(pad_right("FIELD & MODIFIERS", tel_cw).truecolor(255, 215, 70).bold().to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("Weather: {}", wth.tag()), tel_cw).truecolor(130, 225, 255).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("P1: {} | {}", f1.ability, it1.tag()), tel_cw).truecolor(205, 215, 230).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("P2: {} | {}", f2.ability, it2.tag()), tel_cw).truecolor(205, 215, 230).to_string()));
    let (st_s1, st_s2) = (format_stages(&stg1), format_stages(&stg2));
    if !st_s1.is_empty() { rows.push(PaneRow::Text(pad_right(&format!("P1 Stg: {}", st_s1), tel_cw).yellow().to_string())); }
    if !st_s2.is_empty() { rows.push(PaneRow::Text(pad_right(&format!("P2 Stg: {}", st_s2), tel_cw).yellow().to_string())); }
    rows.push(PaneRow::Sep);

    let push_calcs = |rows: &mut Vec<PaneRow>, hdr: &str, atk: &VsFighter, def: &VsFighter, col: Rgb| {
        rows.push(PaneRow::Text(pad_right(hdr, tel_cw).truecolor(col.0, col.1, col.2).bold().to_string()));
        let mut scored: Vec<(i32, String, Rgb)> = Vec::new();
        for mv in &atk.moves {
            if mv.is_status { continue; }
            let (dmin, eff, ab) = calc_dmg(mv, atk, def, wth, false, 0.85);
            let (dmax, _, _) = calc_dmg(mv, atk, def, wth, false, 1.00);
            let mc = type_rgb(&mv.mtype);
            let mshort: String = mv.name.chars().take(13).collect();
            let line = if let Some(abn) = ab {
                format!("{:<13} BLOCK({})", mshort, abn.chars().take(6).collect::<String>())
            } else if eff == 0.0 {
                format!("{:<13} IMMUNE (0%)", mshort)
            } else {
                let p1 = (dmin as f32 / def.max_hp.max(1) as f32 * 100.0).round() as i32;
                let p2 = (dmax as f32 / def.max_hp.max(1) as f32 * 100.0).round() as i32;
                let e_t = if eff >= 3.9 { "4x" } else if eff >= 1.9 { "2x" } else if eff <= 0.51 { ".5" } else { "1x" };
                format!("{:<13} {:>2}-{:>3}% [{}]", mshort, p1.min(999), p2.min(999), e_t)
            };
            scored.push((dmax, line, mc));
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, line, mc) in scored.into_iter().take(4) {
            rows.push(PaneRow::Text(pad_right(&line, tel_cw).truecolor(mc.0, mc.1, mc.2).to_string()));
        }
    };

    push_calcs(&mut rows, &format!("{} MOVE CALCS", n1_short), &s1, &s2, f1.color);
    rows.push(PaneRow::Sep);
    push_calcs(&mut rows, &format!("{} MOVE CALCS", n2_short), &s2, &s1, f2.color);

    if let Some(st) = active_step {
        rows.push(PaneRow::Sep);
        rows.push(PaneRow::Text(pad_right("ACTIVE ACTION", tel_cw).truecolor(255, 215, 70).bold().to_string()));
        let tgt_max = if st.p1_attacks { f2.max_hp } else { f1.max_hp };
        let pct = (st.dmg as f32 / tgt_max.max(1) as f32 * 100.0).round() as i32;
        let desc = if st.is_status {
            format!("T{}: {} (Status)", st.turn, st.move_name)
        } else {
            format!("T{}: {} (-{} / {}%)", st.turn, st.move_name, st.dmg, pct)
        };
        rows.push(PaneRow::Text(pad_right(&desc, tel_cw).truecolor(st.col.0, st.col.1, st.col.2).bold().to_string()));
    }

    rows
}

fn play_animated_vs(d1: &Value, d2: &Value, f1: &VsFighter, f2: &VsFighter, steps: &[VsStep], winner: &str, auto_loop: bool, shiny: bool) {
    let (raw1, raw2) = thread::scope(|s| {
        let h1 = s.spawn(|| fetch_animated_form_frames(d1, false, shiny, 36));
        let h2 = s.spawn(|| fetch_animated_form_frames(d2, false, shiny, 36));
        (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
    });

    let gfx_proto = detect_terminal_gfx();
    let _guard = VsScreenGuard::enter();
    let mut out = io::stdout();
    let gold = (255, 215, 70);

    let mut cache_dims = (0usize, 0usize);
    let (mut hb1_frames, mut hb2_frames) = (Vec::new(), Vec::new());
    let (mut gfx1_frames, mut gfx2_frames): (Vec<(String, u64)>, Vec<(String, u64)>) = (Vec::new(), Vec::new());
    let (mut uc1, mut ur1, mut uc2, mut ur2) = (1usize, 1usize, 1usize, 1usize);

    let mut step_idx: usize = 0;
    let mut phase: usize = 0;
    let mut paused = false;
    let mut finished = steps.is_empty();
    let speeds: [f32; 4] = [0.5, 1.0, 1.5, 2.0];
    let mut spd_i: usize = 1;
    let mut scroll_offset: usize = 0;
    let mut auto_follow = true;
    let mut phase_timer = Instant::now();

    let (mut f1_idx, mut f2_idx) = (0usize, 0usize);
    let (mut next_f1, mut next_f2) = (Instant::now(), Instant::now());
    let mut prev_p1_pose = (false, 0usize);
    let mut prev_p2_pose = (false, 0usize);
    let mut ui_dirty = true;
    let mut full_clear = true;
    let mut p1_dirty = true;
    let mut p2_dirty = true;
    let mut last_win_flash = Instant::now();
    let mut win_flash = false;

    loop {
        let now = Instant::now();

        if !paused && !finished {
            let base_ms: u64 = if phase == 4 { 380 } else if phase == 6 { 1050 } else { 210 };
            let target_ms = (base_ms as f32 / speeds[spd_i]).round().max(60.0) as u64;
            if phase_timer.elapsed() >= Duration::from_millis(target_ms) {
                phase_timer = now;
                if phase < 6 {
                    phase += 1;
                } else if step_idx + 1 < steps.len() {
                    step_idx += 1;
                    phase = 0;
                    if auto_follow { scroll_offset = 0; }
                } else if auto_loop {
                    step_idx = 0; phase = 0;
                    if auto_follow { scroll_offset = 0; }
                } else {
                    finished = true;
                }
                ui_dirty = true;
            }
        } else if finished && last_win_flash.elapsed() >= Duration::from_millis(360) {
            win_flash = !win_flash;
            last_win_flash = now;
            ui_dirty = true;
        }

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        { break; }
                        match k.code {
                            KeyCode::Char(' ') => { paused = !paused; phase_timer = Instant::now(); }
                            KeyCode::Up | KeyCode::Char('w') | KeyCode::Char('W') => { auto_follow = false; scroll_offset = scroll_offset.saturating_add(1); }
                            KeyCode::Down | KeyCode::Char('s') | KeyCode::Char('S') => { scroll_offset = scroll_offset.saturating_sub(1); if scroll_offset == 0 { auto_follow = true; } }
                            KeyCode::Right | KeyCode::Char('n') | KeyCode::Char('N') => {
                                if !steps.is_empty() {
                                    if finished { finished = false; step_idx = 0; phase = 5; }
                                    else if step_idx + 1 < steps.len() { step_idx += 1; phase = 5; }
                                    else { finished = true; phase = 6; }
                                    phase_timer = Instant::now();
                                    if auto_follow { scroll_offset = 0; }
                                }
                            }
                            KeyCode::Left | KeyCode::Char('b') | KeyCode::Char('B') => {
                                if !steps.is_empty() { finished = false; step_idx = step_idx.saturating_sub(1); phase = 5; phase_timer = Instant::now(); }
                            }
                            KeyCode::Char('r') | KeyCode::Char('R') => {
                                step_idx = 0; phase = 0; finished = steps.is_empty(); paused = false; auto_follow = true; scroll_offset = 0; phase_timer = Instant::now();
                            }
                            KeyCode::Char('+') | KeyCode::Char('=') => { spd_i = (spd_i + 1).min(speeds.len() - 1); }
                            KeyCode::Char('-') | KeyCode::Char('_') => { spd_i = spd_i.saturating_sub(1); }
                            _ => {}
                        }
                        ui_dirty = true;
                    }
                    Event::Resize(_, _) => {
                        cache_dims = (0, 0);
                        ui_dirty = true;
                        full_clear = true;
                    }
                    _ => {}
                }
            }
        }

        let (tw, th) = term_dims();
        let show_tel = tw >= 120 && th >= 26;
        let is_micro = tw < 38 || th < 17;
        let tel_cw: usize = if show_tel { if tw >= 165 { 36 } else { 32 } } else { 0 };
        let tel_in: usize = if show_tel { tel_cw + 2 } else { 0 };

        let total_w = if is_micro { tw.max(20) }
            else if show_tel { tw.saturating_sub(4).clamp(116, 184) }
            else if tw <= 72 { tw.saturating_sub(2).max(34) }
            else { tw.saturating_sub(4).clamp(68, 118) };

        let left_in = if show_tel { total_w.saturating_sub(tel_in + 3) } else { total_w.saturating_sub(2) };
        let cw = left_in.saturating_sub(2).max(16);
        let is_wide = cw >= 78;
        let is_big = cw >= 108 && th >= 32;
        let margin = if is_micro { String::new() } else { " ".repeat(if tw > total_w + 1 { (tw - total_w) / 2 } else { 0 }) };
        let col0 = margin.len() + 1;

        let log_view_rows: usize = if is_micro { 2 } else if is_big { 8 } else if th >= 34 { 6 } else if th >= 26 { 4 } else { 3 };
        let hud_overhead: usize = if is_wide { 12 } else { 11 };
        let max_sp_rows: usize = if is_big { th.saturating_sub(hud_overhead + log_view_rows).clamp(8, 26) }
            else if is_wide { th.saturating_sub(hud_overhead + log_view_rows).clamp(6, 20) }
            else if is_micro { th.saturating_sub(9 + log_view_rows).clamp(3, 6) }
            else { th.saturating_sub(11 + log_view_rows).clamp(5, 14) };

        let vs_w_gfx = if cw >= 60 { 15 } else if cw >= 42 { 11 } else if cw >= 28 { 6 } else { 2 };
        let slot_w_gfx = cw.saturating_sub(vs_w_gfx + 2) / 2;
        let use_gfx = gfx_proto.is_some() && !is_micro && slot_w_gfx >= 12 && max_sp_rows >= 5;

        if cache_dims != (tw, th) {
            cache_dims = (tw, th);
            if use_gfx {
                let (is_kitty, is_sixel) = gfx_proto.unwrap();
                let (v1, v2) = (visual_scale(f1.height_m), visual_scale(f2.height_m));
                let ref_v = v1.max(v2).max(0.95);
                let (hf1, hf2) = ((v1 / ref_v).clamp(0.58, 1.0), (v2 / ref_v).clamp(0.58, 1.0));
                let ((c1, r1, g1), (c2, r2, g2)) = thread::scope(|s| {
                    let j1 = s.spawn(|| bake_fighter_gfx(&raw1, slot_w_gfx, max_sp_rows, hf1, is_kitty, is_sixel, 78));
                    let j2 = s.spawn(|| bake_fighter_gfx(&raw2, slot_w_gfx, max_sp_rows, hf2, is_kitty, is_sixel, 79));
                    (j1.join().unwrap(), j2.join().unwrap())
                });
                uc1 = c1; ur1 = r1; gfx1_frames = g1;
                uc2 = c2; ur2 = r2; gfx2_frames = g2;
            } else {
                let vs_reserve: usize = if is_big { 19 } else if is_wide { 15 } else if is_micro { 4 } else { 12 };
                let max_upscale: f32 = if is_big { 2.5 } else if is_wide { 1.85 } else { 1.15 };
                (hb1_frames, hb2_frames) = bake_proportional_frames(&raw1, f1.height_m, &raw2, f2.height_m, cw.saturating_sub(vs_reserve), max_sp_rows, max_upscale);
            }
            f1_idx = 0; f2_idx = 0;
            next_f1 = now; next_f2 = now;
            full_clear = true;
            ui_dirty = true;
            p1_dirty = true;
            p2_dirty = true;
        }

        let (hp1, hp2, st1, st2, it1, it2, stg1, stg2, wth, logged_count) = if steps.is_empty() {
            (f1.max_hp, f2.max_hp, VsStatus::None, VsStatus::None, f1.item, f2.item, [0; 5], [0; 5], Weather::None, 0)
        } else if finished {
            let last = steps.last().unwrap();
            (last.hp1_after, last.hp2_after, last.st1, last.st2, last.it1, last.it2, last.stg1, last.stg2, last.weather, steps.len())
        } else {
            let cur = &steps[step_idx];
            if phase >= 5 { (cur.hp1_after, cur.hp2_after, cur.st1, cur.st2, cur.it1, cur.it2, cur.stg1, cur.stg2, cur.weather, step_idx + 1) }
            else { (cur.hp1_before, cur.hp2_before, cur.st1, cur.st2, cur.it1, cur.it2, cur.stg1, cur.stg2, cur.weather, step_idx + 1) }
        };

        let (hide1, hide2, sh1, sh2) = if finished || steps.is_empty() {
            (hp1 == 0, hp2 == 0, 0usize, 0usize)
        } else {
            let cur = &steps[step_idx];
            (
                !cur.p1_attacks && cur.dmg > 0 && phase == 5,
                cur.p1_attacks && cur.dmg > 0 && phase == 5,
                if cur.p1_attacks && !cur.is_status && (phase == 1 || phase == 2) { 2 } else { 0 },
                if !cur.p1_attacks && !cur.is_status && (phase == 1 || phase == 2) { 2 } else { 0 },
            )
        };

        let p1_pose = (hide1, sh1);
        let p2_pose = (hide2, sh2);
        let p1_pose_changed = p1_pose != prev_p1_pose;
        let p2_pose_changed = p2_pose != prev_p2_pose;
        if p1_pose_changed { prev_p1_pose = p1_pose; p1_dirty = true; }
        if p2_pose_changed { prev_p2_pose = p2_pose; p2_dirty = true; }

        if now >= next_f1 {
            let len = if use_gfx { gfx1_frames.len() } else { hb1_frames.len() };
            if len > 1 && !hide1 {
                f1_idx = (f1_idx + 1) % len;
                let d = if use_gfx { gfx1_frames[f1_idx].1 } else { hb1_frames[f1_idx].2 };
                next_f1 = now + Duration::from_millis(d.clamp(40, 220));
                p1_dirty = true;
                if !use_gfx { ui_dirty = true; }
            } else {
                next_f1 = now + Duration::from_millis(120);
            }
        }
        if now >= next_f2 {
            let len = if use_gfx { gfx2_frames.len() } else { hb2_frames.len() };
            if len > 1 && !hide2 {
                f2_idx = (f2_idx + 1) % len;
                let d = if use_gfx { gfx2_frames[f2_idx].1 } else { hb2_frames[f2_idx].2 };
                next_f2 = now + Duration::from_millis(d.clamp(40, 220));
                p2_dirty = true;
                if !use_gfx { ui_dirty = true; }
            } else {
                next_f2 = now + Duration::from_millis(120);
            }
        }

        if !ui_dirty && !p1_dirty && !p2_dirty && !full_clear { continue; }

        let arena_start_idx: usize = if is_wide { 5 } else { 4 };
        let arena_start_row: usize = 2 + arena_start_idx;
        let arena_h = if use_gfx {
            max_sp_rows
        } else {
            let l1_h = hb1_frames.get(f1_idx % hb1_frames.len().max(1)).map(|(_, l, _)| l.len()).unwrap_or(3);
            let l2_h = hb2_frames.get(f2_idx % hb2_frames.len().max(1)).map(|(_, l, _)| l.len()).unwrap_or(3);
            l1_h.max(l2_h).max(3).min(max_sp_rows)
        };

        let mut buf = String::with_capacity(24576);
        buf.push_str("\x1b[?2026h");
        if full_clear {
            buf.push_str("\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
            ui_dirty = true;
            p1_dirty = true;
            p2_dirty = true;
        }

        let (vs_w, vs_rows) = if use_gfx {
            vs_emblem(vs_w_gfx + 2, arena_h)
        } else {
            let w1 = hb1_frames.get(f1_idx % hb1_frames.len().max(1)).map(|(w, _, _)| *w).unwrap_or(6);
            let w2 = hb2_frames.get(f2_idx % hb2_frames.len().max(1)).map(|(w, _, _)| *w).unwrap_or(6);
            let avail_mid = cw.saturating_sub(w1 + w2 + 2);
            if w1 + w2 + 2 > cw { (0, vec![]) }
            else if avail_mid < 6 { (2, vec!["VS"]) }
            else { vs_emblem(avail_mid, arena_h) }
        };

        if ui_dirty {
            let state_str = if finished { format!("WINNER: {}", winner) }
                else if paused { format!("PAUSED {}/{}", step_idx + 1, steps.len()) }
                else { format!("{:.1}x Move {}/{}", speeds[spd_i], step_idx + 1, steps.len()) };
            let top_title = if is_micro { format!("{} | Q", state_str) }
                else if is_wide { format!("POKEFACT VS ANALYZER  |  {}  |  WEATHER: {}  |  Q / Ctrl+C", state_str, wth.tag()) }
                else { format!("VS ANALYZER | {} | Q", state_str) };

            let mut left_rows: Vec<PaneRow> = Vec::new();
            left_rows.push(PaneRow::Text(center_str(&top_title, cw).truecolor(gold.0, gold.1, gold.2).bold().to_string()));
            left_rows.push(PaneRow::Sep);

            if is_wide {
                let side_w = (cw.saturating_sub(4)) / 2;
                let mid_sp = cw.saturating_sub(side_w * 2);
                let n1 = fmt_hud_name(&f1.name, f1.height_m, st1, side_w);
                let n2 = fmt_hud_name(&f2.name, f2.height_m, st2, side_w);
                left_rows.push(PaneRow::Text(format!("{}{}{}", n1.truecolor(f1.color.0, f1.color.1, f1.color.2).bold(), " ".repeat(mid_sp), n2.truecolor(f2.color.0, f2.color.1, f2.color.2).bold())));

                let (hp1_s, hp2_s) = (format!("{}/{}", hp1, f1.max_hp), format!("{}/{}", hp2, f2.max_hp));
                let hp_w = (if is_big { 22 } else { 15 }).min(side_w.saturating_sub(6 + hp1_s.len().max(hp2_s.len())).max(6));
                let h1_draw = format!("HP {} {}", hp_bar(hp1, f1.max_hp, hp_w), hp1_s);
                let h2_draw = format!("HP {} {}", hp_bar(hp2, f2.max_hp, hp_w), hp2_s);
                let (h1_vis, h2_vis) = (6 + hp_w + hp1_s.len(), 6 + hp_w + hp2_s.len());
                left_rows.push(PaneRow::Text(format!("{}{}{}{}{}", h1_draw, " ".repeat(side_w.saturating_sub(h1_vis)), " ".repeat(mid_sp), h2_draw, " ".repeat(side_w.saturating_sub(h2_vis)))));

                let t1_info = format!("{} | {} | {} {}", f1.types.join("/"), f1.ability, it1.tag(), format_stages(&stg1));
                let t2_info = format!("{} | {} | {} {}", f2.types.join("/"), f2.ability, it2.tag(), format_stages(&stg2));
                left_rows.push(PaneRow::Text(format!("{}{}{}", pad_right(&t1_info, side_w).dimmed(), " ".repeat(mid_sp), pad_right(&t2_info, side_w).dimmed())));
            } else {
                let (hp1_s, hp2_s) = (format!("{}/{}", hp1, f1.max_hp), format!("{}/{}", hp2, f2.max_hp));
                let max_hp_s = hp1_s.len().max(hp2_s.len());
                let hp_w = (if is_micro { 4 } else if cw >= 48 { 12 } else { 7 }).min(cw.saturating_sub(max_hp_s + 10).max(3));
                let name_w = cw.saturating_sub(hp_w + 4 + max_hp_s).max(6);
                let n1 = fmt_hud_name(&f1.name, f1.height_m, st1, name_w);
                let n2 = fmt_hud_name(&f2.name, f2.height_m, st2, name_w);
                let (p1_vis, p2_vis) = (name_w + hp_w + 4 + hp1_s.len(), name_w + hp_w + 4 + hp2_s.len());
                left_rows.push(PaneRow::Text(format!("{} {} {}{}", n1.truecolor(f1.color.0, f1.color.1, f1.color.2).bold(), hp_bar(hp1, f1.max_hp, hp_w), hp1_s, " ".repeat(cw.saturating_sub(p1_vis)))));
                left_rows.push(PaneRow::Text(format!("{} {} {}{}", n2.truecolor(f2.color.0, f2.color.1, f2.color.2).bold(), hp_bar(hp2, f2.max_hp, hp_w), hp2_s, " ".repeat(cw.saturating_sub(p2_vis)))));
            }

            if use_gfx {
                for _ in 0..arena_h { left_rows.push(PaneRow::Text(String::new())); }
            } else {
                let (w1, l1, _) = &hb1_frames[f1_idx % hb1_frames.len().max(1)];
                let (w2, l2, _) = &hb2_frames[f2_idx % hb2_frames.len().max(1)];
                let avail = cw.saturating_sub(*w1 + *w2 + vs_w);
                let left_m = (avail / 4 + sh1).min(avail);
                let right_m = (avail / 4 + sh2).min(avail.saturating_sub(left_m));
                let mid_tot = avail.saturating_sub(left_m + right_m);
                let (m1, m2, vs_top) = (mid_tot / 2, mid_tot - mid_tot / 2, arena_h.saturating_sub(vs_rows.len()) / 2);
                for r in 0..arena_h {
                    let (t1, t2) = (arena_h.saturating_sub(l1.len()), arena_h.saturating_sub(l2.len()));
                    let s1 = if hide1 || r < t1 { " ".repeat(*w1) } else { l1[r - t1].clone() };
                    let s2 = if hide2 || r < t2 { " ".repeat(*w2) } else { l2[r - t2].clone() };
                    let mid = if vs_w > 0 && r >= vs_top && r < vs_top + vs_rows.len() {
                        vs_rows[r - vs_top].truecolor(gold.0, gold.1, gold.2).bold().to_string()
                    } else { " ".repeat(vs_w) };
                    left_rows.push(PaneRow::Text(format!("{}{}{}{}{}{}{}", " ".repeat(left_m), s1, " ".repeat(m1), mid, " ".repeat(m2), s2, " ".repeat(right_m))));
                }
            }

            let (fx_txt, fx_col) = if finished {
                let col = if win_flash { (90, 235, 115) } else { gold };
                (center_str(&format!("★ WINNER: {} ({} turns) ★", winner, steps.last().map(|s| s.turn).unwrap_or(1)), cw), col)
            } else if let Some(cur) = steps.get(step_idx) {
                let txt = if phase < 5 { fx_projectile(&cur.move_name, &cur.move_type, cur.is_status, cur.p1_attacks, phase, cw) }
                    else if cur.dmg > 0 { center_str(&format!("✖  -{} HP!  ✖", cur.dmg), cw) }
                    else { center_str("✦ EFFECT ✦", cw) };
                let c = if phase >= 5 && cur.dmg > 0 { (255, 95, 95) } else { type_rgb(&cur.move_type) };
                (txt, c)
            } else { (String::new(), gold) };
            left_rows.push(PaneRow::Text(pad_right(&fx_txt, cw).truecolor(fx_col.0, fx_col.1, fx_col.2).bold().to_string()));

            left_rows.push(PaneRow::Sep);
            let mut flat_log: Vec<(String, Rgb)> = Vec::new();
            for (i, st) in steps.iter().take(logged_count).enumerate() {
                let prefix = if !finished && i == step_idx { "▸ " } else { "  " };
                for (li, line) in wrap_text(&st.log_text, cw.saturating_sub(2)).into_iter().enumerate() {
                    flat_log.push((format!("{}{}", if li == 0 { prefix } else { "  " }, line), st.col));
                }
            }
            let max_scroll = flat_log.len().saturating_sub(log_view_rows);
            if scroll_offset > max_scroll { scroll_offset = max_scroll; }
            let end_line = flat_log.len().saturating_sub(scroll_offset);
            let start_line = end_line.saturating_sub(log_view_rows);
            for row_i in 0..log_view_rows {
                if let Some((txt, col)) = flat_log.get(start_line + row_i) {
                    left_rows.push(PaneRow::Text(pad_right(txt, cw).truecolor(col.0, col.1, col.2).to_string()));
                } else {
                    left_rows.push(PaneRow::Text(" ".repeat(cw)));
                }
            }

            left_rows.push(PaneRow::Sep);
            let ctrl_bar = if cw >= 74 {
                "[SPACE] Pause  [↑/↓] Scroll Log  [←/→] Step Move  [R] Replay  [+/-] Speed  [Q] Quit"
            } else if cw >= 46 {
                "[SPC]Pause [W/S]Scroll [N/B]Step [R]Replay [Q]Quit"
            } else {
                "[SPC]P [W/S]Log [R]Rep [Q]Quit"
            };
            left_rows.push(PaneRow::Text(center_str(ctrl_bar, cw).truecolor(175, 200, 225).to_string()));

            let bv = "│".truecolor(gold.0, gold.1, gold.2).to_string();
            let mid_col = col0 + 1 + left_in;
            let vs_col = col0 + 2 + cw.saturating_sub(vs_w) / 2;
            let vs_top = arena_h.saturating_sub(vs_rows.len()) / 2;

            if show_tel {
                let mut right_rows = build_telemetry_rows(f1, f2, hp1, hp2, st1, st2, it1, it2, stg1, stg2, wth, steps.get(step_idx), tel_cw);
                let max_body = th.saturating_sub(2).max(left_rows.len());
                right_rows.truncate(max_body);
                let total_rows = left_rows.len().max(right_rows.len());
                while left_rows.len() < total_rows { left_rows.insert(left_rows.len() - 2, PaneRow::Text(" ".repeat(cw))); }
                while right_rows.len() < total_rows { right_rows.push(PaneRow::Text(" ".repeat(tel_cw))); }

                let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
                buf.push_str(&format!("\x1b[1;{}H{}", col0, top));
                for i in 0..total_rows {
                    let r1 = 2 + i;
                    let is_arena_row = use_gfx && i >= arena_start_idx && i < arena_start_idx + arena_h;
                    if is_arena_row {
                        let ar = i - arena_start_idx;
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                        if vs_w > 0 && ar >= vs_top && ar < vs_top + vs_rows.len() {
                            buf.push_str(&format!("\x1b[{};{}H{}", r1, vs_col, vs_rows[ar - vs_top].truecolor(gold.0, gold.1, gold.2).bold()));
                        }
                        match &right_rows[i] {
                            PaneRow::Sep => {
                                let rs = format!("├{}┤", "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
                                buf.push_str(&format!("\x1b[{};{}H{}", r1, mid_col, rs));
                            }
                            PaneRow::Text(r) => {
                                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, mid_col, bv, r, bv));
                            }
                        }
                    } else {
                        match (&left_rows[i], &right_rows[i]) {
                            (PaneRow::Sep, PaneRow::Sep) => {
                                let s = format!("├{}┼{}┤", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
                                buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, s));
                            }
                            (PaneRow::Sep, PaneRow::Text(r)) => {
                                let ls = format!("├{}┤", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2);
                                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, col0, ls, r, bv));
                            }
                            (PaneRow::Text(l), PaneRow::Sep) => {
                                let rs = format!("├{}┤", "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
                                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, col0, bv, l, rs));
                            }
                            (PaneRow::Text(l), PaneRow::Text(r)) => {
                                buf.push_str(&format!("\x1b[{};{}H{} {} {} {} {}", r1, col0, bv, l, bv, r, bv));
                            }
                        }
                    }
                }
                let bot = format!("╰{}┴{}╯", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
                buf.push_str(&format!("\x1b[{};{}H{}", 2 + total_rows, col0, bot));
            } else {
                let top = format!("╭{}╮", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2);
                buf.push_str(&format!("\x1b[1;{}H{}", col0, top));
                for (i, row) in left_rows.iter().enumerate() {
                    let r1 = 2 + i;
                    let is_arena_row = use_gfx && i >= arena_start_idx && i < arena_start_idx + arena_h;
                    if is_arena_row {
                        let ar = i - arena_start_idx;
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                        if vs_w > 0 && ar >= vs_top && ar < vs_top + vs_rows.len() {
                            buf.push_str(&format!("\x1b[{};{}H{}", r1, vs_col, vs_rows[ar].truecolor(gold.0, gold.1, gold.2).bold()));
                        }
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, mid_col, bv));
                    } else {
                        match row {
                            PaneRow::Sep => {
                                let s = format!("├{}┤", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2);
                                buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, s));
                            }
                            PaneRow::Text(l) => {
                                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, col0, bv, l, bv));
                            }
                        }
                    }
                }
                let bot = format!("╰{}╯", "─".repeat(left_in)).truecolor(gold.0, gold.1, gold.2);
                buf.push_str(&format!("\x1b[{};{}H{}", 2 + left_rows.len(), col0, bot));
            }
            ui_dirty = false;
        }

        if use_gfx {
            let (is_kitty, _) = gfx_proto.unwrap();
            let p1_slot_col = col0 + 2;
            let p2_slot_col = col0 + 2 + cw.saturating_sub(slot_w_gfx);

            if p1_dirty {
                if p1_pose_changed && !full_clear {
                    if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=78,q=2\x1b\\"); }
                    let blanks = " ".repeat(slot_w_gfx);
                    for ar in 0..arena_h {
                        buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + ar, p1_slot_col, blanks));
                    }
                }
                if !hide1 && !gfx1_frames.is_empty() {
                    let base_x = p1_slot_col + slot_w_gfx.saturating_sub(uc1) / 2;
                    let p1_x = (base_x + sh1).min(p1_slot_col + slot_w_gfx.saturating_sub(uc1));
                    let p1_y = arena_start_row + arena_h.saturating_sub(ur1);
                    let (payload, _) = &gfx1_frames[f1_idx % gfx1_frames.len()];
                    buf.push_str(&format!("\x1b[{};{}H{}", p1_y, p1_x, payload));
                }
                p1_dirty = false;
            }
            if p2_dirty {
                if p2_pose_changed && !full_clear {
                    if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=79,q=2\x1b\\"); }
                    let blanks = " ".repeat(slot_w_gfx);
                    for ar in 0..arena_h {
                        buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + ar, p2_slot_col, blanks));
                    }
                }
                if !hide2 && !gfx2_frames.is_empty() {
                    let base_x = p2_slot_col + slot_w_gfx.saturating_sub(uc2) / 2;
                    let p2_x = base_x.saturating_sub(sh2).max(p2_slot_col);
                    let p2_y = arena_start_row + arena_h.saturating_sub(ur2);
                    let (payload, _) = &gfx2_frames[f2_idx % gfx2_frames.len()];
                    buf.push_str(&format!("\x1b[{};{}H{}", p2_y, p2_x, payload));
                }
                p2_dirty = false;
            }
        } else {
            p1_dirty = false;
            p2_dirty = false;
        }

        full_clear = false;
        buf.push_str("\x1b[?2026l");
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();
    }
}

fn short_stat(s: &str) -> &'static str {
    match s.to_lowercase().as_str() {
        "hp" => "HP", "attack" => "ATK", "defense" => "DEF",
        "sp. atk" => "SP.ATK", "sp. def" => "SP.DEF", "speed" => "SPEED", _ => "STAT",
    }
}

fn push_wrapped_row(out: &mut Vec<String>, margin: &str, text: &str, col: Rgb, is_bold: bool, cw: usize, gold: Rgb) {
    let bv = "│".truecolor(gold.0, gold.1, gold.2);
    for line in wrap_text(text, cw) {
        let p = pad_right(&line, cw);
        let s = if is_bold { p.truecolor(col.0, col.1, col.2).bold() } else { p.truecolor(col.0, col.1, col.2) };
        out.push(format!("{}{} {} {}", margin, bv, s, bv));
    }
}

fn build_vs_sprite_lines(
    l1: &str, w1: usize, lines1: &[String], c1: Rgb,
    l2: &str, w2: usize, lines2: &[String], c2: Rgb,
    tw: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let gold = (255, 215, 70);
    let cell1 = w1.max(l1.chars().count()).max(18);
    let cell2 = w2.max(l2.chars().count()).max(18);
    let max_sp_h = lines1.len().max(lines2.len());
    let avail_mid = tw.saturating_sub(cell1 + cell2 + 6);
    let (vs_w, vs_badge) = vs_emblem(avail_mid, max_sp_h);

    if cell1 + cell2 + vs_w + 6 <= tw {
        let total_w = cell1 + vs_w + cell2 + 4;
        let margin = " ".repeat(tw.saturating_sub(total_w) / 2);
        out.push(format!(
            "{}{}  {}  {}",
            margin,
            center_str(l1, cell1).truecolor(c1.0, c1.1, c1.2).bold(),
            " ".repeat(vs_w),
            center_str(l2, cell2).truecolor(c2.0, c2.1, c2.2).bold()
        ));
        out.push(String::new());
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
            out.push(format!("{}{}  {}  {}", margin, s1, mid, s2));
        }
        out.push(String::new());
    } else {
        let (_, stack_badge) = vs_emblem(tw.saturating_sub(4), 7);
        out.push(center_str(l1, tw).truecolor(c1.0, c1.1, c1.2).bold().to_string());
        out.push(String::new());
        let lp1 = " ".repeat(tw.saturating_sub(w1) / 2);
        for l in lines1 { out.push(format!("{}{}", lp1, l)); }
        out.push(String::new());
        for row in stack_badge { out.push(center_str(row, tw).truecolor(gold.0, gold.1, gold.2).bold().to_string()); }
        out.push(String::new());
        out.push(center_str(l2, tw).truecolor(c2.0, c2.1, c2.2).bold().to_string());
        out.push(String::new());
        let lp2 = " ".repeat(tw.saturating_sub(w2) / 2);
        for l in lines2 { out.push(format!("{}{}", lp2, l)); }
        out.push(String::new());
    }
    out
}

pub fn run_vs_mode(p1_name: &str, p2_name: &str, play_audio: bool, animate: bool, infinite: bool, shiny: bool, hd_mode: bool) {
    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.yellow} Loading forms, items & optimal movesets...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));

    let (d1, d2) = thread::scope(|s| {
        let (h1, h2) = (s.spawn(|| fetch_pokemon(p1_name, false)), s.spawn(|| fetch_pokemon(p2_name, false)));
        (h1.join().ok().flatten(), h2.join().ok().flatten())
    });
    let (Some(d1), Some(d2)) = (d1, d2) else {
        pb.finish_and_clear();
        eprintln!("  {}", "Could not load one or both Pokemon/forms for VS mode.".red().bold());
        return;
    };

    let (f1, f2) = thread::scope(|s| {
        let (h1, h2) = (s.spawn(|| build_vs_fighter(&d1)), s.spawn(|| build_vs_fighter(&d2)));
        (h1.join().unwrap(), h2.join().unwrap())
    });
    let (steps, end_hp1, end_hp2, winner) = simulate_full_battle(f1.clone(), f2.clone());
    pb.finish_and_clear();

    let audio_h = if play_audio {
        spawn_play_cry(d1["id"].as_i64().unwrap_or(0), d1["raw_slug"].as_str().unwrap_or(&f1.name).to_string(), d1["cry_url"].as_str().unwrap_or("").to_string())
    } else { None };

    if animate || infinite {
        play_animated_vs(&d1, &d2, &f1, &f2, &steps, &winner, infinite, shiny);
        println!("\n  {}", format!("VS BATTLE TRANSCRIPT: {} vs {} (Winner: {})", f1.name, f2.name, winner).truecolor(255, 215, 70).bold());
        for st in &steps { println!("  {}", st.log_text.truecolor(st.col.0, st.col.1, st.col.2)); }
        println!();
        if let Some(h) = audio_h { let _ = h.join(); }
        return;
    }

    let (tw, th) = term_dims();
    let inner_w = if tw >= 120 { tw.saturating_sub(6).clamp(96, 180) } else { tw.saturating_sub(5).clamp(26, 96) };
    let (cw, gold) = (inner_w - 2, (255, 215, 70));
    let margin = " ".repeat(if tw > inner_w + 4 { (tw - (inner_w + 2)) / 2 } else { 1 });
    let bv = "│".truecolor(gold.0, gold.1, gold.2);

    let title_text = format!("FULL-POWER VS ARENA: {} ({}) VS {} ({})", f1.name, f1.types.join("/"), f2.name, f2.types.join("/"));
    let title_lines: Vec<String> = wrap_text(&title_text, inner_w + 2)
        .into_iter()
        .map(|l| format!("{}{}", margin, center_str(&l, inner_w + 2).truecolor(gold.0, gold.1, gold.2).bold()))
        .collect();

    let empty = Vec::new();
    let s1: Vec<(String, i32)> = d1["stats"].as_array().unwrap_or(&empty).iter().filter_map(|s| Some((s[0].as_str()?.into(), s[1].as_i64()? as i32))).collect();
    let s2: Vec<(String, i32)> = d2["stats"].as_array().unwrap_or(&empty).iter().filter_map(|s| Some((s[0].as_str()?.into(), s[1].as_i64()? as i32))).collect();

    let mut box_lines: Vec<String> = Vec::new();
    box_lines.push(format!("{}{}", margin, format!("╭{}╮", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    let sw = if cw >= 66 { (cw - 6) / 2 } else { (cw - 4) / 2 };
    let n1_lbl = if cw >= 66 { format!("{} ({})", f1.name, detect_archetype(&s1)) } else { f1.name.clone() };
    let n2_lbl = if cw >= 66 { format!("{} ({})", f2.name, detect_archetype(&s2)) } else { f2.name.clone() };
    box_lines.push(format!("{}{} {}{}{} {}", margin, bv, pad_right(&n1_lbl, sw).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(), center_str("VS", cw - sw * 2).truecolor(gold.0, gold.1, gold.2).bold(), pad_left(&n2_lbl, sw).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(), bv));
    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));

    let (mut bst1, mut bst2, mut w1, mut w2) = (0, 0, 0, 0);
    for i in 0..s1.len().min(s2.len()) {
        let (v1, v2) = (s1[i].1, s2[i].1);
        bst1 += v1; bst2 += v2;
        if v1 > v2 { w1 += 1; } else if v2 > v1 { w2 += 1; }
        let lbl = short_stat(&s1[i].0);
        if cw >= 44 {
            let bw = ((cw - 20) / 2).clamp(4, 34);
            let ex = cw.saturating_sub(20 + bw * 2);
            let (c1f, c2f) = (((v1 as f32 / 255.0) * bw as f32).round().min(bw as f32) as usize, ((v2 as f32 / 255.0) * bw as f32).round().min(bw as f32) as usize);
            let b1 = format!("{}{}", "█".repeat(c1f).truecolor(f1.color.0, f1.color.1, f1.color.2), "░".repeat(bw - c1f).truecolor(55, 55, 65));
            let b2 = format!("{}{}", "█".repeat(c2f).truecolor(f2.color.0, f2.color.1, f2.color.2), "░".repeat(bw - c2f).truecolor(55, 55, 65));
            box_lines.push(format!("{}{} {} {:>3} {} vs {} {:<3}{} {}", margin, bv, pad_right(lbl, 7).bold(), v1, b1, b2, v2, " ".repeat(ex), bv));
        } else {
            let d = if v1 > v2 { format!("P1 +{}", v1 - v2) } else if v2 > v1 { format!("P2 +{}", v2 - v1) } else { "TIE".into() };
            box_lines.push(format!("{}{} {} {:>3} vs {:<3} {} {}", margin, bv, pad_right(lbl, 7).bold(), v1, v2, pad_right(&d, cw.saturating_sub(19)), bv));
        }
    }

    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    push_wrapped_row(&mut box_lines, &margin, &format!("BST: {} ({}) vs {} ({}) | Stats: {}-{} | Items: {} vs {}", f1.name, bst1, f2.name, bst2, w1, w2, f1.item.tag(), f2.item.tag()), (255, 235, 140), true, cw, gold);
    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    for st in &steps { push_wrapped_row(&mut box_lines, &margin, &st.log_text, st.col, false, cw, gold); }

    let (pct1, pct2) = (((end_hp1 as f32 / f1.max_hp as f32) * 100.0).round() as i32, ((end_hp2 as f32 / f2.max_hp as f32) * 100.0).round() as i32);
    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    let hp_w = cw.saturating_sub(24).clamp(6, 42);
    let pad_e = cw.saturating_sub(24 + hp_w);
    box_lines.push(format!("{}{} {} {} {:>3}%{} {}", margin, bv, pad_right(&f1.name, 16).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(), hp_bar(end_hp1, f1.max_hp, hp_w), pct1, " ".repeat(pad_e), bv));
    box_lines.push(format!("{}{} {} {} {:>3}%{} {}", margin, bv, pad_right(&f2.name, 16).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(), hp_bar(end_hp2, f2.max_hp, hp_w), pct2, " ".repeat(pad_e), bv));
    push_wrapped_row(&mut box_lines, &margin, &format!("WINNER: {} (KO in {} turns | Tip: add --animate or -hd!)", winner, steps.last().map(|s| s.turn).unwrap_or(1)), gold, true, cw, gold);
    box_lines.push(format!("{}{}", margin, format!("╰{}╯", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    box_lines.push(String::new());

    let l1 = format!("[P1] {} ({:.1}m)", f1.name, f1.height_m);
    let l2 = format!("[P2] {} ({:.1}m)", f2.name, f2.height_m);

    println!();
    for l in &title_lines { println!("{}", l); }
    println!();

    let rendered_gfx = if hd_mode {
        render_vs_hd_artwork(&d1, &l1, f1.color, f1.height_m, &d2, &l2, f2.color, f2.height_m, shiny, inner_w + 2)
    } else if tw >= 60 {
        render_vs_pixel_artwork(&d1, &l1, f1.color, f1.height_m, &d2, &l2, f2.color, f2.height_m, shiny, inner_w + 2)
    } else {
        false
    };

    if !rendered_gfx {
        let (raw1, raw2) = thread::scope(|s| {
            let h1 = s.spawn(|| fetch_pixel_vs_frame(&d1, shiny));
            let h2 = s.spawn(|| fetch_pixel_vs_frame(&d2, shiny));
            (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
        });
        let usable_w = if tw >= 120 { (inner_w + 2).saturating_sub(24) } else if tw >= 76 { tw.saturating_sub(20) } else { tw.saturating_sub(6) };
        let max_sp_h: usize = if th >= 50 { 32 } else if th >= 38 { 26 } else if th >= 28 { 21 } else { 15 };
        let max_up: f32 = if tw >= 140 && th >= 34 { 3.0 } else if tw >= 100 { 2.0 } else { 1.5 };
        let (b1, b2) = bake_proportional_frames(&raw1, f1.height_m, &raw2, f2.height_m, usable_w, max_sp_h, max_up);
        let (sp1, sp2) = (&b1[0], &b2[0]);
        for l in build_vs_sprite_lines(&l1, sp1.0, &sp1.1, f1.color, &l2, sp2.0, &sp2.1, f2.color, tw) {
            println!("{}", l);
        }
    }

    for l in &box_lines { println!("{}", l); }
    if let Some(h) = audio_h { let _ = h.join(); }
}
