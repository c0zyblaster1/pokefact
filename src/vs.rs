use std::collections::HashSet;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::DynamicImage;
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::battle::{fetch_move_detail, BattleMove};
use crate::graphics::{decode_gif_hq, print_vs_sprites, render_image_halfblock, render_sprite_lines, resize_hq};
use crate::{
    center_str, defensive_multipliers, detect_archetype, fetch_bytes, fetch_pokemon, get_stat,
    hp_bar, pad_left, pad_right, rand_seed, signature_move_for_type, spawn_play_cry, term_width,
    type_rgb, wrap_text, Rgb,
};

#[derive(Clone, Copy, PartialEq)]
enum VsStatus {
    None,
    Burn,
    Paralyze,
    Sleep(u8),
    Poison(u8),
}

impl VsStatus {
    fn tag(self) -> &'static str {
        match self {
            VsStatus::None => "",
            VsStatus::Burn => " [BRN]",
            VsStatus::Paralyze => " [PAR]",
            VsStatus::Sleep(_) => " [SLP]",
            VsStatus::Poison(_) => " [PSN]",
        }
    }
}

#[derive(Clone)]
struct VsFighter {
    name: String,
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
    status: VsStatus,
    flash_fire: bool,
    moves: Vec<BattleMove>,
}

#[derive(Clone)]
struct VsStep {
    turn: u32,
    p1_attacks: bool,
    move_name: String,
    move_type: String,
    is_status: bool,
    dmg: i32,
    hp1_after: i32,
    hp2_after: i32,
    st1: VsStatus,
    st2: VsStatus,
    log_text: String,
    col: Rgb,
}

struct VsScreenGuard;
impl Drop for VsScreenGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = write!(out, "\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
    }
}

fn stage_mult(s: i32) -> f32 {
    let c = s.clamp(-6, 6);
    if c >= 0 { (2.0 + c as f32) / 2.0 } else { 2.0 / (2.0 - c as f32) }
}

fn ability_is(f: &VsFighter, key: &str) -> bool {
    f.ability.to_lowercase().contains(key)
}

fn build_vs_movepool(data: &Value, types: &[String], phys: bool) -> Vec<BattleMove> {
    let mut seen = HashSet::new();
    let mut cands = Vec::new();
    let mut push = |raw: &str| {
        let slug = raw.trim().to_lowercase().replace(' ', "-").replace('\'', "");
        if !slug.is_empty() && seen.insert(slug.clone()) {
            cands.push(slug);
        }
    };

    if let Some(arr) = data["level_moves"].as_array() {
        for m in arr.iter().rev().take(8) {
            if let Some(n) = m[1].as_str() { push(n); }
        }
    }
    if let Some(arr) = data["anime_moves"].as_array() {
        for m in arr.iter().take(3) {
            if let Some(n) = m.as_str() { push(n); }
        }
    }
    if let Some(arr) = data["tm_moves"].as_array() {
        for m in arr.iter().take(4) {
            if let Some(n) = m.as_str() { push(n); }
        }
    }

    let fetched: Vec<BattleMove> = thread::scope(|s| {
        let hs: Vec<_> = cands.into_iter().take(12).map(|slug| s.spawn(move || fetch_move_detail(&slug))).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });

    let mut dmg: Vec<BattleMove> = fetched.iter().filter(|m| !m.is_status && m.power > 0 && !m.charge_turn).cloned().collect();
    let mut sup: Vec<BattleMove> = fetched.iter().filter(|m| {
        m.is_status && (!m.stat_changes.is_empty() || m.healing > 0 || matches!(m.ailment.as_str(), "burn" | "paralysis" | "sleep" | "poison"))
    }).cloned().collect();

    dmg.sort_by(|a, b| {
        let score = |m: &BattleMove| -> i32 {
            let stab = if types.iter().any(|t| t.eq_ignore_ascii_case(&m.mtype)) { 35 } else { 0 };
            let cat = if m.is_physical == phys { 20 } else { 0 };
            (m.power * m.accuracy / 100) + stab + cat + m.priority * 15
        };
        score(b).cmp(&score(a))
    });

    let mut deck: Vec<BattleMove> = dmg.into_iter().take(7).collect();
    let primary = types.first().cloned().unwrap_or_else(|| "Normal".into());
    if !deck.iter().any(|m| m.power >= 65 && m.mtype.eq_ignore_ascii_case(&primary)) {
        deck.insert(0, BattleMove {
            name: signature_move_for_type(&primary, phys).into(),
            mtype: primary.clone(),
            power: 90,
            accuracy: 95,
            is_physical: phys,
            is_status: false,
            ailment: "none".into(),
            ailment_chance: 0,
            pp: 15,
            max_pp: 15,
            priority: 0,
            drain: 0,
            healing: 0,
            stat_changes: vec![],
            target_self: false,
            charge_turn: false,
            recharge_turn: false,
            desc: String::new(),
            source: "CANON".into(),
        });
    }
    deck.extend(sup.drain(..sup.len().min(3)));
    deck
}

fn build_vs_fighter(data: &Value) -> VsFighter {
    let name = data["name"].as_str().unwrap_or("UNKNOWN").to_string();
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let ability = data["abilities"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("Inner Focus").replace(" (Hidden)", "");
    let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
    let color = type_rgb(types.first().map(|s| s.as_str()).unwrap_or("cyan"));

    let max_hp = get_stat(&stats, "HP") * 2 + 110;
    let atk = get_stat(&stats, "Attack") * 2 + 36;
    let spa = get_stat(&stats, "Sp. Atk") * 2 + 36;
    let moves = build_vs_movepool(data, &types, atk >= spa);

    VsFighter {
        name,
        types,
        ability,
        color,
        hp: max_hp,
        max_hp,
        atk,
        def: get_stat(&stats, "Defense") * 2 + 36,
        spa,
        spd: get_stat(&stats, "Sp. Def") * 2 + 36,
        spe: get_stat(&stats, "Speed") * 2 + 36,
        stages: [0; 5],
        status: VsStatus::None,
        flash_fire: false,
        moves,
    }
}

fn calc_dmg(mv: &BattleMove, atk: &VsFighter, def: &VsFighter, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
    if mv.is_status || mv.power <= 0 { return (0, 1.0, None); }
    if mv.mtype.eq_ignore_ascii_case("Ground") && ability_is(def, "levitate") { return (0, 0.0, Some("Levitate")); }
    if mv.mtype.eq_ignore_ascii_case("Fire") && ability_is(def, "flash fire") { return (0, 0.0, Some("Flash Fire")); }
    if mv.mtype.eq_ignore_ascii_case("Water") && ability_is(def, "water absorb") { return (0, 0.0, Some("Water Absorb")); }
    if mv.mtype.eq_ignore_ascii_case("Electric") && ability_is(def, "volt absorb") { return (0, 0.0, Some("Volt Absorb")); }

    let mults = defensive_multipliers(&def.types);
    let eff = mults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype)).map(|(_, &m)| m).unwrap_or(1.0);
    if eff == 0.0 { return (0, 0.0, None); }

    let mut pow = mv.power as f32;
    if ability_is(atk, "technician") && mv.power <= 60 { pow *= 1.5; }
    if atk.flash_fire && mv.mtype.eq_ignore_ascii_case("Fire") { pow *= 1.5; }
    if atk.hp * 3 <= atk.max_hp
        && ((ability_is(atk, "blaze") && mv.mtype.eq_ignore_ascii_case("Fire"))
            || (ability_is(atk, "torrent") && mv.mtype.eq_ignore_ascii_case("Water"))
            || (ability_is(atk, "overgrow") && mv.mtype.eq_ignore_ascii_case("Grass"))
            || (ability_is(atk, "swarm") && mv.mtype.eq_ignore_ascii_case("Bug")))
    {
        pow *= 1.5;
    }

    let mut off = (if mv.is_physical { atk.atk } else { atk.spa } as f32) * stage_mult(if mv.is_physical { atk.stages[0] } else { atk.stages[2] });
    if mv.is_physical && atk.status == VsStatus::Burn { off *= 0.5; }
    let df = ((if mv.is_physical { def.def } else { def.spd } as f32) * stage_mult(if mv.is_physical { def.stages[1] } else { def.stages[3] })).max(1.0);

    let stab = if atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype)) {
        if ability_is(atk, "adaptability") { 2.0 } else { 1.5 }
    } else { 1.0 };
    let base = ((22.0 * pow * (off / df)) / 50.0) + 2.0;
    let dmg = (base * stab * eff * (if crit { 1.5 } else { 1.0 }) * roll).round().max(1.0) as i32;
    (dmg, eff, None)
}

fn best_move_index(atk: &VsFighter, def: &VsFighter) -> usize {
    let mut best_i = 0usize;
    let mut best_s = -10_000i32;
    for (i, mv) in atk.moves.iter().enumerate() {
        let mut sc: i32;
        if mv.is_status {
            sc = -40;
            if mv.healing > 0 && atk.hp * 2 <= atk.max_hp {
                sc = 150;
            } else if mv.target_self && !mv.stat_changes.is_empty() && atk.stages.iter().sum::<i32>() < 2 && atk.hp * 3 > atk.max_hp * 2 {
                sc = 95;
            } else if !mv.target_self && def.status == VsStatus::None && def.hp * 2 > def.max_hp {
                sc = match mv.ailment.as_str() {
                    "sleep" => 120,
                    "burn" if def.atk >= def.spa => 115,
                    "paralysis" if atk.spe < def.spe => 110,
                    "poison" => 95,
                    _ => -40,
                };
            }
        } else {
            let (dmg, eff, ab) = calc_dmg(mv, atk, def, false, 0.93);
            if ab.is_some() || eff == 0.0 {
                sc = -5000;
            } else {
                sc = (dmg as f32 * (mv.accuracy as f32 / 100.0)) as i32;
                if dmg >= def.hp { sc += 500 + mv.priority * 100; }
                if mv.drain > 0 && atk.hp < atk.max_hp { sc += 25; }
            }
        }
        if sc > best_s { best_s = sc; best_i = i; }
    }
    best_i
}

fn eff_speed(f: &VsFighter) -> i32 {
    let mut s = (f.spe as f32) * stage_mult(f.stages[4]);
    if f.status == VsStatus::Paralyze { s *= 0.5; }
    s.round() as i32
}

/// Simulates a full, unlimited battle to KO where both Pokemon fight optimally.
fn simulate_full_battle(mut f1: VsFighter, mut f2: VsFighter) -> (Vec<VsStep>, i32, i32, String) {
    if ability_is(&f1, "intimidate") { f2.stages[0] = -1; }
    if ability_is(&f2, "intimidate") { f1.stages[0] = -1; }

    let mut steps = Vec::new();
    let mut seed = rand_seed();
    let mut next_rng = || -> u32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 16
    };

    for turn in 1..=80u32 {
        if f1.hp <= 0 || f2.hp <= 0 { break; }
        let m1_i = best_move_index(&f1, &f2);
        let m2_i = best_move_index(&f2, &f1);
        let p1_prio = f1.moves[m1_i].priority;
        let p2_prio = f2.moves[m2_i].priority;
        let p1_first = if p1_prio != p2_prio {
            p1_prio > p2_prio
        } else if eff_speed(&f1) != eff_speed(&f2) {
            eff_speed(&f1) > eff_speed(&f2)
        } else {
            next_rng() % 2 == 0
        };

        let order = if p1_first { [(true, m1_i), (false, m2_i)] } else { [(false, m2_i), (true, m1_i)] };

        for (p1_atk, m_idx) in order {
            if f1.hp <= 0 || f2.hp <= 0 { break; }
            let mv = if p1_atk { f1.moves[m_idx].clone() } else { f2.moves[m_idx].clone() };
            let r = next_rng();

            // Status skip check
            let blocked_msg = {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                match atk.status {
                    VsStatus::Sleep(rem) if rem > 1 => {
                        atk.status = VsStatus::Sleep(rem - 1);
                        Some(format!("T{}: {} is fast asleep!", turn, atk.name))
                    }
                    VsStatus::Sleep(_) => { atk.status = VsStatus::None; None }
                    VsStatus::Paralyze if r % 4 == 0 => Some(format!("T{}: {} is paralyzed!", turn, atk.name)),
                    _ => None,
                }
            };
            if let Some(msg) = blocked_msg {
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: true,
                    dmg: 0, hp1_after: f1.hp, hp2_after: f2.hp, st1: f1.status, st2: f2.status,
                    log_text: msg, col: if p1_atk { f1.color } else { f2.color },
                });
                continue;
            }

            if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
                let an = if p1_atk { &f1.name } else { &f2.name };
                let col = if p1_atk { f1.color } else { f2.color };
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name.clone(), move_type: mv.mtype, is_status: true,
                    dmg: 0, hp1_after: f1.hp, hp2_after: f2.hp, st1: f1.status, st2: f2.status,
                    log_text: format!("T{}: {} used {} — missed!", turn, an, mv.name), col,
                });
                continue;
            }

            if mv.is_status {
                let mut msg = format!("T{}: {} used {}!", turn, if p1_atk { &f1.name } else { &f2.name }, mv.name);
                if mv.healing > 0 {
                    let atk = if p1_atk { &mut f1 } else { &mut f2 };
                    let h = (atk.max_hp * mv.healing / 100).max(20);
                    atk.hp = (atk.hp + h).min(atk.max_hp);
                    msg = format!("T{}: {} used {} (+{} HP)!", turn, atk.name, mv.name, h);
                } else if !mv.stat_changes.is_empty() {
                    let tgt = if mv.target_self == p1_atk { &mut f1 } else { &mut f2 };
                    for (sn, d) in &mv.stat_changes {
                        let idx = match sn.as_str() { "attack" => Some(0), "defense" => Some(1), "special-attack" => Some(2), "special-defense" => Some(3), "speed" => Some(4), _ => None };
                        if let Some(i) = idx { tgt.stages[i] = (tgt.stages[i] + d).clamp(-6, 6); }
                    }
                    msg = format!("T{}: {} used {} (stats shifted)!", turn, if p1_atk { &f1.name } else { &f2.name }, mv.name);
                } else {
                    let def = if p1_atk { &mut f2 } else { &mut f1 };
                    if def.status == VsStatus::None {
                        match mv.ailment.as_str() {
                            "burn" => { def.status = VsStatus::Burn; msg = format!("T{}: {} burned {}!", turn, if p1_atk { &f1.name } else { &f2.name }, def.name); }
                            "paralysis" => { def.status = VsStatus::Paralyze; msg = format!("T{}: {} paralyzed {}!", turn, if p1_atk { &f1.name } else { &f2.name }, def.name); }
                            "sleep" => { def.status = VsStatus::Sleep(((r % 3) + 1) as u8); msg = format!("T{}: {} put {} to sleep!", turn, if p1_atk { &f1.name } else { &f2.name }, def.name); }
                            "poison" => { def.status = VsStatus::Poison(1); msg = format!("T{}: {} poisoned {}!", turn, if p1_atk { &f1.name } else { &f2.name }, def.name); }
                            _ => {}
                        }
                    }
                }
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: true,
                    dmg: 0, hp1_after: f1.hp, hp2_after: f2.hp, st1: f1.status, st2: f2.status,
                    log_text: msg, col: if p1_atk { f1.color } else { f2.color },
                });
                continue;
            }

            let crit = r % 16 == 0;
            let roll = 0.85 + ((r % 16) as f32 * 0.01);
            let (mut dmg, eff, ab) = if p1_atk { calc_dmg(&mv, &f1, &f2, crit, roll) } else { calc_dmg(&mv, &f2, &f1, crit, roll) };

            if let Some(ab_name) = ab {
                let def = if p1_atk { &mut f2 } else { &mut f1 };
                if ab_name == "Flash Fire" { def.flash_fire = true; }
                else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
                let msg = format!("T{}: {}'s {} blocked {}!", turn, def.name, ab_name, mv.name);
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: false,
                    dmg: 0, hp1_after: f1.hp, hp2_after: f2.hp, st1: f1.status, st2: f2.status,
                    log_text: msg, col: (110, 235, 255),
                });
                continue;
            }

            let mut sturdy_note = "";
            {
                let def = if p1_atk { &mut f2 } else { &mut f1 };
                if dmg >= def.hp && def.hp == def.max_hp && ability_is(def, "sturdy") {
                    dmg = def.hp - 1;
                    sturdy_note = " [Sturdy!]";
                }
                def.hp = (def.hp - dmg).max(0);
            }
            if mv.drain > 0 && dmg > 0 {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                atk.hp = (atk.hp + (dmg * mv.drain / 100).max(1)).min(atk.max_hp);
            } else if mv.drain < 0 && dmg > 0 {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                atk.hp = (atk.hp - (dmg * (-mv.drain) / 100).max(1)).max(0);
            }

            let tag = if eff >= 3.9 { " [4x]" } else if eff >= 1.9 { " [2x]" } else if eff == 0.0 { " [0x]" } else if eff <= 0.51 { " [0.5x]" } else { "" };
            let ctag = if crit { " CRIT!" } else { "" };
            let (an, dn, dhp, dmax, col) = if p1_atk { (&f1.name, &f2.name, f2.hp, f2.max_hp, f1.color) } else { (&f2.name, &f1.name, f1.hp, f1.max_hp, f2.color) };
            let msg = format!("T{}: {} used {} ({}) -> -{} HP{}{}{} ({}: {}/{})", turn, an, mv.name, mv.mtype, dmg, ctag, tag, sturdy_note, dn, dhp, dmax);

            steps.push(VsStep {
                turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype, is_status: false,
                dmg, hp1_after: f1.hp, hp2_after: f2.hp, st1: f1.status, st2: f2.status,
                log_text: msg, col,
            });
        }

        // End-of-turn Burn / Poison
        for f in [&mut f1, &mut f2] {
            if f.hp == 0 { continue; }
            match f.status {
                VsStatus::Burn => f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0),
                VsStatus::Poison(n) => {
                    f.hp = (f.hp - (f.max_hp * n as i32 / 16).max(1)).max(0);
                    f.status = VsStatus::Poison(n.saturating_add(1).min(6));
                }
                _ => {}
            }
        }
    }

    let winner = if f1.hp > 0 && f2.hp == 0 {
        f1.name.clone()
    } else if f2.hp > 0 && f1.hp == 0 {
        f2.name.clone()
    } else if (f1.hp as f32 / f1.max_hp as f32) > (f2.hp as f32 / f2.max_hp as f32) {
        f1.name.clone()
    } else if (f2.hp as f32 / f2.max_hp as f32) > (f1.hp as f32 / f1.max_hp as f32) {
        f2.name.clone()
    } else {
        "DRAW".to_string()
    };

    (steps, f1.hp, f2.hp, winner)
}

fn fx_projectile(mtype: &str, p1_atk: bool, step: usize, w: usize) -> String {
    let sym = match mtype.to_lowercase().as_str() {
        "fire" => "▲▲***▲▲",
        "water" => "≈≈~~~≈≈",
        "electric" => "»/\\/\\/«",
        "grass" => "///****",
        "ice" => "♦♦**♦♦",
        "ghost" | "dark" | "psychic" => "░◎◉◎◉◎░",
        "dragon" | "fairy" => "══★✦★══",
        _ => "»»»✦»»»",
    };
    if step >= 4 {
        return center_str(&format!("✦ ══ {} IMPACT! ══ ✦", mtype.to_uppercase()), w);
    }
    let travel = w.saturating_sub(10);
    let frac = step as f32 / 3.0;
    let pos = if p1_atk { (frac * travel as f32).round() as usize } else { ((1.0 - frac) * travel as f32).round() as usize };
    format!("{}{}", " ".repeat(pos), sym)
}

fn poll_exit_key(ms: u64) -> bool {
    if event::poll(Duration::from_millis(ms)).unwrap_or(false) {
        if let Ok(Event::Key(k)) = event::read() {
            if k.kind == KeyEventKind::Press {
                if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                    return true;
                }
                if matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc) {
                    return true;
                }
            }
        }
    }
    false
}

/// Runs the live animated VS battle for 15 seconds (or indefinitely with --infi).
fn play_animated_vs(d1: &Value, d2: &Value, f1: &VsFighter, f2: &VsFighter, steps: &[VsStep], winner: &str, infinite: bool) {
    let load_frames = |d: &Value| -> Vec<(DynamicImage, u64)> {
        let slug: String = d["name"].as_str().unwrap_or("").to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        let g5_api = d["animated_sprite"].as_str().unwrap_or("");
        let g5_sd = format!("https://play.pokemonshowdown.com/sprites/gen5ani/{}.gif", slug);
        let art = d["hd_artwork"].as_str().unwrap_or("");
        let norm = d["normal_sprite"].as_str().unwrap_or("");
        fetch_bytes(g5_api)
            .or_else(|| fetch_bytes(&g5_sd))
            .or_else(|| fetch_bytes(art))
            .or_else(|| fetch_bytes(norm))
            .map(|b| decode_gif_hq(&b, 20))
            .unwrap_or_default()
    };

    let (raw1, raw2) = thread::scope(|s| {
        let h1 = s.spawn(|| load_frames(d1));
        let h2 = s.spawn(|| load_frames(d2));
        (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
    });

    let _guard = VsScreenGuard;
    let _ = enable_raw_mode();
    let mut out = io::stdout();
    let _ = write!(out, "\x1b[?1049h\x1b[?25l\x1b[2J");
    let _ = out.flush();

    let start = Instant::now();
    let limit = Duration::from_secs(15);
    let mut cache_dims = (0usize, 0usize);
    let mut sp1_frames: Vec<(usize, Vec<String>)> = vec![];
    let mut sp2_frames: Vec<(usize, Vec<String>)> = vec![];
    let mut tick = 0usize;

    let gold = (255, 215, 70);
    let vs_mini = ["█ █ ███", " █  ▀▀█", " █  ▀▀▀"];

    'outer: loop {
        if !infinite && start.elapsed() >= limit { break; }
        let (mut hp1, mut hp2) = (f1.max_hp, f2.max_hp);
        let (mut st1, mut st2) = (VsStatus::None, VsStatus::None);

        for st in steps {
            if !infinite && start.elapsed() >= limit { break 'outer; }

            for phase in 0..7usize {
                if !infinite && start.elapsed() >= limit { break 'outer; }
                let (tw, th) = terminal_size::terminal_size()
                    .map(|(terminal_size::Width(w), terminal_size::Height(h))| (w as usize, h as usize))
                    .unwrap_or((80, 26));
                let box_w = tw.saturating_sub(3).clamp(32, 92);
                let inner = box_w - 2;
                let cw = inner - 2;
                let max_sp_rows = th.saturating_sub(14).clamp(5, 13);
                let sp_w = ((cw.saturating_sub(12)) / 2).clamp(10, 26) as u32;

                if cache_dims != (tw, th) {
                    cache_dims = (tw, th);
                    let bake = |raw: &[(DynamicImage, u64)]| -> Vec<(usize, Vec<String>)> {
                        if raw.is_empty() { return vec![(8, vec!["[Sprite]".into()])]; }
                        let (rw, rh) = raw[0].0.dimensions();
                        let scale = (sp_w as f32 / rw.max(1) as f32).min((max_sp_rows * 2) as f32 / rh.max(1) as f32).min(1.0);
                        let fw = ((rw as f32 * scale).round() as u32).clamp(2, sp_w);
                        let fh = ((rh as f32 * scale).round() as u32).clamp(2, (max_sp_rows * 2) as u32);
                        raw.iter().map(|(im, _)| render_image_halfblock(&resize_hq(im, fw, fh), false)).collect()
                    };
                    sp1_frames = bake(&raw1);
                    sp2_frames = bake(&raw2);
                }

                if phase == 5 {
                    hp1 = st.hp1_after;
                    hp2 = st.hp2_after;
                    st1 = st.st1;
                    st2 = st.st2;
                }

                let bv = "│".truecolor(gold.0, gold.1, gold.2).to_string();
                let time_lbl = if infinite {
                    "ANIMATED VS [INFINITE | Q/Ctrl+C]".to_string()
                } else {
                    let rem = limit.saturating_sub(start.elapsed()).as_secs();
                    format!("ANIMATED VS [{}s LEFT | Q/Ctrl+C]", rem)
                };

                let mut buf = String::with_capacity(8192);
                buf.push_str("\x1b[H");
                buf.push_str(&format!(" {}\x1b[K\r\n", format!("╭{}╮", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2)));
                buf.push_str(&format!(" {} {} {}\x1b[K\r\n", bv, center_str(&time_lbl, cw).truecolor(gold.0, gold.1, gold.2).bold(), bv));
                buf.push_str(&format!(" {}\x1b[K\r\n", format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2)));

                let hp_w = if cw >= 46 { 12 } else { 7 };
                let p1_hdr = format!("{} {} {}/{}", pad_right(&format!("{}{}", f1.name, st1.tag()), 13), hp_bar(hp1, f1.max_hp, hp_w), hp1, f1.max_hp);
                let p2_hdr = format!("{} {} {}/{}", pad_right(&format!("{}{}", f2.name, st2.tag()), 13), hp_bar(hp2, f2.max_hp, hp_w), hp2, f2.max_hp);
                let p1_plain = 14 + hp_w + 3 + format!("{}/{}", hp1, f1.max_hp).len();
                let p2_plain = 14 + hp_w + 3 + format!("{}/{}", hp2, f2.max_hp).len();
                buf.push_str(&format!(" {} {}{} {}\x1b[K\r\n", bv, p1_hdr, " ".repeat(cw.saturating_sub(p1_plain)), bv));
                buf.push_str(&format!(" {} {}{} {}\x1b[K\r\n", bv, p2_hdr, " ".repeat(cw.saturating_sub(p2_plain)), bv));

                let (w1, l1) = &sp1_frames[tick % sp1_frames.len()];
                let (w2, l2) = &sp2_frames[(tick + 1) % sp2_frames.len()];
                let arena_h = l1.len().max(l2.len()).max(5).min(max_sp_rows);
                let hide1 = !st.p1_attacks && st.dmg > 0 && phase == 5;
                let hide2 = st.p1_attacks && st.dmg > 0 && phase == 5;
                let sh1 = if st.p1_attacks && (phase == 1 || phase == 2) { 2usize } else { 0 };
                let sh2 = if !st.p1_attacks && (phase == 1 || phase == 2) { 2usize } else { 0 };

                let vs_w = 7usize;
                let avail = cw.saturating_sub(*w1 + *w2 + vs_w);
                let left_m = (avail / 4 + sh1).min(avail);
                let right_m = (avail / 4 + sh2).min(avail.saturating_sub(left_m));
                let mid_tot = avail.saturating_sub(left_m + right_m);
                let m1 = mid_tot / 2;
                let m2 = mid_tot - m1;
                let vs_top = arena_h.saturating_sub(vs_mini.len()) / 2;

                for r in 0..arena_h {
                    let t1 = arena_h.saturating_sub(l1.len());
                    let t2 = arena_h.saturating_sub(l2.len());
                    let s1 = if hide1 || r < t1 { " ".repeat(*w1) } else { l1[r - t1].clone() };
                    let s2 = if hide2 || r < t2 { " ".repeat(*w2) } else { l2[r - t2].clone() };
                    let mid = if r >= vs_top && r < vs_top + vs_mini.len() {
                        vs_mini[r - vs_top].truecolor(gold.0, gold.1, gold.2).bold().to_string()
                    } else {
                        " ".repeat(vs_w)
                    };
                    buf.push_str(&format!(
                        " {} {}{}{}{}{}{}{} {}\x1b[K\r\n",
                        bv, " ".repeat(left_m), s1, " ".repeat(m1), mid, " ".repeat(m2), s2, " ".repeat(right_m), bv
                    ));
                }

                let fx = if phase < 5 {
                    fx_projectile(&st.move_type, st.p1_attacks, phase, cw)
                } else if st.dmg > 0 {
                    center_str(&format!("✖  -{} HP!  ✖", st.dmg), cw)
                } else {
                    center_str("✦ EFFECT ✦", cw)
                };
                let fx_c = if phase >= 5 && st.dmg > 0 { (255, 95, 95) } else { type_rgb(&st.move_type) };
                buf.push_str(&format!(" {} {} {}\x1b[K\r\n", bv, pad_right(&fx, cw).truecolor(fx_c.0, fx_c.1, fx_c.2).bold(), bv));
                buf.push_str(&format!(" {}\x1b[K\r\n", format!("├{}┤", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2)));

                for line in wrap_text(&st.log_text, cw).into_iter().take(2) {
                    buf.push_str(&format!(" {} {} {}\x1b[K\r\n", bv, pad_right(&line, cw).truecolor(st.col.0, st.col.1, st.col.2).bold(), bv));
                }
                buf.push_str(&format!(" {}\x1b[K\r\n\x1b[J", format!("╰{}╯", "─".repeat(inner)).truecolor(gold.0, gold.1, gold.2)));

                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
                tick = tick.wrapping_add(1);

                if poll_exit_key(105) { break 'outer; }
            }
        }

        // Victory celebration frames before next loop or 15s end
        let win_txt = format!("★ WINNER: {} ({} turns) ★", winner, steps.last().map(|s| s.turn).unwrap_or(1));
        for v in 0..10 {
            if !infinite && start.elapsed() >= limit { break 'outer; }
            let (tw, _) = terminal_size::terminal_size().map(|(terminal_size::Width(w), terminal_size::Height(h))| (w as usize, h as usize)).unwrap_or((80, 26));
            let cw = tw.saturating_sub(7).clamp(28, 88);
            let col = if v % 2 == 0 { gold } else { (90, 235, 115) };
            let _ = write!(out, "\x1b[H\r\n\r\n  {}\r\n\r\n  {}\x1b[J",
                center_str("★ ✦ * CHAMPION VICTORY * ✦ ★", cw).truecolor(col.0, col.1, col.2).bold(),
                center_str(&win_txt, cw).truecolor(240, 245, 255).bold()
            );
            let _ = out.flush();
            if poll_exit_key(180) { break 'outer; }
        }
    }
}

fn short_stat(s: &str) -> &'static str {
    match s.to_lowercase().as_str() {
        "hp" => "HP", "attack" => "ATK", "defense" => "DEF",
        "sp. atk" => "SP.ATK", "sp. def" => "SP.DEF", "speed" => "SPEED", _ => "STAT",
    }
}

fn print_wrapped_row(text: &str, col: Rgb, is_bold: bool, cw: usize, gold: Rgb) {
    let bv = "│".truecolor(gold.0, gold.1, gold.2);
    for line in wrap_text(text, cw) {
        let p = pad_right(&line, cw);
        let s = if is_bold { p.truecolor(col.0, col.1, col.2).bold() } else { p.truecolor(col.0, col.1, col.2) };
        println!("  {} {} {}", bv, s, bv);
    }
}

pub fn run_vs_mode(p1_name: &str, p2_name: &str, play_audio: bool, animate: bool, infinite: bool) {
    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.yellow} Preparing full-capability VS arena...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));

    let (d1, d2) = thread::scope(|s| {
        let h1 = s.spawn(|| fetch_pokemon(p1_name, false));
        let h2 = s.spawn(|| fetch_pokemon(p2_name, false));
        (h1.join().ok().flatten(), h2.join().ok().flatten())
    });

    let (Some(d1), Some(d2)) = (d1, d2) else {
        pb.finish_and_clear();
        eprintln!("  {}", "Could not load one or both Pokemon for VS mode.".red().bold());
        return;
    };

    let (f1, f2) = thread::scope(|s| {
        let h1 = s.spawn(|| build_vs_fighter(&d1));
        let h2 = s.spawn(|| build_vs_fighter(&d2));
        (h1.join().unwrap(), h2.join().unwrap())
    });
    let (steps, end_hp1, end_hp2, winner) = simulate_full_battle(f1.clone(), f2.clone());
    pb.finish_and_clear();

    let audio_h = if play_audio {
        spawn_play_cry(d1["id"].as_i64().unwrap_or(0), f1.name.clone(), d1["cry_url"].as_str().unwrap_or("").to_string())
    } else { None };

    if animate || infinite {
        play_animated_vs(&d1, &d2, &f1, &f2, &steps, &winner, infinite);
        if let Some(h) = audio_h { let _ = h.join(); }
        return;
    }

    let tw = term_width();
    let inner_w = tw.saturating_sub(5).clamp(30, 88);
    let cw = inner_w - 2;
    let gold = (255, 215, 70);
    let bv = "│".truecolor(gold.0, gold.1, gold.2);

    let title = format!("FULL-POWER VS ARENA: {} ({}) VS {} ({})", f1.name, f1.types.join("/"), f2.name, f2.types.join("/"));
    println!();
    for line in wrap_text(&title, inner_w + 2) {
        println!("  {}", center_str(&line, inner_w + 2).truecolor(gold.0, gold.1, gold.2).bold());
    }
    println!();

    // Highest-quality artwork sprites with stylized VS emblem between them
    let sp_max = if tw >= 76 { ((tw.saturating_sub(24)) / 2).clamp(20, 38) as u32 } else { (tw.saturating_sub(6) as u32).clamp(24, 48) };
    let (sp1, sp2) = thread::scope(|s| {
        let u1 = d1["hd_artwork"].as_str().filter(|x| !x.is_empty()).or_else(|| d1["normal_sprite"].as_str()).unwrap_or("").to_string();
        let u2 = d2["hd_artwork"].as_str().filter(|x| !x.is_empty()).or_else(|| d2["normal_sprite"].as_str()).unwrap_or("").to_string();
        let h1 = s.spawn(move || fetch_bytes(&u1).map(|b| render_sprite_lines(&b, sp_max, false)).unwrap_or((10, vec![])));
        let h2 = s.spawn(move || fetch_bytes(&u2).map(|b| render_sprite_lines(&b, sp_max, false)).unwrap_or((10, vec![])));
        (h1.join().unwrap(), h2.join().unwrap())
    });
    print_vs_sprites(&format!("[P1] {}", f1.name), sp1.0, &sp1.1, f1.color, &format!("[P2] {}", f2.name), sp2.0, &sp2.1, f2.color);

    let s1: Vec<(String, i32)> = d1["stats"].as_array().unwrap().iter().map(|s| (s[0].as_str().unwrap().into(), s[1].as_i64().unwrap() as i32)).collect();
    let s2: Vec<(String, i32)> = d2["stats"].as_array().unwrap().iter().map(|s| (s[0].as_str().unwrap().into(), s[1].as_i64().unwrap() as i32)).collect();

    println!("  {}", format!("╭{}╮", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2));
    if cw >= 66 {
        let sw = (cw - 6) / 2;
        println!(
            "  {} {}{}{} {}",
            bv,
            pad_right(&format!("{} ({})", f1.name, detect_archetype(&s1)), sw).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(),
            center_str("VS", cw - sw * 2).truecolor(gold.0, gold.1, gold.2).bold(),
            pad_left(&format!("{} ({})", f2.name, detect_archetype(&s2)), sw).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(),
            bv
        );
    } else {
        let sw = (cw - 4) / 2;
        println!(
            "  {} {}{}{} {}",
            bv,
            pad_right(&f1.name, sw).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(),
            center_str("VS", cw - sw * 2).truecolor(gold.0, gold.1, gold.2).bold(),
            pad_left(&f2.name, sw).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(),
            bv
        );
    }
    println!("  {}", format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2));

    let (mut bst1, mut bst2, mut w1, mut w2) = (0, 0, 0, 0);
    for i in 0..s1.len().min(s2.len()) {
        let (v1, v2) = (s1[i].1, s2[i].1);
        bst1 += v1; bst2 += v2;
        if v1 > v2 { w1 += 1; } else if v2 > v1 { w2 += 1; }
        let lbl = short_stat(&s1[i].0);
        if cw >= 44 {
            let bw = ((cw - 20) / 2).clamp(4, 14);
            let ex = cw.saturating_sub(20 + bw * 2);
            let c1f = ((v1 as f32 / 255.0) * bw as f32).round().min(bw as f32) as usize;
            let c2f = ((v2 as f32 / 255.0) * bw as f32).round().min(bw as f32) as usize;
            let b1 = format!("{}{}", "█".repeat(c1f).truecolor(f1.color.0, f1.color.1, f1.color.2), "░".repeat(bw - c1f).truecolor(55, 55, 65));
            let b2 = format!("{}{}", "█".repeat(c2f).truecolor(f2.color.0, f2.color.1, f2.color.2), "░".repeat(bw - c2f).truecolor(55, 55, 65));
            println!(
                "  {} {} {:>3} {} vs {} {:<3}{} {}",
                bv, pad_right(lbl, 7).bold(), v1, b1, b2, v2, " ".repeat(ex), bv
            );
        } else {
            let d = if v1 > v2 { format!("P1 +{}", v1 - v2) } else if v2 > v1 { format!("P2 +{}", v2 - v1) } else { "TIE".into() };
            println!("  {} {} {:>3} vs {:<3} {} {}", bv, pad_right(lbl, 7).bold(), v1, v2, pad_right(&d, cw.saturating_sub(19)), bv);
        }
    }

    println!("  {}", format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2));
    print_wrapped_row(&format!("BST: {} ({}) vs {} ({}) | Stats: {}-{} | Abilities: {} vs {}", f1.name, bst1, f2.name, bst2, w1, w2, f1.ability, f2.ability), (255, 235, 140), true, cw, gold);
    println!("  {}", format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2));

    for st in &steps {
        print_wrapped_row(&st.log_text, st.col, false, cw, gold);
    }

    let pct1 = ((end_hp1 as f32 / f1.max_hp as f32) * 100.0).round() as i32;
    let pct2 = ((end_hp2 as f32 / f2.max_hp as f32) * 100.0).round() as i32;
    println!("  {}", format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2));
    let hp_w = cw.saturating_sub(18).clamp(6, 22);
    let pad_e = cw.saturating_sub(18 + hp_w);
    println!("  {} {} {} {:>3}%{} {}", bv, pad_right(&f1.name, 10).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(), hp_bar(end_hp1, f1.max_hp, hp_w), pct1, " ".repeat(pad_e), bv);
    println!("  {} {} {} {:>3}%{} {}", bv, pad_right(&f2.name, 10).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(), hp_bar(end_hp2, f2.max_hp, hp_w), pct2, " ".repeat(pad_e), bv);

    let total_turns = steps.last().map(|s| s.turn).unwrap_or(1);
    print_wrapped_row(&format!("WINNER: {} (KO in {} turns | Tip: add --animate or --infi to watch live!)", winner, total_turns), gold, true, cw, gold);
    println!("  {}\n", format!("╰{}╯", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2));

    if let Some(h) = audio_h { let _ = h.join(); }
}
