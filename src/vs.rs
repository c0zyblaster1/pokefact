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

use crate::audio::{auto_select_track, play_sfx, play_victory_fanfare, BgmPlayer, SfxKind};
use crate::battle::{build_optimal_movepool, BattleMove};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_opaque, fetch_animated_form_frames, fetch_cached_bytes,
    fit_quadrant_box, fit_visual_box, render_image_quadrant, render_vs_hd_artwork,
    render_vs_pixel_artwork, resize_pixel_crisp, scale_pixel_art_for_gfx, tint_image, vs_emblem,
    SpriteTint,
};
use crate::{
    center_str, defensive_multipliers, detect_archetype, fetch_pokemon, get_stat, hp_bar,
    pad_left, pad_right, rand_seed, spawn_play_cry, term_dims, type_rgb, wrap_text, Rgb,
};

#[derive(Clone, Copy, PartialEq)]
enum VsStatus {
    None,
    Burn,
    Paralyze,
    Sleep(u8),
    Poison(u8),
    Frostbite,
}

impl VsStatus {
    fn tag(self) -> &'static str {
        match self {
            VsStatus::None => "",
            VsStatus::Burn => " [BRN]",
            VsStatus::Paralyze => " [PAR]",
            VsStatus::Sleep(_) => " [SLP]",
            VsStatus::Poison(_) => " [TOX]",
            VsStatus::Frostbite => " [FRZ]",
        }
    }
}

fn state_tint(st: VsStatus, tera: bool) -> SpriteTint {
    match st {
        VsStatus::Burn => SpriteTint::Burn,
        VsStatus::Poison(_) => SpriteTint::Poison,
        VsStatus::Frostbite => SpriteTint::Frostbite,
        VsStatus::Paralyze => SpriteTint::Paralyze,
        _ => {
            if tera {
                SpriteTint::Tera
            } else {
                SpriteTint::None
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Weather {
    None,
    Sun(u8),
    Rain(u8),
    Sand(u8),
    Snow(u8),
}

impl Weather {
    fn tag(self) -> String {
        match self {
            Weather::None => "CLEAR".into(),
            Weather::Sun(t) => format!("SUN({})", t),
            Weather::Rain(t) => format!("RAIN({})", t),
            Weather::Sand(t) => format!("SAND({})", t),
            Weather::Snow(t) => format!("SNOW({})", t),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Terrain {
    None,
    Electric(u8),
    Grassy(u8),
    Psychic(u8),
    Misty(u8),
}

impl Terrain {
    fn tag(self) -> String {
        match self {
            Terrain::None => "NONE".into(),
            Terrain::Electric(t) => format!("ELEC({})", t),
            Terrain::Grassy(t) => format!("GRAS({})", t),
            Terrain::Psychic(t) => format!("PSYC({})", t),
            Terrain::Misty(t) => format!("MIST({})", t),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq)]
enum CompItem {
    None,
    ChoiceBand,
    ChoiceSpecs,
    ChoiceScarf,
    LifeOrb,
    Leftovers,
    AssaultVest,
    FocusSash,
    HeavyDutyBoots,
    RockyHelmet,
    AirBalloon,
    SitrusBerry,
    ExpertBelt,
    WeaknessPolicy,
}

impl CompItem {
    fn tag(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::ChoiceBand => "Choice Band",
            Self::ChoiceSpecs => "Choice Specs",
            Self::ChoiceScarf => "Choice Scarf",
            Self::LifeOrb => "Life Orb",
            Self::Leftovers => "Leftovers",
            Self::AssaultVest => "Assault Vest",
            Self::FocusSash => "Focus Sash",
            Self::HeavyDutyBoots => "Heavy-Duty Boots",
            Self::RockyHelmet => "Rocky Helmet",
            Self::AirBalloon => "Air Balloon",
            Self::SitrusBerry => "Sitrus Berry",
            Self::ExpertBelt => "Expert Belt",
            Self::WeaknessPolicy => "Weakness Policy",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct SideField {
    stealth_rock: bool,
    spikes: u8,
    toxic_spikes: u8,
    sticky_web: bool,
    reflect: u8,
    light_screen: u8,
    aurora_veil: u8,
    tailwind: u8,
}

impl SideField {
    fn summary(self) -> String {
        let mut p = Vec::new();
        if self.stealth_rock {
            p.push("SR".into());
        }
        if self.spikes > 0 {
            p.push(format!("SPKx{}", self.spikes));
        }
        if self.toxic_spikes > 0 {
            p.push(format!("TSPx{}", self.toxic_spikes));
        }
        if self.sticky_web {
            p.push("WEB".into());
        }
        if self.reflect > 0 {
            p.push(format!("REF({})", self.reflect));
        }
        if self.light_screen > 0 {
            p.push(format!("LS({})", self.light_screen));
        }
        if self.aurora_veil > 0 {
            p.push(format!("VEIL({})", self.aurora_veil));
        }
        if self.tailwind > 0 {
            p.push(format!("TW({})", self.tailwind));
        }
        if p.is_empty() {
            "Clean".into()
        } else {
            p.join(" ")
        }
    }

    fn tick(&mut self) {
        self.reflect = self.reflect.saturating_sub(1);
        self.light_screen = self.light_screen.saturating_sub(1);
        self.aurora_veil = self.aurora_veil.saturating_sub(1);
        self.tailwind = self.tailwind.saturating_sub(1);
    }

    fn clear_hazards(&mut self) -> bool {
        let had = self.stealth_rock || self.spikes > 0 || self.toxic_spikes > 0 || self.sticky_web;
        self.stealth_rock = false;
        self.spikes = 0;
        self.toxic_spikes = 0;
        self.sticky_web = false;
        had
    }
}

#[derive(Clone, Copy)]
struct FieldState {
    weather: Weather,
    terrain: Terrain,
    trick_room: u8,
    p1: SideField,
    p2: SideField,
}

impl Default for FieldState {
    fn default() -> Self {
        Self {
            weather: Weather::None,
            terrain: Terrain::None,
            trick_room: 0,
            p1: SideField::default(),
            p2: SideField::default(),
        }
    }
}

impl FieldState {
    fn tick(&mut self) {
        self.weather = match self.weather {
            Weather::Sun(n) if n > 1 => Weather::Sun(n - 1),
            Weather::Rain(n) if n > 1 => Weather::Rain(n - 1),
            Weather::Sand(n) if n > 1 => Weather::Sand(n - 1),
            Weather::Snow(n) if n > 1 => Weather::Snow(n - 1),
            _ => Weather::None,
        };
        self.terrain = match self.terrain {
            Terrain::Electric(n) if n > 1 => Terrain::Electric(n - 1),
            Terrain::Grassy(n) if n > 1 => Terrain::Grassy(n - 1),
            Terrain::Psychic(n) if n > 1 => Terrain::Psychic(n - 1),
            Terrain::Misty(n) if n > 1 => Terrain::Misty(n - 1),
            _ => Terrain::None,
        };
        self.trick_room = self.trick_room.saturating_sub(1);
        self.p1.tick();
        self.p2.tick();
    }
}

#[derive(Clone)]
struct VsFighter {
    name: String,
    height_m: f32,
    types: Vec<String>,
    tera_type: String,
    terastallized: bool,
    ability: String,
    nature: &'static str,
    ev_tag: &'static str,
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
    item: CompItem,
    flash_fire: bool,
    leech_seeded: bool,
    protected: bool,
    choice_lock: Option<String>,
    outrage_lock: Option<(usize, u8)>,
    confused: u8,
    moves: Vec<BattleMove>,
}

impl VsFighter {
    fn active_types(&self) -> Vec<String> {
        if self.terastallized {
            vec![self.tera_type.clone()]
        } else {
            self.types.clone()
        }
    }

    fn is_grounded(&self) -> bool {
        let cur = self.active_types();
        !cur.iter().any(|t| t.eq_ignore_ascii_case("Flying"))
            && !ability_is(self, "levitate")
            && self.item != CompItem::AirBalloon
    }
}

#[derive(Clone)]
struct VsStep {
    turn: u32,
    p1_attacks: bool,
    move_name: String,
    move_type: String,
    is_status: bool,
    is_tera: bool,
    crit: bool,
    eff: f32,
    dmg: i32,
    hp1_before: i32,
    hp2_before: i32,
    hp1_after: i32,
    hp2_after: i32,
    st1: VsStatus,
    st2: VsStatus,
    it1: CompItem,
    it2: CompItem,
    stg1: [i32; 5],
    stg2: [i32; 5],
    tera1: bool,
    tera2: bool,
    field: FieldState,
    log_text: String,
    col: Rgb,
}

#[derive(Clone, Default)]
struct VsAnalytics {
    p1_dmg: i32,
    p2_dmg: i32,
    p1_crits: u32,
    p2_crits: u32,
    p1_se: u32,
    p2_se: u32,
    p1_tera: bool,
    p2_tera: bool,
    biggest_hit_dmg: i32,
    biggest_hit_by: String,
    biggest_hit_move: String,
    ko_move: String,
    hp_timeline: Vec<(u8, u8)>,
}

enum PaneRow {
    Sep,
    Text(String),
}

enum CelebAction {
    Replay,
    Inspect,
    Quit,
}

struct VsScreenGuard {
    used_stty: bool,
}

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

impl Drop for VsScreenGuard {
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

fn stage_mult(s: i32) -> f32 {
    let c = s.clamp(-6, 6);
    if c >= 0 {
        (2.0 + c as f32) / 2.0
    } else {
        2.0 / (2.0 - c as f32)
    }
}

fn format_stages(stages: &[i32; 5]) -> String {
    let labels = ["ATK", "DEF", "SPA", "SPD", "SPE"];
    let mut parts = Vec::new();
    for (i, &s) in stages.iter().enumerate() {
        if s > 0 {
            parts.push(format!("{}+{}", labels[i], s));
        } else if s < 0 {
            parts.push(format!("{}{}", labels[i], s));
        }
    }
    parts.join(" ")
}

fn ability_is(f: &VsFighter, key: &str) -> bool {
    f.ability.to_lowercase().contains(key)
}

fn eff_speed(f: &VsFighter, side: SideField, field: FieldState) -> i32 {
    let mut sp = (f.spe as f32) * stage_mult(f.stages[4]);
    if f.status == VsStatus::Paralyze {
        sp *= 0.5;
    }
    if f.item == CompItem::ChoiceScarf {
        sp *= 1.5;
    }
    if side.tailwind > 0 {
        sp *= 2.0;
    }
    if matches!(field.weather, Weather::Sun(_)) && ability_is(f, "chlorophyll") {
        sp *= 2.0;
    }
    if matches!(field.weather, Weather::Rain(_)) && ability_is(f, "swift swim") {
        sp *= 2.0;
    }
    if matches!(field.weather, Weather::Sand(_)) && ability_is(f, "sand rush") {
        sp *= 2.0;
    }
    if matches!(field.weather, Weather::Snow(_)) && ability_is(f, "slush rush") {
        sp *= 2.0;
    }
    if matches!(field.terrain, Terrain::Electric(_)) && ability_is(f, "surge surfer") {
        sp *= 2.0;
    }
    sp.round().max(1.0) as i32
}

fn auto_build_profile(
    types: &[String],
    hp_b: i32,
    atk_b: i32,
    def_b: i32,
    spa_b: i32,
    spd_b: i32,
    spe_b: i32,
) -> (&'static str, &'static str, CompItem, [f32; 5]) {
    let bulk = hp_b + def_b + spd_b;
    let rock_weak = defensive_multipliers(types).get("Rock").copied().unwrap_or(1.0) >= 1.9;
    let (nature, ev_tag, mults) = if spe_b >= 95 && atk_b >= spa_b {
        ("Jolly (+Spe -SpA)", "252 Atk / 252 Spe", [1.0, 1.0, 0.9, 1.0, 1.1])
    } else if spe_b >= 95 && spa_b > atk_b {
        ("Timid (+Spe -Atk)", "252 SpA / 252 Spe", [0.9, 1.0, 1.0, 1.0, 1.1])
    } else if atk_b >= spa_b && atk_b >= 95 {
        ("Adamant (+Atk -SpA)", "252 HP / 252 Atk", [1.1, 1.0, 0.9, 1.0, 1.0])
    } else if spa_b > atk_b && spa_b >= 95 {
        ("Modest (+SpA -Atk)", "252 HP / 252 SpA", [0.9, 1.0, 1.1, 1.0, 1.0])
    } else if def_b >= spd_b {
        ("Bold (+Def -Atk)", "252 HP / 252 Def", [0.9, 1.1, 1.0, 1.0, 1.0])
    } else {
        ("Calm (+SpD -Atk)", "252 HP / 252 SpD", [0.9, 1.0, 1.0, 1.1, 1.0])
    };
    let item = if rock_weak && bulk >= 235 {
        CompItem::HeavyDutyBoots
    } else if bulk >= 295 {
        CompItem::Leftovers
    } else if def_b >= 115 {
        CompItem::RockyHelmet
    } else if bulk < 215 && spe_b >= 90 {
        CompItem::FocusSash
    } else if spe_b >= 70 && spe_b <= 96 && atk_b.max(spa_b) >= 105 {
        CompItem::ChoiceScarf
    } else if atk_b >= 120 && spa_b < 80 {
        CompItem::ChoiceBand
    } else if spa_b >= 120 && atk_b < 80 {
        CompItem::ChoiceSpecs
    } else if atk_b.max(spa_b) >= 110 {
        CompItem::LifeOrb
    } else if spd_b >= 95 && atk_b.max(spa_b) >= 90 {
        CompItem::AssaultVest
    } else if atk_b.max(spa_b) >= 95 {
        CompItem::ExpertBelt
    } else {
        CompItem::SitrusBerry
    };
    (nature, ev_tag, item, mults)
}

fn build_vs_fighter(data: &Value) -> VsFighter {
    let name = data["name"].as_str().unwrap_or("UNKNOWN").to_string();
    let height_m = data["height"].as_f64().unwrap_or(1.0) as f32;
    let is_gmax = data["is_gmax"].as_bool().unwrap_or(false);
    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let tera_type = types.first().cloned().unwrap_or_else(|| "Normal".into());
    let ability = data["abilities"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .unwrap_or("Inner Focus")
        .replace(" (Hidden)", "");
    let stats: Vec<(String, i32)> = data["stats"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32)))
        .collect();
    let color = type_rgb(types.first().map(|s| s.as_str()).unwrap_or("cyan"));

    let (hp_b, atk_b, def_b, spa_b, spd_b, spe_b) = (
        get_stat(&stats, "HP"),
        get_stat(&stats, "Attack"),
        get_stat(&stats, "Defense"),
        get_stat(&stats, "Sp. Atk"),
        get_stat(&stats, "Sp. Def"),
        get_stat(&stats, "Speed"),
    );
    let (nature, ev_tag, item, nm) = auto_build_profile(&types, hp_b, atk_b, def_b, spa_b, spd_b, spe_b);
    let duel_hp = ((hp_b * 2 + 141) as f32 * 1.42).round() as i32;
    let max_hp = if is_gmax {
        (duel_hp as f32 * 1.30).round() as i32
    } else {
        duel_hp
    };
    let sc = |b: i32, m: f32| -> i32 { (((b * 2 + 52) as f32) * m).round().max(25.0) as i32 };
    let (atk, def, spa, spd, spe) = (
        sc(atk_b, nm[0]),
        sc(def_b, nm[1]),
        sc(spa_b, nm[2]),
        sc(spd_b, nm[3]),
        sc(spe_b, nm[4]),
    );
    let moves = build_optimal_movepool(data, &types, atk, spa, true);

    VsFighter {
        name,
        height_m,
        types,
        tera_type,
        terastallized: false,
        ability,
        nature,
        ev_tag,
        color,
        hp: max_hp,
        max_hp,
        atk,
        def,
        spa,
        spd,
        spe,
        stages: [0; 5],
        status: VsStatus::None,
        item,
        flash_fire: false,
        leech_seeded: false,
        protected: false,
        choice_lock: None,
        outrage_lock: None,
        confused: 0,
        moves,
    }
}

fn calc_dmg(
    mv: &BattleMove,
    atk: &VsFighter,
    def: &VsFighter,
    def_side: SideField,
    field: FieldState,
    crit: bool,
    roll: f32,
) -> (i32, f32, Option<&'static str>) {
    if mv.is_status || mv.power <= 0 {
        return (0, 1.0, None);
    }
    let mold = ability_is(atk, "mold breaker")
        || ability_is(atk, "teravolt")
        || ability_is(atk, "turboblaze");
    if !mold {
        if mv.mtype.eq_ignore_ascii_case("Ground")
            && (ability_is(def, "levitate")
                || ability_is(def, "earth eater")
                || def.item == CompItem::AirBalloon)
        {
            return (
                0,
                0.0,
                Some(if def.item == CompItem::AirBalloon {
                    "Air Balloon"
                } else {
                    "Levitate"
                }),
            );
        }
        if mv.mtype.eq_ignore_ascii_case("Fire")
            && (ability_is(def, "flash fire") || ability_is(def, "well-baked body"))
        {
            return (0, 0.0, Some("Flash Fire"));
        }
        if mv.mtype.eq_ignore_ascii_case("Water")
            && (ability_is(def, "water absorb")
                || ability_is(def, "storm drain")
                || ability_is(def, "dry skin"))
        {
            return (0, 0.0, Some("Water Absorb"));
        }
        if mv.mtype.eq_ignore_ascii_case("Electric")
            && (ability_is(def, "volt absorb")
                || ability_is(def, "lightning rod")
                || ability_is(def, "motor drive"))
        {
            return (0, 0.0, Some("Volt Absorb"));
        }
        if mv.mtype.eq_ignore_ascii_case("Grass") && ability_is(def, "sap sipper") {
            return (0, 0.0, Some("Sap Sipper"));
        }
    }
    if mv.priority > 0 && matches!(field.terrain, Terrain::Psychic(_)) && def.is_grounded() {
        return (0, 0.0, Some("Psychic Terrain"));
    }

    let def_types = def.active_types();
    let mults = defensive_multipliers(&def_types);
    let eff = mults
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype))
        .map(|(_, &m)| m)
        .unwrap_or(1.0);
    if !mold && ability_is(def, "wonder guard") && eff < 1.9 {
        return (0, 0.0, Some("Wonder Guard"));
    }
    if eff == 0.0 {
        return (0, 0.0, None);
    }

    let mut pow = mv.power as f32;
    if ability_is(atk, "technician") && mv.power <= 60 {
        pow *= 1.5;
    }
    if ability_is(atk, "tough claws") && mv.is_physical {
        pow *= 1.3;
    }
    if (ability_is(atk, "huge power") || ability_is(atk, "pure power")) && mv.is_physical {
        pow *= 1.75;
    }
    if atk.flash_fire && mv.mtype.eq_ignore_ascii_case("Fire") {
        pow *= 1.5;
    }
    if atk.hp * 3 <= atk.max_hp
        && ((ability_is(atk, "blaze") && mv.mtype.eq_ignore_ascii_case("Fire"))
            || (ability_is(atk, "torrent") && mv.mtype.eq_ignore_ascii_case("Water"))
            || (ability_is(atk, "overgrow") && mv.mtype.eq_ignore_ascii_case("Grass"))
            || (ability_is(atk, "swarm") && mv.mtype.eq_ignore_ascii_case("Bug")))
    {
        pow *= 1.5;
    }

    let weather_m = match field.weather {
        Weather::Sun(_) if mv.mtype.eq_ignore_ascii_case("Fire") => 1.5,
        Weather::Sun(_) if mv.mtype.eq_ignore_ascii_case("Water") => 0.5,
        Weather::Rain(_) if mv.mtype.eq_ignore_ascii_case("Water") => 1.5,
        Weather::Rain(_) if mv.mtype.eq_ignore_ascii_case("Fire") => 0.5,
        _ => 1.0,
    };
    let terrain_m = match field.terrain {
        Terrain::Electric(_) if atk.is_grounded() && mv.mtype.eq_ignore_ascii_case("Electric") => 1.3,
        Terrain::Grassy(_) if atk.is_grounded() && mv.mtype.eq_ignore_ascii_case("Grass") => 1.3,
        Terrain::Psychic(_) if atk.is_grounded() && mv.mtype.eq_ignore_ascii_case("Psychic") => 1.3,
        Terrain::Misty(_) if def.is_grounded() && mv.mtype.eq_ignore_ascii_case("Dragon") => 0.5,
        _ => 1.0,
    };

    let atk_stage = if ability_is(def, "unaware") {
        0
    } else if mv.is_physical {
        atk.stages[0]
    } else {
        atk.stages[2]
    };
    let def_stage = if ability_is(atk, "unaware") {
        0
    } else if mv.is_physical {
        def.stages[1]
    } else {
        def.stages[3]
    };
    let mut off = (if mv.is_physical { atk.atk } else { atk.spa } as f32)
        * stage_mult(if crit && atk_stage < 0 { 0 } else { atk_stage });
    if mv.is_physical && atk.status == VsStatus::Burn {
        off *= 0.5;
    }
    if !mv.is_physical && atk.status == VsStatus::Frostbite {
        off *= 0.5;
    }
    if mv.is_physical && atk.item == CompItem::ChoiceBand {
        off *= 1.5;
    }
    if !mv.is_physical && atk.item == CompItem::ChoiceSpecs {
        off *= 1.5;
    }

    let mut df = ((if mv.is_physical { def.def } else { def.spd } as f32)
        * stage_mult(if crit && def_stage > 0 { 0 } else { def_stage }))
    .max(1.0);
    if !mv.is_physical && def.item == CompItem::AssaultVest {
        df *= 1.5;
    }
    if matches!(field.weather, Weather::Sand(_))
        && !mv.is_physical
        && def_types.iter().any(|t| t.eq_ignore_ascii_case("Rock"))
    {
        df *= 1.5;
    }
    if matches!(field.weather, Weather::Snow(_))
        && mv.is_physical
        && def_types.iter().any(|t| t.eq_ignore_ascii_case("Ice"))
    {
        df *= 1.5;
    }

    let orig_stab = atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype));
    let tera_stab = atk.terastallized && atk.tera_type.eq_ignore_ascii_case(&mv.mtype);
    let stab = if orig_stab && tera_stab {
        2.0
    } else if orig_stab || tera_stab {
        if ability_is(atk, "adaptability") {
            2.0
        } else {
            1.5
        }
    } else {
        1.0
    };

    let mut item_m = 1.0f32;
    if atk.item == CompItem::LifeOrb {
        item_m *= 1.3;
    }
    if atk.item == CompItem::ExpertBelt && eff >= 1.9 {
        item_m *= 1.2;
    }

    let mut def_m = 1.0f32;
    if !mold
        && def.hp == def.max_hp
        && (ability_is(def, "multiscale") || ability_is(def, "shadow shield"))
    {
        def_m *= 0.5;
    }
    if !mold
        && ability_is(def, "thick fat")
        && (mv.mtype.eq_ignore_ascii_case("Fire") || mv.mtype.eq_ignore_ascii_case("Ice"))
    {
        def_m *= 0.5;
    }
    if !mold
        && (ability_is(def, "filter")
            || ability_is(def, "solid rock")
            || ability_is(def, "prism armor"))
        && eff >= 1.9
    {
        def_m *= 0.75;
    }
    if !crit {
        if def_side.aurora_veil > 0 {
            def_m *= 0.5;
        } else if mv.is_physical && def_side.reflect > 0 {
            def_m *= 0.5;
        } else if !mv.is_physical && def_side.light_screen > 0 {
            def_m *= 0.5;
        }
    }

    let dmg = ((((22.0 * pow * (off / df)) / 50.0) + 2.0)
        * stab
        * eff
        * weather_m
        * terrain_m
        * item_m
        * def_m
        * (if crit { 1.5 } else { 1.0 })
        * roll)
        .round()
        .max(1.0) as i32;
    (dmg, eff, None)
}

fn vs_win_probability(s1: &VsFighter, s2: &VsFighter, field: FieldState) -> u32 {
    if s1.hp <= 0 {
        return 0;
    }
    if s2.hp <= 0 {
        return 100;
    }
    let mut sc1 = (s1.hp as f32 / s1.max_hp.max(1) as f32) * 100.0;
    let mut sc2 = (s2.hp as f32 / s2.max_hp.max(1) as f32) * 100.0;
    let (sp1, sp2) = (eff_speed(s1, field.p1, field), eff_speed(s2, field.p2, field));
    let p1_fast = if field.trick_room > 0 { sp1 < sp2 } else { sp1 > sp2 };
    if p1_fast {
        sc1 += 9.0;
    } else if sp2 != sp1 {
        sc2 += 9.0;
    }
    sc1 += (s1.stages.iter().sum::<i32>() as f32) * 6.0;
    sc2 += (s2.stages.iter().sum::<i32>() as f32) * 6.0;
    let b1 = s1
        .moves
        .iter()
        .filter(|m| !m.is_status)
        .map(|m| calc_dmg(m, s1, s2, field.p2, field, false, 0.92).0 as f32 / s2.max_hp.max(1) as f32 * 28.0)
        .fold(0.0f32, f32::max);
    let b2 = s2
        .moves
        .iter()
        .filter(|m| !m.is_status)
        .map(|m| calc_dmg(m, s2, s1, field.p1, field, false, 0.92).0 as f32 / s1.max_hp.max(1) as f32 * 28.0)
        .fold(0.0f32, f32::max);
    sc1 = (sc1 + b1).max(5.0);
    sc2 = (sc2 + b2).max(5.0);
    ((sc1 / (sc1 + sc2)) * 100.0).round().clamp(5.0, 95.0) as u32
}

fn best_move_index(
    atk: &VsFighter,
    def: &VsFighter,
    atk_side: SideField,
    def_side: SideField,
    field: FieldState,
) -> usize {
    if let Some((locked_i, _)) = atk.outrage_lock {
        return locked_i;
    }
    if let Some(lock) = &atk.choice_lock {
        if let Some(i) = atk.moves.iter().position(|m| &m.name == lock && m.pp > 0) {
            return i;
        }
    }
    let def_threat = def
        .moves
        .iter()
        .filter(|m| !m.is_status && m.pp > 0)
        .map(|m| calc_dmg(m, def, atk, atk_side, field, false, 0.95).0)
        .max()
        .unwrap_or(55);
    let atk_faster = eff_speed(atk, atk_side, field) >= eff_speed(def, def_side, field);
    let (mut best_i, mut best_s) = (0usize, -10_000i32);

    for (i, mv) in atk.moves.iter().enumerate() {
        if mv.pp <= 0 {
            continue;
        }
        if atk.item == CompItem::AssaultVest && mv.is_status {
            continue;
        }
        let mut sc = -40i32;
        let nl = mv.name.to_lowercase();
        if mv.is_status {
            if nl == "stealth rock" && !def_side.stealth_rock { sc = 160; }
            else if nl == "spikes" && def_side.spikes < 3 { sc = 130; }
            else if nl == "sticky web" && !def_side.sticky_web { sc = 145; }
            else if (nl == "reflect" && atk_side.reflect == 0) || (nl == "light screen" && atk_side.light_screen == 0) { sc = 155; }
            else if nl == "tailwind" && atk_side.tailwind == 0 && !atk_faster { sc = 165; }
            else if nl == "leech seed" && !def.leech_seeded && !def.active_types().iter().any(|t| t.eq_ignore_ascii_case("Grass")) { sc = 150; }
            else if mv.healing > 0 && atk.hp * 100 <= atk.max_hp * 52 && (atk.hp + atk.max_hp / 2).min(atk.max_hp) > def_threat { sc = 215; }
            else if mv.target_self && !mv.stat_changes.is_empty() && atk.stages.iter().sum::<i32>() < 3 && atk.hp > (def_threat * 3 / 2) { sc = 170; }
            else if !mv.target_self && def.status == VsStatus::None && def.hp * 100 > def.max_hp * 45 {
                sc = match mv.ailment.as_str() {
                    "sleep" => 175,
                    "burn" if def.atk >= def.spa => 160,
                    "paralysis" if !atk_faster => 155,
                    "poison" => 130,
                    _ => -40,
                };
            }
        } else {
            let (dmg, eff, ab) = calc_dmg(mv, atk, def, def_side, field, false, 0.93);
            if ab.is_some() || eff == 0.0 {
                sc = -5000;
            } else {
                sc = (dmg as f32 * (mv.accuracy as f32 / 100.0)) as i32;
                if dmg >= def.hp {
                    sc += 900 + mv.priority * 200;
                }
                if mv.drain > 0 && atk.hp < atk.max_hp {
                    sc += (dmg * mv.drain / 140).min(55);
                }
                if mv.drain < 0 && dmg < def.hp {
                    sc -= (dmg * (-mv.drain) / 120).min(60);
                }
                if mv.name.eq_ignore_ascii_case("Outrage") && dmg < def.hp {
                    sc -= 28;
                }
                if mv.priority > 0 && !atk_faster && atk.hp <= def_threat {
                    sc += 75;
                }
            }
        }
        if sc > best_s {
            best_s = sc;
            best_i = i;
        }
    }
    best_i
}

fn apply_move_self_drops(f: &mut VsFighter, mv_name: &str) -> &'static str {
    match mv_name.to_lowercase().as_str() {
        "close combat" | "headlong rush" => {
            f.stages[1] = (f.stages[1] - 1).clamp(-6, 6);
            f.stages[3] = (f.stages[3] - 1).clamp(-6, 6);
            " [-1 Def/SpD]"
        }
        "draco meteor" | "overheat" | "leaf storm" | "fleur cannon" => {
            f.stages[2] = (f.stages[2] - 2).clamp(-6, 6);
            " [-2 SpA]"
        }
        "superpower" => {
            f.stages[0] = (f.stages[0] - 1).clamp(-6, 6);
            f.stages[1] = (f.stages[1] - 1).clamp(-6, 6);
            " [-1 Atk/Def]"
        }
        "v-create" => {
            f.stages[1] = (f.stages[1] - 1).clamp(-6, 6);
            f.stages[3] = (f.stages[3] - 1).clamp(-6, 6);
            f.stages[4] = (f.stages[4] - 1).clamp(-6, 6);
            " [-1 Def/SpD/Spe]"
        }
        _ => "",
    }
}

fn simulate_full_battle(
    mut f1: VsFighter,
    mut f2: VsFighter,
) -> (Vec<VsStep>, i32, i32, String, VsAnalytics) {
    let mut field = FieldState::default();
    let mut steps = Vec::new();
    let mut analytics = VsAnalytics::default();
    analytics.hp_timeline.push((100, 100));

    for p1_entry in [true, false] {
        let (aname, ab, acol) = if p1_entry {
            (f1.name.clone(), f1.ability.clone(), f1.color)
        } else {
            (f2.name.clone(), f2.ability.clone(), f2.color)
        };
        let low = ab.to_lowercase();
        let entry_msg = if low.contains("drought") || low.contains("desolate land") {
            field.weather = Weather::Sun(5);
            Some(format!("ENTRY: {}'s {} intensified the sun!", aname, ab))
        } else if low.contains("drizzle") || low.contains("primordial sea") {
            field.weather = Weather::Rain(5);
            Some(format!("ENTRY: {}'s {} summoned heavy rain!", aname, ab))
        } else if low.contains("sand stream") {
            field.weather = Weather::Sand(5);
            Some(format!("ENTRY: {}'s {} whipped up a sandstorm!", aname, ab))
        } else if low.contains("snow warning") {
            field.weather = Weather::Snow(5);
            Some(format!("ENTRY: {}'s {} summoned snow!", aname, ab))
        } else if low.contains("electric surge") || low.contains("hadron engine") {
            field.terrain = Terrain::Electric(5);
            Some(format!("ENTRY: {}'s {} electrified the terrain!", aname, ab))
        } else if low.contains("grassy surge") {
            field.terrain = Terrain::Grassy(5);
            Some(format!("ENTRY: {}'s {} grew Grassy Terrain!", aname, ab))
        } else if low.contains("psychic surge") {
            field.terrain = Terrain::Psychic(5);
            Some(format!("ENTRY: {}'s {} warped Psychic Terrain!", aname, ab))
        } else if low.contains("misty surge") {
            field.terrain = Terrain::Misty(5);
            Some(format!("ENTRY: {}'s {} shrouded the field in Mist!", aname, ab))
        } else if low.contains("intimidate") {
            let tgt_name = {
                let tgt = if p1_entry { &mut f2 } else { &mut f1 };
                tgt.stages[0] = (tgt.stages[0] - 1).clamp(-6, 6);
                tgt.name.clone()
            };
            Some(format!("ENTRY: {}'s Intimidate cut {}'s Attack (-1)!", aname, tgt_name))
        } else {
            None
        };
        if let Some(msg) = entry_msg {
            steps.push(VsStep {
                turn: 0,
                p1_attacks: p1_entry,
                move_name: ab,
                move_type: "Normal".into(),
                is_status: true,
                is_tera: false,
                crit: false,
                eff: 1.0,
                dmg: 0,
                hp1_before: f1.hp,
                hp2_before: f2.hp,
                hp1_after: f1.hp,
                hp2_after: f2.hp,
                st1: f1.status,
                st2: f2.status,
                it1: f1.item,
                it2: f2.item,
                stg1: f1.stages,
                stg2: f2.stages,
                tera1: f1.terastallized,
                tera2: f2.terastallized,
                field,
                log_text: msg,
                col: acol,
            });
        }
    }

    let mut seed = rand_seed();
    let mut next_rng = || -> u32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 16
    };

    for turn in 1..=80u32 {
        if f1.hp <= 0 || f2.hp <= 0 {
            break;
        }

        if turn >= 2 && !f1.terastallized && (f1.hp * 100 <= f1.max_hp * 68 || turn == 3) {
            f1.terastallized = true;
            analytics.p1_tera = true;
            let msg = format!(
                "T{}: ★ {} TERASTALLIZED into pure {} type! (2x STAB) ★",
                turn, f1.name, f1.tera_type
            );
            steps.push(VsStep {
                turn,
                p1_attacks: true,
                move_name: format!("Tera {}", f1.tera_type),
                move_type: f1.tera_type.clone(),
                is_status: true,
                is_tera: true,
                crit: false,
                eff: 1.0,
                dmg: 0,
                hp1_before: f1.hp,
                hp2_before: f2.hp,
                hp1_after: f1.hp,
                hp2_after: f2.hp,
                st1: f1.status,
                st2: f2.status,
                it1: f1.item,
                it2: f2.item,
                stg1: f1.stages,
                stg2: f2.stages,
                tera1: f1.terastallized,
                tera2: f2.terastallized,
                field,
                log_text: msg,
                col: (255, 130, 235),
            });
        }
        if turn >= 2 && !f2.terastallized && (f2.hp * 100 <= f2.max_hp * 68 || turn == 4) {
            f2.terastallized = true;
            analytics.p2_tera = true;
            let msg = format!(
                "T{}: ★ {} TERASTALLIZED into pure {} type! (2x STAB) ★",
                turn, f2.name, f2.tera_type
            );
            steps.push(VsStep {
                turn,
                p1_attacks: false,
                move_name: format!("Tera {}", f2.tera_type),
                move_type: f2.tera_type.clone(),
                is_status: true,
                is_tera: true,
                crit: false,
                eff: 1.0,
                dmg: 0,
                hp1_before: f1.hp,
                hp2_before: f2.hp,
                hp1_after: f1.hp,
                hp2_after: f2.hp,
                st1: f1.status,
                st2: f2.status,
                it1: f1.item,
                it2: f2.item,
                stg1: f1.stages,
                stg2: f2.stages,
                tera1: f1.terastallized,
                tera2: f2.terastallized,
                field,
                log_text: msg,
                col: (255, 130, 235),
            });
        }

        let m1_i = best_move_index(&f1, &f2, field.p1, field.p2, field);
        let m2_i = best_move_index(&f2, &f1, field.p2, field.p1, field);
        let p1_p = f1.moves[m1_i].priority
            + if f1.moves[m1_i].is_status && ability_is(&f1, "prankster") { 1 } else { 0 };
        let p2_p = f2.moves[m2_i].priority
            + if f2.moves[m2_i].is_status && ability_is(&f2, "prankster") { 1 } else { 0 };
        let (sp1, sp2) = (eff_speed(&f1, field.p1, field), eff_speed(&f2, field.p2, field));
        let p1_first = if p1_p != p2_p {
            p1_p > p2_p
        } else if sp1 != sp2 {
            if field.trick_room > 0 { sp1 < sp2 } else { sp1 > sp2 }
        } else {
            next_rng() % 2 == 0
        };

        for (p1_atk, m_idx) in if p1_first {
            [(true, m1_i), (false, m2_i)]
        } else {
            [(false, m2_i), (true, m1_i)]
        } {
            if f1.hp <= 0 || f2.hp <= 0 {
                break;
            }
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
                    } else {
                        None
                    }
                } else {
                    match atk.status {
                        VsStatus::Sleep(rem) if rem > 1 => {
                            atk.status = VsStatus::Sleep(rem - 1);
                            Some(format!("T{}: {} is fast asleep!", turn, atk.name))
                        }
                        VsStatus::Sleep(_) => {
                            atk.status = VsStatus::None;
                            None
                        }
                        VsStatus::Paralyze if r % 4 == 0 => {
                            Some(format!("T{}: {} is paralyzed!", turn, atk.name))
                        }
                        _ => None,
                    }
                }
            };
            if let Some(msg) = blocked_msg {
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: "Status".into(), move_type: "Normal".into(),
                    is_status: true, is_tera: false, crit: false, eff: 1.0, dmg: 0,
                    hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                    field, log_text: msg, col: atk_col,
                });
                continue;
            }

            let mv = {
                let atk = if p1_atk { &mut f1 } else { &mut f2 };
                if atk.moves[m_idx].pp > 0 {
                    atk.moves[m_idx].pp -= 1;
                }
                if matches!(atk.item, CompItem::ChoiceBand | CompItem::ChoiceSpecs | CompItem::ChoiceScarf)
                    && atk.choice_lock.is_none()
                {
                    atk.choice_lock = Some(atk.moves[m_idx].name.clone());
                }
                atk.moves[m_idx].clone()
            };
            let nl = mv.name.to_lowercase();

            if nl == "protect" || nl == "detect" {
                if p1_atk { f1.protected = true; } else { f2.protected = true; }
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype,
                    is_status: true, is_tera: false, crit: false, eff: 1.0, dmg: 0,
                    hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                    field, log_text: format!("T{}: {} protected itself!", turn, atk_name), col: (110, 235, 255),
                });
                continue;
            }
            if !mv.target_self && (if p1_atk { f2.protected } else { f1.protected }) {
                let dn = if p1_atk { &f2.name } else { &f1.name };
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name.clone(), move_type: mv.mtype,
                    is_status: true, is_tera: false, crit: false, eff: 0.0, dmg: 0,
                    hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                    field, log_text: format!("T{}: {} protected itself from {}!", turn, dn, mv.name), col: (110, 235, 255),
                });
                continue;
            }

            if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name.clone(), move_type: mv.mtype,
                    is_status: true, is_tera: false, crit: false, eff: 0.0, dmg: 0,
                    hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                    field, log_text: format!("T{}: {} used {} ({}% acc) — MISSED!", turn, atk_name, mv.name, mv.accuracy), col: atk_col,
                });
                continue;
            }

            if mv.is_status {
                let mut msg = format!("T{}: {} used {} ({})!", turn, atk_name, mv.name, mv.mtype);
                if nl == "stealth rock" {
                    if p1_atk { field.p2.stealth_rock = true; } else { field.p1.stealth_rock = true; }
                    msg = format!("T{}: {} set Stealth Rock!", turn, atk_name);
                } else if nl == "spikes" {
                    let s = if p1_atk { &mut field.p2.spikes } else { &mut field.p1.spikes };
                    *s = (*s + 1).min(3);
                    msg = format!("T{}: {} scattered Spikes (Layer {})!", turn, atk_name, *s);
                } else if nl == "toxic spikes" {
                    let s = if p1_atk { &mut field.p2.toxic_spikes } else { &mut field.p1.toxic_spikes };
                    *s = (*s + 1).min(2);
                    msg = format!("T{}: {} set Toxic Spikes (Layer {})!", turn, atk_name, *s);
                } else if nl == "sticky web" {
                    if p1_atk { field.p2.sticky_web = true; } else { field.p1.sticky_web = true; }
                    msg = format!("T{}: {} spun a Sticky Web!", turn, atk_name);
                } else if nl == "defog" {
                    field.p1.clear_hazards();
                    field.p2.clear_hazards();
                    msg = format!("T{}: {} cleared hazards with Defog!", turn, atk_name);
                } else if nl == "reflect" {
                    if p1_atk { field.p1.reflect = 5; } else { field.p2.reflect = 5; }
                    msg = format!("T{}: {} raised Reflect (0.5x Phys)!", turn, atk_name);
                } else if nl == "light screen" {
                    if p1_atk { field.p1.light_screen = 5; } else { field.p2.light_screen = 5; }
                    msg = format!("T{}: {} raised Light Screen (0.5x Spec)!", turn, atk_name);
                } else if nl == "aurora veil" {
                    if p1_atk { field.p1.aurora_veil = 5; } else { field.p2.aurora_veil = 5; }
                    msg = format!("T{}: {} raised Aurora Veil!", turn, atk_name);
                } else if nl == "tailwind" {
                    if p1_atk { field.p1.tailwind = 4; } else { field.p2.tailwind = 4; }
                    msg = format!("T{}: {} set Tailwind (2x Speed)!", turn, atk_name);
                } else if nl == "trick room" {
                    field.trick_room = if field.trick_room > 0 { 0 } else { 5 };
                    msg = format!("T{}: {} warped Trick Room!", turn, atk_name);
                } else if nl == "leech seed" {
                    let def = if p1_atk { &mut f2 } else { &mut f1 };
                    if !def.active_types().iter().any(|t| t.eq_ignore_ascii_case("Grass")) {
                        def.leech_seeded = true;
                        msg = format!("T{}: {} seeded {}!", turn, atk_name, def.name);
                    }
                } else if mv.healing > 0 {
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
                            let idx = match sn.as_str() {
                                "attack" => Some(0),
                                "defense" => Some(1),
                                "special-attack" => Some(2),
                                "special-defense" => Some(3),
                                "speed" => Some(4),
                                _ => None,
                            };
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
                        if def.status == VsStatus::None && !(matches!(field.terrain, Terrain::Misty(_)) && def.is_grounded()) {
                            match mv.ailment.as_str() {
                                "burn" => { def.status = VsStatus::Burn; Some(format!("T{}: {} used {} -> {} BURNED!", turn, atk_name, mv.name, def.name)) }
                                "paralysis" => { def.status = VsStatus::Paralyze; Some(format!("T{}: {} used {} -> {} PARALYZED!", turn, atk_name, mv.name, def.name)) }
                                "sleep" => { def.status = VsStatus::Sleep(((r % 3) + 1) as u8); Some(format!("T{}: {} used {} -> {} ASLEEP!", turn, atk_name, mv.name, def.name)) }
                                "poison" => { def.status = VsStatus::Poison(1); Some(format!("T{}: {} used {} -> {} POISONED!", turn, atk_name, mv.name, def.name)) }
                                "freeze" => { def.status = VsStatus::Frostbite; Some(format!("T{}: {} used {} -> {} FROSTBITTEN!", turn, atk_name, mv.name, def.name)) }
                                _ => None,
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(m) = def_msg {
                        msg = m;
                    }
                }
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype,
                    is_status: true, is_tera: false, crit: false, eff: 1.0, dmg: 0,
                    hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                    field, log_text: msg, col: atk_col,
                });
                continue;
            }

            let crit = r % 16 == 0;
            let roll = 0.85 + ((r % 16) as f32 * 0.01);
            let (mut dmg, eff, ab) = if p1_atk {
                calc_dmg(&mv, &f1, &f2, field.p2, field, crit, roll)
            } else {
                calc_dmg(&mv, &f2, &f1, field.p1, field, crit, roll)
            };

            if let Some(ab_name) = ab {
                let msg = {
                    let def = if p1_atk { &mut f2 } else { &mut f1 };
                    if ab_name == "Flash Fire" {
                        def.flash_fire = true;
                    } else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" {
                        def.hp = (def.hp + def.max_hp / 4).min(def.max_hp);
                    }
                    format!("T{}: {}'s {} blocked {}!", turn, def.name, ab_name, mv.name)
                };
                steps.push(VsStep {
                    turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype,
                    is_status: false, is_tera: false, crit: false, eff: 0.0, dmg: 0,
                    hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                    st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                    stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                    field, log_text: msg, col: (110, 235, 255),
                });
                continue;
            }

            let mut notes = String::new();
            let def_helmet = if p1_atk {
                f2.item == CompItem::RockyHelmet
            } else {
                f1.item == CompItem::RockyHelmet
            };
            {
                let def = if p1_atk { &mut f2 } else { &mut f1 };
                if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 {
                    if ability_is(def, "sturdy") {
                        dmg = def.hp - 1;
                        notes.push_str(" [Sturdy!]");
                    } else if def.item == CompItem::FocusSash {
                        def.item = CompItem::None;
                        dmg = def.hp - 1;
                        notes.push_str(" [Focus Sash!]");
                    }
                }
                def.hp = (def.hp - dmg).max(0);
                if def.item == CompItem::AirBalloon && dmg > 0 {
                    def.item = CompItem::None;
                    notes.push_str(" [Balloon popped]");
                }
                if def.hp > 0 && def.item == CompItem::SitrusBerry && def.hp * 2 <= def.max_hp {
                    def.item = CompItem::None;
                    let bh = (def.max_hp / 4).max(30);
                    def.hp = (def.hp + bh).min(def.max_hp);
                    notes.push_str(&format!(" [Sitrus +{}]", bh));
                }
                if def.hp > 0 && def.item == CompItem::WeaknessPolicy && eff >= 1.9 {
                    def.item = CompItem::None;
                    def.stages[0] = (def.stages[0] + 2).clamp(-6, 6);
                    def.stages[2] = (def.stages[2] + 2).clamp(-6, 6);
                    notes.push_str(" [WP +2!]");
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
                if atk.item == CompItem::LifeOrb && dmg > 0 && atk.hp > 0 {
                    let lo = (atk.max_hp / 10).max(1);
                    atk.hp = (atk.hp - lo).max(0);
                    notes.push_str(&format!(" (-{} Orb)", lo));
                }
                if def_helmet && mv.is_physical && dmg > 0 && atk.hp > 0 {
                    let rh = (atk.max_hp / 6).max(1);
                    atk.hp = (atk.hp - rh).max(0);
                    notes.push_str(&format!(" (-{} Helmet)", rh));
                }
                if nl == "rapid spin" && dmg > 0 {
                    let cleared = if p1_atk {
                        field.p1.clear_hazards()
                    } else {
                        field.p2.clear_hazards()
                    };
                    atk.stages[4] = (atk.stages[4] + 1).clamp(-6, 6);
                    if cleared {
                        notes.push_str(" [Spin Clear +1 Spe]");
                    }
                }
                notes.push_str(apply_move_self_drops(atk, &mv.name));
                if mv.name.eq_ignore_ascii_case("Outrage") {
                    match atk.outrage_lock {
                        None => { atk.outrage_lock = Some((m_idx, 1)); }
                        Some((_, rem)) if rem > 0 => { atk.outrage_lock = Some((m_idx, rem - 1)); }
                        Some(_) => {
                            atk.outrage_lock = None;
                            atk.confused = 2;
                            notes.push_str(" [Confused!]");
                        }
                    }
                }
            }

            if p1_atk {
                analytics.p1_dmg += dmg;
                if crit { analytics.p1_crits += 1; }
                if eff >= 1.9 { analytics.p1_se += 1; }
                if f2.hp == 0 { analytics.ko_move = format!("{}'s {}", atk_name, mv.name); }
            } else {
                analytics.p2_dmg += dmg;
                if crit { analytics.p2_crits += 1; }
                if eff >= 1.9 { analytics.p2_se += 1; }
                if f1.hp == 0 { analytics.ko_move = format!("{}'s {}", atk_name, mv.name); }
            }
            if dmg > analytics.biggest_hit_dmg {
                analytics.biggest_hit_dmg = dmg;
                analytics.biggest_hit_by = atk_name.clone();
                analytics.biggest_hit_move = mv.name.clone();
            }

            let tag = if eff >= 3.9 { " [4x]" }
                else if eff >= 1.9 { " [2x]" }
                else if eff == 0.0 { " [0x]" }
                else if eff <= 0.51 { " [0.5x]" }
                else { " [1x]" };
            let ctag = if crit { " CRIT!" } else { "" };
            let cat = if mv.is_physical { "Phys" } else { "Spec" };
            let (dn, dhp, dmax) = if p1_atk { (&f2.name, f2.hp, f2.max_hp) } else { (&f1.name, f1.hp, f1.max_hp) };
            let pct_dmg = (dmg as f32 / dmax.max(1) as f32 * 100.0).round() as i32;
            let msg = format!(
                "T{}: {} -> {} ({}/{} {}BP): -{} HP ({}%){}{}{} | {}: {}/{}",
                turn, atk_name, mv.name, mv.mtype, cat, mv.power, dmg, pct_dmg, ctag, tag, notes, dn, dhp, dmax
            );
            steps.push(VsStep {
                turn, p1_attacks: p1_atk, move_name: mv.name, move_type: mv.mtype,
                is_status: false, is_tera: false, crit, eff, dmg,
                hp1_before: hp1_b, hp2_before: hp2_b, hp1_after: f1.hp, hp2_after: f2.hp,
                st1: f1.status, st2: f2.status, it1: f1.item, it2: f2.item,
                stg1: f1.stages, stg2: f2.stages, tera1: f1.terastallized, tera2: f2.terastallized,
                field, log_text: msg, col: atk_col,
            });
        }

        f1.protected = false;
        f2.protected = false;
        for is_p1 in [true, false] {
            let (f, foe) = if is_p1 { (&mut f1, &mut f2) } else { (&mut f2, &mut f1) };
            if f.hp == 0 {
                continue;
            }
            if f.item == CompItem::Leftovers && f.hp < f.max_hp {
                f.hp = (f.hp + (f.max_hp / 16).max(1)).min(f.max_hp);
            }
            if matches!(field.terrain, Terrain::Grassy(_)) && f.is_grounded() && f.hp < f.max_hp {
                f.hp = (f.hp + (f.max_hp / 16).max(1)).min(f.max_hp);
            }
            if ability_is(f, "speed boost") && f.stages[4] < 6 {
                f.stages[4] += 1;
            }
            if f.leech_seeded && foe.hp > 0 {
                let d = (f.max_hp / 8).max(1);
                f.hp = (f.hp - d).max(0);
                foe.hp = (foe.hp + d).min(foe.max_hp);
            }
            if matches!(field.weather, Weather::Sand(_))
                && !f.active_types().iter().any(|t| matches!(t.to_lowercase().as_str(), "rock" | "ground" | "steel"))
            {
                f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0);
            }
            match f.status {
                VsStatus::Burn | VsStatus::Frostbite => {
                    f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0);
                }
                VsStatus::Poison(n) => {
                    f.hp = (f.hp - (f.max_hp * n as i32 / 16).max(1)).max(0);
                    f.status = VsStatus::Poison(n.saturating_add(1).min(6));
                }
                _ => {}
            }
        }
        let p1_pct = ((f1.hp.max(0) as f32 / f1.max_hp.max(1) as f32) * 100.0).round() as u8;
        let p2_pct = ((f2.hp.max(0) as f32 / f2.max_hp.max(1) as f32) * 100.0).round() as u8;
        analytics.hp_timeline.push((p1_pct, p2_pct));
        field.tick();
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
        "DRAW".into()
    };
    (steps, f1.hp, f2.hp, winner, analytics)
}

fn fx_projectile(
    mv_name: &str,
    mtype: &str,
    is_status: bool,
    p1_atk: bool,
    step: usize,
    w: usize,
) -> String {
    if is_status {
        let pulses = ["✦  +  ◈  +  ✦", "  +  ✦  ★  ✦  +  ", "✦ ◈ ★ ◈ ★ ◈ ✦", "  ✦   ★   ✦  "];
        return center_str(pulses[step % pulses.len()], w);
    }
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
        return center_str(&format!("✦ ══ {}! ══ ✦", mv_name.to_uppercase()), w);
    }
    let travel = w.saturating_sub(10);
    let frac = step as f32 / 3.0;
    let pos = if p1_atk {
        (frac * travel as f32).round() as usize
    } else {
        ((1.0 - frac) * travel as f32).round() as usize
    };
    format!("{}{}", " ".repeat(pos), sym)
}

fn fmt_hud_name(name: &str, height_m: f32, st: VsStatus, tera: bool, max_w: usize) -> String {
    let tb = if tera { "★" } else { "" };
    let with_h = format!("{}{} ({:.1}m){}", tb, name, height_m, st.tag());
    if with_h.chars().count() <= max_w {
        return pad_right(&with_h, max_w);
    }
    let no_h = format!("{}{}{}", tb, name, st.tag());
    if no_h.chars().count() <= max_w {
        return pad_right(&no_h, max_w);
    }
    if max_w >= 4 {
        let cut: String = no_h.chars().take(max_w - 1).collect();
        format!("{}…", cut)
    } else {
        no_h.chars().take(max_w).collect()
    }
}

fn fetch_pixel_vs_frame(data: &Value, shiny: bool) -> Vec<(DynamicImage, u64)> {
    let url = if shiny {
        data["shiny_sprite"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| data["hd_artwork_shiny"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| data["normal_sprite"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| data["hd_artwork"].as_str())
            .unwrap_or("")
    } else {
        data["normal_sprite"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| data["hd_artwork"].as_str())
            .unwrap_or("")
    };
    if let Some(bytes) = fetch_cached_bytes(url) {
        if let Ok(img) = image::load_from_memory(&bytes) {
            let (w, h) = img.dimensions();
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
            for (x, y, p) in img.pixels() {
                if p[3] > 20 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
            let cropped = if x1 >= x0 && y1 >= y0 {
                img.crop_imm(x0, y0, (x1 - x0) + 1, (y1 - y0) + 1)
            } else {
                img
            };
            return vec![(cropped, 160)];
        }
    }
    fetch_animated_form_frames(data, false, shiny, 1)
}

fn bake_vs_quad_frames(
    frames: &[(DynamicImage, u64)],
    slot_cols: usize,
    max_rows: usize,
    height_m: f32,
    tint: SpriteTint,
) -> Vec<(usize, Vec<String>, u64)> {
    if frames.is_empty() {
        return vec![(6, vec!["[Art]".into()], 160)];
    }
    let (rw, rh) = frames[0].0.dimensions();
    let (fw, fh) = fit_quadrant_box(rw, rh, slot_cols.max(6), max_rows.max(3), height_m);
    frames
        .iter()
        .enumerate()
        .map(|(fi, (im, d))| {
            let src = if tint == SpriteTint::None {
                im.clone()
            } else {
                tint_image(im, tint, (fi / 3) as u8)
            };
            let (sw, rows) = render_image_quadrant(&resize_pixel_crisp(&src, fw, fh), false);
            (sw, rows, *d)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn bake_fighter_gfx(
    frames: &[(DynamicImage, u64)],
    slot_w: usize,
    arena_h: usize,
    height_m: f32,
    tint: SpriteTint,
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
    let (sw0, sh0) = frames[0].0.dimensions();
    let (max_px_w, max_px_h) =
        fit_visual_box(sw0, sh0, (safe_cols as u32) * cell_w, (safe_rows as u32) * cell_h, height_m);

    let first_r = scale_pixel_art_for_gfx(&frames[0].0, max_px_w, max_px_h);
    let (rw, rh) = first_r.dimensions();
    let used_cols = ((rw + cell_w - 1) / cell_w).clamp(1, safe_cols as u32) as usize;
    let used_rows = ((rh + cell_h - 1) / cell_h).clamp(1, safe_rows as u32) as usize;
    let bg: Rgb = if env::var("WT_SESSION").is_ok() { (12, 12, 12) } else { (0, 0, 0) };

    let encoded: Vec<(String, u64)> = thread::scope(|s| {
        let hs: Vec<_> = frames
            .iter()
            .enumerate()
            .map(|(fi, (im, delay))| {
                let d = *delay;
                s.spawn(move || {
                    let tinted = if tint == SpriteTint::None {
                        im.clone()
                    } else {
                        tint_image(im, tint, (fi / 3) as u8)
                    };
                    let mut resized = scale_pixel_art_for_gfx(&tinted, max_px_w, max_px_h);
                    if resized.width() != rw || resized.height() != rh {
                        resized = DynamicImage::ImageRgba8(resized)
                            .resize_exact(rw, rh, FilterType::Nearest)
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
                            out.push_str(&format!("\x1b_Ga=d,d=i,i={},q=2\x1b\\", kitty_id));
                            for (i, ch) in chunks.iter().enumerate() {
                                let more = usize::from(i + 1 < chunks.len());
                                let st = std::str::from_utf8(ch).unwrap_or("");
                                if i == 0 {
                                    out.push_str(&format!(
                                        "\x1b_Ga=T,f=100,i={},q=2,c={},r={},m={};{}\x1b\\",
                                        kitty_id, used_cols, used_rows, more, st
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

#[allow(clippy::too_many_arguments)]
fn build_telemetry_rows(
    f1: &VsFighter,
    f2: &VsFighter,
    hp1: i32,
    hp2: i32,
    st1: VsStatus,
    st2: VsStatus,
    it1: CompItem,
    it2: CompItem,
    stg1: [i32; 5],
    stg2: [i32; 5],
    tera1: bool,
    tera2: bool,
    field: FieldState,
    active_step: Option<&VsStep>,
    tel_cw: usize,
) -> Vec<PaneRow> {
    let mut s1 = f1.clone();
    s1.hp = hp1;
    s1.status = st1;
    s1.item = it1;
    s1.stages = stg1;
    s1.terastallized = tera1;
    let mut s2 = f2.clone();
    s2.hp = hp2;
    s2.status = st2;
    s2.item = it2;
    s2.stages = stg2;
    s2.terastallized = tera2;

    let (sp1, sp2) = (eff_speed(&s1, field.p1, field), eff_speed(&s2, field.p2, field));
    let wp = vs_win_probability(&s1, &s2, field);
    let wp_bw = tel_cw.saturating_sub(14).clamp(6, 18);
    let wp_fill = ((wp as usize * wp_bw + 50) / 100).min(wp_bw);
    let wp_bar = format!(
        "{}{}",
        "█".repeat(wp_fill).truecolor(f1.color.0, f1.color.1, f1.color.2),
        "█".repeat(wp_bw - wp_fill).truecolor(f2.color.0, f2.color.1, f2.color.2)
    );
    let wp_vis = 9 + wp_bw;

    let mut rows: Vec<PaneRow> = Vec::new();
    rows.push(PaneRow::Text(center_str("PRO VS TELEMETRY HUD", tel_cw).truecolor(80, 240, 255).bold().to_string()));
    rows.push(PaneRow::Sep);
    rows.push(PaneRow::Text(format!("P1 {} {:>3}%{}", wp_bar, wp, " ".repeat(tel_cw.saturating_sub(wp_vis)))));
    rows.push(PaneRow::Text(pad_right(&format!("WTH: {}  TRN: {}", field.weather.tag(), field.terrain.tag()), tel_cw).truecolor(130, 225, 255).to_string()));
    if field.trick_room > 0 {
        rows.push(PaneRow::Text(pad_right(&format!("TRICK ROOM ({}t) — Slow First", field.trick_room), tel_cw).truecolor(255, 165, 235).bold().to_string()));
    }
    let n1_short: String = f1.name.chars().take(12).collect();
    let n2_short: String = f2.name.chars().take(12).collect();
    rows.push(PaneRow::Text(pad_right(&format!("P1 {:<12} {:>3} SPE {}", n1_short, sp1, if tera1 { "★T" } else { "" }), tel_cw).truecolor(f1.color.0, f1.color.1, f1.color.2).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("P2 {:<12} {:>3} SPE {}", n2_short, sp2, if tera2 { "★T" } else { "" }), tel_cw).truecolor(f2.color.0, f2.color.1, f2.color.2).to_string()));
    let p1_faster = if field.trick_room > 0 { sp1 < sp2 } else { sp1 > sp2 };
    let sp_lead = if sp1 == sp2 {
        "SPEED TIE (50/50)".into()
    } else if p1_faster {
        format!("FIRST: {} ({:+})", n1_short, sp1 - sp2)
    } else {
        format!("FIRST: {} ({:+})", n2_short, sp2 - sp1)
    };
    rows.push(PaneRow::Text(pad_right(&sp_lead, tel_cw).truecolor(90, 235, 115).bold().to_string()));
    rows.push(PaneRow::Sep);

    rows.push(PaneRow::Text(pad_right("BUILDS & SIDE EFFECTS", tel_cw).truecolor(255, 215, 70).bold().to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("P1: {} | {}", f1.ability, it1.tag()), tel_cw).truecolor(205, 215, 230).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("P2: {} | {}", f2.ability, it2.tag()), tel_cw).truecolor(205, 215, 230).to_string()));
    rows.push(PaneRow::Text(pad_right(&format!("S1: {} | S2: {}", field.p1.summary(), field.p2.summary()), tel_cw).dimmed().to_string()));
    let (st_s1, st_s2) = (format_stages(&stg1), format_stages(&stg2));
    if !st_s1.is_empty() {
        rows.push(PaneRow::Text(pad_right(&format!("P1 Stg: {}", st_s1), tel_cw).yellow().to_string()));
    }
    if !st_s2.is_empty() {
        rows.push(PaneRow::Text(pad_right(&format!("P2 Stg: {}", st_s2), tel_cw).yellow().to_string()));
    }
    rows.push(PaneRow::Sep);

    let push_calcs = |rows: &mut Vec<PaneRow>, hdr: &str, atk: &VsFighter, def: &VsFighter, def_side: SideField, col: Rgb| {
        rows.push(PaneRow::Text(pad_right(hdr, tel_cw).truecolor(col.0, col.1, col.2).bold().to_string()));
        let mut scored: Vec<(i32, String, Rgb)> = Vec::new();
        for mv in &atk.moves {
            if mv.is_status {
                continue;
            }
            let (dmin, eff, ab) = calc_dmg(mv, atk, def, def_side, field, false, 0.85);
            let (dmax, _, _) = calc_dmg(mv, atk, def, def_side, field, false, 1.00);
            let mc = type_rgb(&mv.mtype);
            let mshort: String = mv.name.chars().take(12).collect();
            let line = if let Some(abn) = ab {
                format!("{:<12} BLOCK({})", mshort, abn.chars().take(5).collect::<String>())
            } else if eff == 0.0 {
                format!("{:<12} IMMUNE (0%)", mshort)
            } else {
                let p1 = (dmin as f32 / def.max_hp.max(1) as f32 * 100.0).round() as i32;
                let p2 = (dmax as f32 / def.max_hp.max(1) as f32 * 100.0).round() as i32;
                let ko = if dmin >= def.hp && def.hp > 0 { "OHKO" }
                    else if dmin * 2 >= def.hp && def.hp > 0 { "2HKO" }
                    else if eff >= 1.9 { "2x" }
                    else { "" };
                format!("{:<12} {:>2}-{:>3}% {}", mshort, p1.min(999), p2.min(999), ko)
            };
            scored.push((dmax, line, mc));
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, line, mc) in scored.into_iter().take(3) {
            rows.push(PaneRow::Text(pad_right(&line, tel_cw).truecolor(mc.0, mc.1, mc.2).to_string()));
        }
    };

    push_calcs(&mut rows, &format!("{} CALCS", n1_short), &s1, &s2, field.p2, f1.color);
    rows.push(PaneRow::Sep);
    push_calcs(&mut rows, &format!("{} CALCS", n2_short), &s2, &s1, field.p1, f2.color);

    if let Some(st) = active_step {
        rows.push(PaneRow::Sep);
        rows.push(PaneRow::Text(pad_right("ACTIVE ACTION", tel_cw).truecolor(255, 215, 70).bold().to_string()));
        let tgt_max = if st.p1_attacks { f2.max_hp } else { f1.max_hp };
        let pct = (st.dmg as f32 / tgt_max.max(1) as f32 * 100.0).round() as i32;
        let desc = if st.is_status {
            format!("T{}: {}", st.turn, st.move_name)
        } else {
            format!("T{}: {} (-{} / {}%)", st.turn, st.move_name, st.dmg, pct)
        };
        rows.push(PaneRow::Text(pad_right(&desc, tel_cw).truecolor(st.col.0, st.col.1, st.col.2).bold().to_string()));
    }

    rows
}

fn render_vs_hp_timeline(points: &[(u8, u8)], c1: Rgb, c2: Rgb, cw: usize) -> Vec<(String, usize)> {
    if points.is_empty() {
        return vec![];
    }
    let spark = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let max_pts = cw.saturating_sub(15).clamp(8, 36);
    let step = (points.len() / max_pts).max(1);
    let sampled: Vec<(u8, u8)> = points.iter().step_by(step).copied().take(max_pts).collect();
    let (mut s1, mut s2) = (String::new(), String::new());
    for (a, b) in &sampled {
        s1.push(spark[((*a as usize) * 7 / 100).min(7)]);
        s2.push(spark[((*b as usize) * 7 / 100).min(7)]);
    }
    let (l1, l2) = sampled.last().copied().unwrap_or((0, 0));
    let vis = 7 + sampled.len() + 7;
    vec![
        (format!("P1 HP: {} ({:>3}%)", s1.truecolor(c1.0, c1.1, c1.2).bold(), l1), vis),
        (format!("P2 HP: {} ({:>3}%)", s2.truecolor(c2.0, c2.1, c2.2).bold(), l2), vis),
    ]
}

fn show_vs_celebration(
    out: &mut io::Stdout,
    f1: &VsFighter,
    f2: &VsFighter,
    winner: &str,
    an: &VsAnalytics,
    turns: u32,
) -> CelebAction {
    let start = Instant::now();
    let is_draw = winner == "DRAW";
    let win_f = if winner == f1.name {
        Some(f1)
    } else if winner == f2.name {
        Some(f2)
    } else {
        None
    };

    loop {
        let (tw, th) = term_dims();
        let w = tw.saturating_sub(4).clamp(48, 92).min(tw);
        let cw = w.saturating_sub(4);
        let col0 = tw.saturating_sub(w) / 2 + 1;
        let row0 = th.saturating_sub(20) / 2 + 1;
        let pulse = ((start.elapsed().as_millis() / 320) % 2) == 0;
        let bcol: Rgb = if is_draw {
            if pulse { (140, 210, 255) } else { (190, 140, 255) }
        } else if let Some(wf) = win_f {
            if pulse { (255, 215, 70) } else { wf.color }
        } else {
            (255, 215, 70)
        };
        let bv = "│".truecolor(bcol.0, bcol.1, bcol.2).to_string();

        let mut buf = String::with_capacity(6144);
        buf.push_str("\x1b[?2026h\x1b_Ga=d,d=A\x1b\\\x1b[2J");
        let mut r = row0;
        let push_r = |b: &mut String, row: &mut usize, line: String| {
            if *row <= th {
                b.push_str(&format!("\x1b[{};{}H{}", *row, col0, line));
            }
            *row += 1;
        };

        push_r(&mut buf, &mut r, format!("╭{}╮", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        let title_l = if is_draw {
            "✦   D R A W  —  D O U B L E   K O   ✦"
        } else {
            "★   V S   A R E N A   C H A M P I O N !   ★"
        };
        push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(title_l, cw).truecolor(bcol.0, bcol.1, bcol.2).bold(), bv));
        let champ_l = if is_draw {
            format!("{}  vs  {} — MUTUAL KNOCKOUT ({} Turns)", f1.name, f2.name, turns)
        } else {
            format!("WINNER: {}  (KO in {} Turns)", winner, turns)
        };
        push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&champ_l, cw).bright_white().bold(), bv));
        if let Some(wf) = win_f {
            let bld = format!("BUILD: {} | {} | {} | Tera: {}", wf.nature, wf.item.tag(), wf.ability, wf.tera_type);
            push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&bld, cw).truecolor(130, 225, 255), bv));
        }
        push_r(&mut buf, &mut r, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());

        let dmg_l = format!("TOTAL DAMAGE — {}: {} HP  |  {}: {} HP", f1.name, an.p1_dmg, f2.name, an.p2_dmg);
        push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&dmg_l, cw).truecolor(220, 230, 245).bold(), bv));
        if an.biggest_hit_dmg > 0 {
            let big_l = format!("BIGGEST HIT — {}'s {} (-{} HP!)", an.biggest_hit_by, an.biggest_hit_move, an.biggest_hit_dmg);
            push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&big_l, cw).truecolor(255, 165, 95).bold(), bv));
        }
        if !an.ko_move.is_empty() {
            let ko_l = format!("FINISHING BLOW — {}", an.ko_move);
            push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&ko_l, cw).truecolor(90, 245, 130).bold(), bv));
        }
        let cr_l = format!("CRITS: {} vs {}   |   SUPER EFFECTIVE: {} vs {}", an.p1_crits, an.p2_crits, an.p1_se, an.p2_se);
        push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&cr_l, cw).truecolor(255, 215, 110), bv));
        let tr_l = format!(
            "TERASTALLIZED — {}: {}  |  {}: {}",
            f1.name,
            if an.p1_tera { "YES ★" } else { "NO" },
            f2.name,
            if an.p2_tera { "YES ★" } else { "NO" }
        );
        push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str(&tr_l, cw).truecolor(255, 145, 235), bv));

        if !an.hp_timeline.is_empty() {
            push_r(&mut buf, &mut r, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
            for (gl, vis) in render_vs_hp_timeline(&an.hp_timeline, f1.color, f2.color, cw) {
                let lp = cw.saturating_sub(vis) / 2;
                let rp = cw.saturating_sub(vis + lp);
                push_r(&mut buf, &mut r, format!("{} {}{}{} {}", bv, " ".repeat(lp), gl, " ".repeat(rp), bv));
            }
        }

        push_r(&mut buf, &mut r, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        push_r(&mut buf, &mut r, format!("{} {} {}", bv, center_str("[R] Replay   [L] Inspect Arena/Log   [ENTER / Q] Exit", cw).truecolor(185, 215, 240).bold(), bv));
        push_r(&mut buf, &mut r, format!("╰{}╯", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        buf.push_str("\x1b[?2026l");
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();

        if event::poll(Duration::from_millis(80)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() {
                if k.kind == KeyEventKind::Press {
                    match k.code {
                        KeyCode::Char('r') | KeyCode::Char('R') => return CelebAction::Replay,
                        KeyCode::Char('l') | KeyCode::Char('L') => return CelebAction::Inspect,
                        KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                            return CelebAction::Quit;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn play_animated_vs(
    d1: &Value,
    d2: &Value,
    f1: &VsFighter,
    f2: &VsFighter,
    steps: &[VsStep],
    winner: &str,
    analytics: &VsAnalytics,
    auto_loop: bool,
    shiny: bool,
    play_audio: bool,
) {
    let (raw1, raw2) = thread::scope(|s| {
        let h1 = s.spawn(|| fetch_animated_form_frames(d1, false, shiny, 36));
        let h2 = s.spawn(|| fetch_animated_form_frames(d2, false, shiny, 36));
        (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
    });

    let gfx_proto = detect_terminal_gfx();
    let _guard = VsScreenGuard::enter();
    let mut out = io::stdout();
    let gold = (255, 215, 70);

    let mut track = auto_select_track(&f1.types, 5, true, false);
    let mut bgm = BgmPlayer::start(track, !play_audio);

    let mut cache_key = (0usize, 0usize, SpriteTint::None, SpriteTint::None);
    let (mut q1_frames, mut q2_frames): (Vec<(usize, Vec<String>, u64)>, Vec<(usize, Vec<String>, u64)>) =
        (Vec::new(), Vec::new());
    let (mut gfx1_frames, mut gfx2_frames): (Vec<(String, u64)>, Vec<(String, u64)>) =
        (Vec::new(), Vec::new());
    let (mut uc1, mut ur1, mut uc2, mut ur2) = (1usize, 1usize, 1usize, 1usize);

    let mut step_idx: usize = 0;
    let mut phase: usize = 0;
    let mut paused = false;
    let mut finished = steps.is_empty();
    let mut celebration_shown = false;
    let mut finish_at: Option<Instant> = None;
    let speeds: [f32; 4] = [0.5, 1.0, 1.5, 2.0];
    let mut spd_i: usize = 1;
    let mut scroll_offset: usize = 0;
    let mut auto_follow = true;
    let mut phase_timer = Instant::now();
    let mut sfx_played_key: (usize, usize) = (usize::MAX, usize::MAX);

    let (mut f1_idx, mut f2_idx) = (0usize, 0usize);
    let (mut next_f1, mut next_f2) = (Instant::now(), Instant::now());
    let mut prev_p1_pose = (false, 0usize);
    let mut prev_p2_pose = (false, 0usize);
    let mut prev_shake: i32 = 0;
    let mut ui_dirty = true;
    let mut full_clear = true;
    let mut p1_dirty = true;
    let mut p2_dirty = true;
    let mut last_win_flash = Instant::now();
    let mut win_flash = false;

    loop {
        let now = Instant::now();

        if !paused && !finished {
            let base_ms: u64 = if phase == 4 { 340 } else if phase == 6 { 940 } else { 195 };
            let target_ms = (base_ms as f32 / speeds[spd_i]).round().max(60.0) as u64;
            if phase_timer.elapsed() >= Duration::from_millis(target_ms) {
                phase_timer = now;
                if phase < 6 {
                    phase += 1;
                } else if step_idx + 1 < steps.len() {
                    step_idx += 1;
                    phase = 0;
                    if auto_follow {
                        scroll_offset = 0;
                    }
                } else if auto_loop {
                    step_idx = 0;
                    phase = 0;
                    if auto_follow {
                        scroll_offset = 0;
                    }
                } else {
                    finished = true;
                    finish_at = Some(now);
                }
                ui_dirty = true;
            }
        } else if finished {
            if !celebration_shown
                && finish_at
                    .map(|t| t.elapsed() >= Duration::from_millis(1200))
                    .unwrap_or(false)
            {
                celebration_shown = true;
                play_victory_fanfare(bgm.is_muted());
                let total_turns = steps.last().map(|s| s.turn).unwrap_or(1);
                match show_vs_celebration(&mut out, f1, f2, winner, analytics, total_turns) {
                    CelebAction::Replay => {
                        step_idx = 0;
                        phase = 0;
                        finished = steps.is_empty();
                        celebration_shown = false;
                        finish_at = None;
                        paused = false;
                        auto_follow = true;
                        scroll_offset = 0;
                        phase_timer = Instant::now();
                        sfx_played_key = (usize::MAX, usize::MAX);
                        full_clear = true;
                        ui_dirty = true;
                    }
                    CelebAction::Inspect => {
                        full_clear = true;
                        ui_dirty = true;
                    }
                    CelebAction::Quit => break,
                }
            }
            if last_win_flash.elapsed() >= Duration::from_millis(360) {
                win_flash = !win_flash;
                last_win_flash = now;
                ui_dirty = true;
            }
        }

        if !finished && !paused {
            if let Some(cur) = steps.get(step_idx) {
                if phase == 5 && sfx_played_key != (step_idx, 5) {
                    sfx_played_key = (step_idx, 5);
                    let muted = bgm.is_muted();
                    if cur.is_tera {
                        play_sfx(SfxKind::Tera, muted);
                    } else if cur.is_status {
                        play_sfx(SfxKind::Status, muted);
                    } else if cur.dmg > 0 {
                        let kind = if cur.crit {
                            SfxKind::Crit
                        } else if cur.eff >= 1.9 {
                            SfxKind::HitSuper
                        } else if cur.eff <= 0.51 {
                            SfxKind::HitResist
                        } else {
                            SfxKind::HitNormal
                        };
                        play_sfx(kind, muted);
                        if cur.hp1_after == 0 || cur.hp2_after == 0 {
                            play_sfx(SfxKind::Faint, muted);
                        }
                    } else {
                        play_sfx(SfxKind::HitResist, muted);
                    }
                }
            }
        }

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        {
                            break;
                        }
                        match k.code {
                            KeyCode::Char(' ') => {
                                paused = !paused;
                                phase_timer = Instant::now();
                            }
                            KeyCode::Up | KeyCode::Char('w') | KeyCode::Char('W') => {
                                auto_follow = false;
                                scroll_offset = scroll_offset.saturating_add(1);
                            }
                            KeyCode::Down | KeyCode::Char('s') | KeyCode::Char('S') => {
                                scroll_offset = scroll_offset.saturating_sub(1);
                                if scroll_offset == 0 {
                                    auto_follow = true;
                                }
                            }
                            KeyCode::Right | KeyCode::Char('n') | KeyCode::Char('N') => {
                                if !steps.is_empty() {
                                    if finished {
                                        finished = false;
                                        step_idx = 0;
                                        phase = 5;
                                    } else if step_idx + 1 < steps.len() {
                                        step_idx += 1;
                                        phase = 5;
                                    } else {
                                        finished = true;
                                        phase = 6;
                                    }
                                    phase_timer = Instant::now();
                                    if auto_follow {
                                        scroll_offset = 0;
                                    }
                                }
                            }
                            KeyCode::Left | KeyCode::Char('b') | KeyCode::Char('B') => {
                                if !steps.is_empty() {
                                    finished = false;
                                    step_idx = step_idx.saturating_sub(1);
                                    phase = 5;
                                    phase_timer = Instant::now();
                                }
                            }
                            KeyCode::Char('r') | KeyCode::Char('R') => {
                                step_idx = 0;
                                phase = 0;
                                finished = steps.is_empty();
                                celebration_shown = false;
                                finish_at = None;
                                paused = false;
                                auto_follow = true;
                                scroll_offset = 0;
                                phase_timer = Instant::now();
                                sfx_played_key = (usize::MAX, usize::MAX);
                            }
                            KeyCode::Char('v') | KeyCode::Char('V') => {
                                let total_turns = steps.last().map(|s| s.turn).unwrap_or(1);
                                match show_vs_celebration(&mut out, f1, f2, winner, analytics, total_turns) {
                                    CelebAction::Replay => {
                                        step_idx = 0;
                                        phase = 0;
                                        finished = steps.is_empty();
                                        celebration_shown = false;
                                        finish_at = None;
                                        paused = false;
                                        auto_follow = true;
                                        scroll_offset = 0;
                                        phase_timer = Instant::now();
                                        sfx_played_key = (usize::MAX, usize::MAX);
                                        full_clear = true;
                                    }
                                    CelebAction::Inspect => {
                                        full_clear = true;
                                    }
                                    CelebAction::Quit => break,
                                }
                            }
                            KeyCode::Char('m') | KeyCode::Char('M') => {
                                bgm.toggle_mute();
                            }
                            KeyCode::Char('t') | KeyCode::Char('T') => {
                                let was_m = bgm.is_muted();
                                bgm.stop();
                                track = track.next();
                                bgm = BgmPlayer::start(track, was_m);
                            }
                            KeyCode::Char('+') | KeyCode::Char('=') => {
                                spd_i = (spd_i + 1).min(speeds.len() - 1);
                            }
                            KeyCode::Char('-') | KeyCode::Char('_') => {
                                spd_i = spd_i.saturating_sub(1);
                            }
                            _ => {}
                        }
                        ui_dirty = true;
                    }
                    Event::Resize(_, _) => {
                        cache_key = (0, 0, SpriteTint::None, SpriteTint::None);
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
        let tel_cw: usize = if show_tel {
            if tw >= 165 { 36 } else { 32 }
        } else {
            0
        };
        let tel_in: usize = if show_tel { tel_cw + 2 } else { 0 };

        let total_w = if is_micro {
            tw.max(20)
        } else if show_tel {
            tw.saturating_sub(4).clamp(116, 184)
        } else if tw <= 72 {
            tw.saturating_sub(2).max(34)
        } else {
            tw.saturating_sub(4).clamp(68, 118)
        };

        let left_in = if show_tel {
            total_w.saturating_sub(tel_in + 3)
        } else {
            total_w.saturating_sub(2)
        };
        let cw = left_in.saturating_sub(2).max(16);
        let is_wide = cw >= 78;
        let is_big = cw >= 108 && th >= 32;

        let (hp1, hp2, st1, st2, it1, it2, stg1, stg2, tera1, tera2, field, logged_count) =
            if steps.is_empty() {
                (
                    f1.max_hp, f2.max_hp, VsStatus::None, VsStatus::None, f1.item, f2.item,
                    [0; 5], [0; 5], false, false, FieldState::default(), 0,
                )
            } else if finished {
                let last = steps.last().unwrap();
                (
                    last.hp1_after, last.hp2_after, last.st1, last.st2, last.it1, last.it2,
                    last.stg1, last.stg2, last.tera1, last.tera2, last.field, steps.len(),
                )
            } else {
                let cur = &steps[step_idx];
                if phase >= 5 {
                    (
                        cur.hp1_after, cur.hp2_after, cur.st1, cur.st2, cur.it1, cur.it2,
                        cur.stg1, cur.stg2, cur.tera1, cur.tera2, cur.field, step_idx + 1,
                    )
                } else {
                    (
                        cur.hp1_before, cur.hp2_before, cur.st1, cur.st2, cur.it1, cur.it2,
                        cur.stg1, cur.stg2, cur.tera1, cur.tera2, cur.field, step_idx + 1,
                    )
                }
            };

        let shake_dx: i32 = if !finished && !paused && phase == 5 {
            if let Some(cur) = steps.get(step_idx) {
                if cur.dmg > 0 && (cur.crit || cur.eff >= 3.9) {
                    let ms = phase_timer.elapsed().as_millis();
                    if ms < 55 { -2 } else if ms < 110 { 2 } else if ms < 165 { -1 } else { 0 }
                } else {
                    0
                }
            } else {
                0
            }
        } else {
            0
        };
        if shake_dx != prev_shake {
            prev_shake = shake_dx;
            full_clear = true;
            ui_dirty = true;
        }

        let base_col0 = (if is_micro {
            0
        } else if tw > total_w + 1 {
            (tw - total_w) / 2
        } else {
            0
        } + 1) as i32;
        let max_col0 = (tw.saturating_sub(total_w) + 1).max(1) as i32;
        let col0 = (base_col0 + shake_dx).clamp(1, max_col0) as usize;

        let log_view_rows: usize = if is_micro {
            2
        } else if is_big {
            8
        } else if th >= 34 {
            6
        } else if th >= 26 {
            4
        } else {
            3
        };
        let hud_overhead: usize = if is_wide { 12 } else { 11 };
        let max_sp_rows: usize = if is_big {
            th.saturating_sub(hud_overhead + log_view_rows).clamp(8, 24)
        } else if is_wide {
            th.saturating_sub(hud_overhead + log_view_rows).clamp(6, 18)
        } else if is_micro {
            th.saturating_sub(9 + log_view_rows).clamp(3, 6)
        } else {
            th.saturating_sub(11 + log_view_rows).clamp(5, 14)
        };

        let vs_w_slot = if cw >= 60 { 15 } else if cw >= 42 { 11 } else if cw >= 28 { 6 } else { 2 };
        let slot_w = cw.saturating_sub(vs_w_slot + 2) / 2;
        let use_gfx = gfx_proto.is_some() && !is_micro && slot_w >= 12 && max_sp_rows >= 5;

        let (t1, t2) = (state_tint(st1, tera1), state_tint(st2, tera2));
        let cur_key = (tw, th, t1, t2);
        if cache_key != cur_key {
            let dims_changed = cache_key.0 != tw || cache_key.1 != th;
            cache_key = cur_key;
            if use_gfx {
                let (is_kitty, is_sixel) = gfx_proto.unwrap();
                let ((c1, r1, g1), (c2, r2, g2)) = thread::scope(|s| {
                    let j1 = s.spawn(|| bake_fighter_gfx(&raw1, slot_w, max_sp_rows, f1.height_m, t1, is_kitty, is_sixel, 78));
                    let j2 = s.spawn(|| bake_fighter_gfx(&raw2, slot_w, max_sp_rows, f2.height_m, t2, is_kitty, is_sixel, 79));
                    (j1.join().unwrap(), j2.join().unwrap())
                });
                uc1 = c1;
                ur1 = r1;
                gfx1_frames = g1;
                uc2 = c2;
                ur2 = r2;
                gfx2_frames = g2;
            } else {
                let q_slot = slot_w.max(6);
                q1_frames = bake_vs_quad_frames(&raw1, q_slot, max_sp_rows, f1.height_m, t1);
                q2_frames = bake_vs_quad_frames(&raw2, q_slot, max_sp_rows, f2.height_m, t2);
            }
            if dims_changed {
                f1_idx = 0;
                f2_idx = 0;
                full_clear = true;
            }
            next_f1 = now;
            next_f2 = now;
            ui_dirty = true;
            p1_dirty = true;
            p2_dirty = true;
        }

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
        if p1_pose_changed {
            prev_p1_pose = p1_pose;
            p1_dirty = true;
            if !use_gfx {
                ui_dirty = true;
            }
        }
        if p2_pose_changed {
            prev_p2_pose = p2_pose;
            p2_dirty = true;
            if !use_gfx {
                ui_dirty = true;
            }
        }

        if now >= next_f1 {
            let len = if use_gfx { gfx1_frames.len() } else { q1_frames.len() };
            if len > 1 && !hide1 {
                f1_idx = (f1_idx + 1) % len;
                let d = if use_gfx { gfx1_frames[f1_idx].1 } else { q1_frames[f1_idx].2 };
                next_f1 = now + Duration::from_millis(d.clamp(40, 220));
                p1_dirty = true;
                if !use_gfx {
                    ui_dirty = true;
                }
            } else {
                next_f1 = now + Duration::from_millis(120);
            }
        }
        if now >= next_f2 {
            let len = if use_gfx { gfx2_frames.len() } else { q2_frames.len() };
            if len > 1 && !hide2 {
                f2_idx = (f2_idx + 1) % len;
                let d = if use_gfx { gfx2_frames[f2_idx].1 } else { q2_frames[f2_idx].2 };
                next_f2 = now + Duration::from_millis(d.clamp(40, 220));
                p2_dirty = true;
                if !use_gfx {
                    ui_dirty = true;
                }
            } else {
                next_f2 = now + Duration::from_millis(120);
            }
        }

        if !ui_dirty && !p1_dirty && !p2_dirty && !full_clear {
            continue;
        }

        let arena_start_idx: usize = if is_wide { 5 } else { 4 };
        let arena_start_row: usize = 2 + arena_start_idx;
        let arena_h = if use_gfx {
            max_sp_rows
        } else {
            let l1_h = q1_frames.get(f1_idx % q1_frames.len().max(1)).map(|(_, l, _)| l.len()).unwrap_or(3);
            let l2_h = q2_frames.get(f2_idx % q2_frames.len().max(1)).map(|(_, l, _)| l.len()).unwrap_or(3);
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
            vs_emblem(vs_w_slot + 2, arena_h)
        } else {
            let w1 = q1_frames.get(f1_idx % q1_frames.len().max(1)).map(|(w, _, _)| *w).unwrap_or(6);
            let w2 = q2_frames.get(f2_idx % q2_frames.len().max(1)).map(|(w, _, _)| *w).unwrap_or(6);
            let avail_mid = cw.saturating_sub(w1 + w2 + 2);
            if w1 + w2 + 2 > cw {
                (0, vec![])
            } else if avail_mid < 6 {
                (2, vec!["VS"])
            } else {
                vs_emblem(avail_mid, arena_h)
            }
        };

        if ui_dirty {
            let state_str = if finished {
                format!("WINNER: {}", winner)
            } else if paused {
                format!("PAUSED {}/{}", step_idx + 1, steps.len())
            } else {
                format!("{:.1}x Move {}/{}", speeds[spd_i], step_idx + 1, steps.len())
            };
            let bgm_s = if bgm.is_muted() { "BGM:OFF" } else { track.name() };
            let top_title = if is_micro {
                format!("{} | Q", state_str)
            } else if is_wide {
                format!("PRO VS BROADCAST  |  {}  |  WTH: {}  |  {}", state_str, field.weather.tag(), bgm_s)
            } else {
                format!("PRO VS | {} | Q", state_str)
            };

            let mut left_rows: Vec<PaneRow> = Vec::new();
            left_rows.push(PaneRow::Text(center_str(&top_title, cw).truecolor(gold.0, gold.1, gold.2).bold().to_string()));
            left_rows.push(PaneRow::Sep);

            if is_wide {
                let side_w = (cw.saturating_sub(4)) / 2;
                let mid_sp = cw.saturating_sub(side_w * 2);
                let n1 = fmt_hud_name(&f1.name, f1.height_m, st1, tera1, side_w);
                let n2 = fmt_hud_name(&f2.name, f2.height_m, st2, tera2, side_w);
                left_rows.push(PaneRow::Text(format!(
                    "{}{}{}",
                    n1.truecolor(f1.color.0, f1.color.1, f1.color.2).bold(),
                    " ".repeat(mid_sp),
                    n2.truecolor(f2.color.0, f2.color.1, f2.color.2).bold()
                )));

                let (hp1_s, hp2_s) = (format!("{}/{}", hp1, f1.max_hp), format!("{}/{}", hp2, f2.max_hp));
                let hp_w = (if is_big { 22 } else { 15 }).min(side_w.saturating_sub(6 + hp1_s.len().max(hp2_s.len())).max(6));
                let h1_draw = format!("HP {} {}", hp_bar(hp1, f1.max_hp, hp_w), hp1_s);
                let h2_draw = format!("HP {} {}", hp_bar(hp2, f2.max_hp, hp_w), hp2_s);
                let (h1_vis, h2_vis) = (6 + hp_w + hp1_s.len(), 6 + hp_w + hp2_s.len());
                left_rows.push(PaneRow::Text(format!(
                    "{}{}{}{}{}",
                    h1_draw,
                    " ".repeat(side_w.saturating_sub(h1_vis)),
                    " ".repeat(mid_sp),
                    h2_draw,
                    " ".repeat(side_w.saturating_sub(h2_vis))
                )));

                let t1_info = format!("{} | {} | {} {}", f1.types.join("/"), f1.ability, it1.tag(), format_stages(&stg1));
                let t2_info = format!("{} | {} | {} {}", f2.types.join("/"), f2.ability, it2.tag(), format_stages(&stg2));
                left_rows.push(PaneRow::Text(format!(
                    "{}{}{}",
                    pad_right(&t1_info, side_w).dimmed(),
                    " ".repeat(mid_sp),
                    pad_right(&t2_info, side_w).dimmed()
                )));
            } else {
                let (hp1_s, hp2_s) = (format!("{}/{}", hp1, f1.max_hp), format!("{}/{}", hp2, f2.max_hp));
                let max_hp_s = hp1_s.len().max(hp2_s.len());
                let hp_w = (if is_micro { 4 } else if cw >= 48 { 12 } else { 7 })
                    .min(cw.saturating_sub(max_hp_s + 10).max(3));
                let name_w = cw.saturating_sub(hp_w + 4 + max_hp_s).max(6);
                let n1 = fmt_hud_name(&f1.name, f1.height_m, st1, tera1, name_w);
                let n2 = fmt_hud_name(&f2.name, f2.height_m, st2, tera2, name_w);
                let (p1_vis, p2_vis) = (name_w + hp_w + 4 + hp1_s.len(), name_w + hp_w + 4 + hp2_s.len());
                left_rows.push(PaneRow::Text(format!(
                    "{} {} {}{}",
                    n1.truecolor(f1.color.0, f1.color.1, f1.color.2).bold(),
                    hp_bar(hp1, f1.max_hp, hp_w),
                    hp1_s,
                    " ".repeat(cw.saturating_sub(p1_vis))
                )));
                left_rows.push(PaneRow::Text(format!(
                    "{} {} {}{}",
                    n2.truecolor(f2.color.0, f2.color.1, f2.color.2).bold(),
                    hp_bar(hp2, f2.max_hp, hp_w),
                    hp2_s,
                    " ".repeat(cw.saturating_sub(p2_vis))
                )));
            }

            if use_gfx {
                for _ in 0..arena_h {
                    left_rows.push(PaneRow::Text(String::new()));
                }
            } else {
                let (w1, l1, _) = &q1_frames[f1_idx % q1_frames.len().max(1)];
                let (w2, l2, _) = &q2_frames[f2_idx % q2_frames.len().max(1)];
                let avail = cw.saturating_sub(*w1 + *w2 + vs_w);
                let left_m = (avail / 4 + sh1).min(avail);
                let right_m = (avail / 4 + sh2).min(avail.saturating_sub(left_m));
                let mid_tot = avail.saturating_sub(left_m + right_m);
                let (m1, m2, vs_top) = (
                    mid_tot / 2,
                    mid_tot - mid_tot / 2,
                    arena_h.saturating_sub(vs_rows.len()) / 2,
                );
                for r in 0..arena_h {
                    let (t1_r, t2_r) = (arena_h.saturating_sub(l1.len()), arena_h.saturating_sub(l2.len()));
                    let s1 = if hide1 || r < t1_r { " ".repeat(*w1) } else { l1[r - t1_r].clone() };
                    let s2 = if hide2 || r < t2_r { " ".repeat(*w2) } else { l2[r - t2_r].clone() };
                    let mid = if vs_w > 0 && r >= vs_top && r < vs_top + vs_rows.len() {
                        vs_rows[r - vs_top].truecolor(gold.0, gold.1, gold.2).bold().to_string()
                    } else {
                        " ".repeat(vs_w)
                    };
                    left_rows.push(PaneRow::Text(format!(
                        "{}{}{}{}{}{}{}",
                        " ".repeat(left_m),
                        s1,
                        " ".repeat(m1),
                        mid,
                        " ".repeat(m2),
                        s2,
                        " ".repeat(right_m)
                    )));
                }
            }

            let (fx_txt, fx_col) = if finished {
                let col = if win_flash { (90, 235, 115) } else { gold };
                (
                    center_str(
                        &format!(
                            "★ WINNER: {} ({} turns) — Press [V] for Trophy Console ★",
                            winner,
                            steps.last().map(|s| s.turn).unwrap_or(1)
                        ),
                        cw,
                    ),
                    col,
                )
            } else if let Some(cur) = steps.get(step_idx) {
                let txt = if phase < 5 {
                    fx_projectile(&cur.move_name, &cur.move_type, cur.is_status, cur.p1_attacks, phase, cw)
                } else if cur.dmg > 0 {
                    center_str(&format!("✖  -{} HP!{}  ✖", cur.dmg, if cur.crit { " CRIT!" } else { "" }), cw)
                } else {
                    center_str("✦ EFFECT ✦", cw)
                };
                let c = if phase >= 5 && cur.dmg > 0 { (255, 95, 95) } else { type_rgb(&cur.move_type) };
                (txt, c)
            } else {
                (String::new(), gold)
            };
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
            if scroll_offset > max_scroll {
                scroll_offset = max_scroll;
            }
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
            let ctrl_bar = if cw >= 82 {
                "[SPC] Pause  [↑/↓] Log  [←/→] Step  [R] Replay  [V] Trophy  [M] BGM  [T] Track  [+/-] Spd  [Q] Quit"
            } else if cw >= 48 {
                "[SPC]P [W/S]Log [N/B]Step [V]Trophy [M]BGM [Q]Quit"
            } else {
                "[SPC]P [V]Win [R]Rep [Q]Quit"
            };
            left_rows.push(PaneRow::Text(center_str(ctrl_bar, cw).truecolor(175, 200, 225).to_string()));

            let bv = "│".truecolor(gold.0, gold.1, gold.2).to_string();
            let mid_col = col0 + 1 + left_in;
            let vs_col = col0 + 2 + cw.saturating_sub(vs_w) / 2;
            let vs_top = arena_h.saturating_sub(vs_rows.len()) / 2;

            if show_tel {
                let mut right_rows = build_telemetry_rows(
                    f1, f2, hp1, hp2, st1, st2, it1, it2, stg1, stg2, tera1, tera2, field,
                    steps.get(step_idx), tel_cw,
                );
                let total_rows = left_rows.len();
                right_rows.truncate(total_rows);
                while right_rows.len() < total_rows {
                    right_rows.push(PaneRow::Text(" ".repeat(tel_cw)));
                }

                let top = format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(gold.0, gold.1, gold.2);
                buf.push_str(&format!("\x1b[1;{}H{}", col0, top));
                for i in 0..total_rows {
                    let r1 = 2 + i;
                    let is_arena_row = use_gfx && i >= arena_start_idx && i < arena_start_idx + arena_h;
                    if is_arena_row {
                        let ar = i - arena_start_idx;
                        buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                        if vs_w > 0 && ar >= vs_top && ar < vs_top + vs_rows.len() {
                            buf.push_str(&format!(
                                "\x1b[{};{}H{}",
                                r1,
                                vs_col,
                                vs_rows[ar - vs_top].truecolor(gold.0, gold.1, gold.2).bold()
                            ));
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
                            buf.push_str(&format!(
                                "\x1b[{};{}H{}",
                                r1,
                                vs_col,
                                vs_rows[ar - vs_top].truecolor(gold.0, gold.1, gold.2).bold()
                            ));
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
            let p2_slot_col = col0 + 2 + cw.saturating_sub(slot_w);

            if p1_dirty {
                if p1_pose_changed && !full_clear {
                    if is_kitty {
                        buf.push_str("\x1b_Ga=d,d=i,i=78,q=2\x1b\\");
                    }
                    let blanks = " ".repeat(slot_w);
                    for ar in 0..arena_h {
                        buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + ar, p1_slot_col, blanks));
                    }
                }
                if !hide1 && !gfx1_frames.is_empty() {
                    let base_x = p1_slot_col + slot_w.saturating_sub(uc1) / 2;
                    let p1_x = (base_x + sh1).min(p1_slot_col + slot_w.saturating_sub(uc1));
                    let p1_y = arena_start_row + arena_h.saturating_sub(ur1);
                    let (payload, _) = &gfx1_frames[f1_idx % gfx1_frames.len()];
                    buf.push_str(&format!("\x1b[{};{}H{}", p1_y, p1_x, payload));
                }
                p1_dirty = false;
            }
            if p2_dirty {
                if p2_pose_changed && !full_clear {
                    if is_kitty {
                        buf.push_str("\x1b_Ga=d,d=i,i=79,q=2\x1b\\");
                    }
                    let blanks = " ".repeat(slot_w);
                    for ar in 0..arena_h {
                        buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + ar, p2_slot_col, blanks));
                    }
                }
                if !hide2 && !gfx2_frames.is_empty() {
                    let base_x = p2_slot_col + slot_w.saturating_sub(uc2) / 2;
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
    bgm.stop();
}

fn short_stat(s: &str) -> &'static str {
    match s.to_lowercase().as_str() {
        "hp" => "HP",
        "attack" => "ATK",
        "defense" => "DEF",
        "sp. atk" => "SP.ATK",
        "sp. def" => "SP.DEF",
        "speed" => "SPEED",
        _ => "STAT",
    }
}

fn push_wrapped_row(
    out: &mut Vec<String>,
    margin: &str,
    text: &str,
    col: Rgb,
    is_bold: bool,
    cw: usize,
    gold: Rgb,
) {
    let bv = "│".truecolor(gold.0, gold.1, gold.2);
    for line in wrap_text(text, cw) {
        let p = pad_right(&line, cw);
        let s = if is_bold {
            p.truecolor(col.0, col.1, col.2).bold()
        } else {
            p.truecolor(col.0, col.1, col.2)
        };
        out.push(format!("{}{} {} {}", margin, bv, s, bv));
    }
}

#[allow(clippy::too_many_arguments)]
fn build_vs_sprite_lines(
    l1: &str,
    w1: usize,
    lines1: &[String],
    c1: Rgb,
    l2: &str,
    w2: usize,
    lines2: &[String],
    c2: Rgb,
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
            let s1 = if r < p1_top {
                " ".repeat(cell1)
            } else {
                let lp = (cell1.saturating_sub(w1)) / 2;
                format!(
                    "{}{}{}",
                    " ".repeat(lp),
                    lines1[r - p1_top],
                    " ".repeat(cell1.saturating_sub(w1 + lp))
                )
            };
            let s2 = if r < p2_top {
                " ".repeat(cell2)
            } else {
                let lp = (cell2.saturating_sub(w2)) / 2;
                format!(
                    "{}{}{}",
                    " ".repeat(lp),
                    lines2[r - p2_top],
                    " ".repeat(cell2.saturating_sub(w2 + lp))
                )
            };
            let mid = if r >= vs_start && r < vs_start + vs_badge.len() {
                vs_badge[r - vs_start].truecolor(gold.0, gold.1, gold.2).bold().to_string()
            } else {
                " ".repeat(vs_w)
            };
            out.push(format!("{}{}  {}  {}", margin, s1, mid, s2));
        }
        out.push(String::new());
    } else {
        let (_, stack_badge) = vs_emblem(tw.saturating_sub(4), 7);
        out.push(center_str(l1, tw).truecolor(c1.0, c1.1, c1.2).bold().to_string());
        out.push(String::new());
        let lp1 = " ".repeat(tw.saturating_sub(w1) / 2);
        for l in lines1 {
            out.push(format!("{}{}", lp1, l));
        }
        out.push(String::new());
        for row in stack_badge {
            out.push(center_str(row, tw).truecolor(gold.0, gold.1, gold.2).bold().to_string());
        }
        out.push(String::new());
        out.push(center_str(l2, tw).truecolor(c2.0, c2.1, c2.2).bold().to_string());
        out.push(String::new());
        let lp2 = " ".repeat(tw.saturating_sub(w2) / 2);
        for l in lines2 {
            out.push(format!("{}{}", lp2, l));
        }
        out.push(String::new());
    }
    out
}

pub fn run_vs_mode(
    p1_name: &str,
    p2_name: &str,
    play_audio: bool,
    animate: bool,
    infinite: bool,
    shiny: bool,
    hd_mode: bool,
) {
    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.yellow} Loading Pro builds, Natures, EVs & optimal movesets...")
            .unwrap(),
    );
    pb.enable_steady_tick(Duration::from_millis(80));

    let (d1, d2) = thread::scope(|s| {
        let (h1, h2) = (
            s.spawn(|| fetch_pokemon(p1_name, false)),
            s.spawn(|| fetch_pokemon(p2_name, false)),
        );
        (h1.join().ok().flatten(), h2.join().ok().flatten())
    });
    let (Some(d1), Some(d2)) = (d1, d2) else {
        pb.finish_and_clear();
        eprintln!(
            "  {}",
            "Could not load one or both Pokemon/forms for VS mode.".red().bold()
        );
        return;
    };

    let (f1, f2) = thread::scope(|s| {
        let (h1, h2) = (s.spawn(|| build_vs_fighter(&d1)), s.spawn(|| build_vs_fighter(&d2)));
        (h1.join().unwrap(), h2.join().unwrap())
    });
    let (steps, end_hp1, end_hp2, winner, analytics) = simulate_full_battle(f1.clone(), f2.clone());
    pb.finish_and_clear();

    let audio_h = if play_audio {
        spawn_play_cry(
            d1["id"].as_i64().unwrap_or(0),
            d1["raw_slug"].as_str().unwrap_or(&f1.name).to_string(),
            d1["cry_url"].as_str().unwrap_or("").to_string(),
        )
    } else {
        None
    };

    if animate || infinite {
        play_animated_vs(&d1, &d2, &f1, &f2, &steps, &winner, &analytics, infinite, shiny, play_audio);
        println!(
            "\n  {}",
            format!("PRO VS BATTLE TRANSCRIPT: {} vs {} (Winner: {})", f1.name, f2.name, winner)
                .truecolor(255, 215, 70)
                .bold()
        );
        for st in &steps {
            println!("  {}", st.log_text.truecolor(st.col.0, st.col.1, st.col.2));
        }
        println!();
        if let Some(h) = audio_h {
            let _ = h.join();
        }
        return;
    }

    let (tw, th) = term_dims();
    let inner_w = if tw >= 120 {
        tw.saturating_sub(6).clamp(96, 180)
    } else {
        tw.saturating_sub(5).clamp(26, 96)
    };
    let (cw, gold) = (inner_w - 2, (255, 215, 70));
    let margin = " ".repeat(if tw > inner_w + 4 { (tw - (inner_w + 2)) / 2 } else { 1 });
    let bv = "│".truecolor(gold.0, gold.1, gold.2);

    let title_text = format!(
        "PRO COMPETITIVE VS ARENA: {} ({}) VS {} ({})",
        f1.name,
        f1.types.join("/"),
        f2.name,
        f2.types.join("/")
    );
    let title_lines: Vec<String> = wrap_text(&title_text, inner_w + 2)
        .into_iter()
        .map(|l| format!("{}{}", margin, center_str(&l, inner_w + 2).truecolor(gold.0, gold.1, gold.2).bold()))
        .collect();

    let empty = Vec::new();
    let s1: Vec<(String, i32)> = d1["stats"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|s| Some((s[0].as_str()?.into(), s[1].as_i64()? as i32)))
        .collect();
    let s2: Vec<(String, i32)> = d2["stats"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|s| Some((s[0].as_str()?.into(), s[1].as_i64()? as i32)))
        .collect();

    let mut box_lines: Vec<String> = Vec::new();
    box_lines.push(format!("{}{}", margin, format!("╭{}╮", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    let sw = if cw >= 66 { (cw - 6) / 2 } else { (cw - 4) / 2 };
    let n1_lbl = if cw >= 66 { format!("{} ({})", f1.name, detect_archetype(&s1)) } else { f1.name.clone() };
    let n2_lbl = if cw >= 66 { format!("{} ({})", f2.name, detect_archetype(&s2)) } else { f2.name.clone() };
    box_lines.push(format!(
        "{}{} {}{}{} {}",
        margin,
        bv,
        pad_right(&n1_lbl, sw).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(),
        center_str("VS", cw - sw * 2).truecolor(gold.0, gold.1, gold.2).bold(),
        pad_left(&n2_lbl, sw).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(),
        bv
    ));
    push_wrapped_row(&mut box_lines, &margin, &format!("P1 BUILD: {} | {} | {} | {} | Tera {}", f1.nature, f1.ev_tag, f1.item.tag(), f1.ability, f1.tera_type), (165, 220, 255), false, cw, gold);
    push_wrapped_row(&mut box_lines, &margin, &format!("P2 BUILD: {} | {} | {} | {} | Tera {}", f2.nature, f2.ev_tag, f2.item.tag(), f2.ability, f2.tera_type), (255, 195, 165), false, cw, gold);
    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));

    let (mut bst1, mut bst2, mut w1, mut w2) = (0, 0, 0, 0);
    for i in 0..s1.len().min(s2.len()) {
        let (v1, v2) = (s1[i].1, s2[i].1);
        bst1 += v1;
        bst2 += v2;
        if v1 > v2 { w1 += 1; } else if v2 > v1 { w2 += 1; }
        let lbl = short_stat(&s1[i].0);
        if cw >= 44 {
            let bw = ((cw - 20) / 2).clamp(4, 34);
            let ex = cw.saturating_sub(20 + bw * 2);
            let (c1f, c2f) = (
                ((v1 as f32 / 255.0) * bw as f32).round().min(bw as f32) as usize,
                ((v2 as f32 / 255.0) * bw as f32).round().min(bw as f32) as usize,
            );
            let b1 = format!("{}{}", "█".repeat(c1f).truecolor(f1.color.0, f1.color.1, f1.color.2), "░".repeat(bw - c1f).truecolor(55, 55, 65));
            let b2 = format!("{}{}", "█".repeat(c2f).truecolor(f2.color.0, f2.color.1, f2.color.2), "░".repeat(bw - c2f).truecolor(55, 55, 65));
            box_lines.push(format!("{}{} {} {:>3} {} vs {} {:<3}{} {}", margin, bv, pad_right(lbl, 7).bold(), v1, b1, b2, v2, " ".repeat(ex), bv));
        } else {
            let d = if v1 > v2 { format!("P1 +{}", v1 - v2) } else if v2 > v1 { format!("P2 +{}", v2 - v1) } else { "TIE".into() };
            box_lines.push(format!("{}{} {} {:>3} vs {:<3} {} {}", margin, bv, pad_right(lbl, 7).bold(), v1, v2, pad_right(&d, cw.saturating_sub(19)), bv));
        }
    }

    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    push_wrapped_row(&mut box_lines, &margin, &format!("BST: {} ({}) vs {} ({}) | Stat Wins: {}-{}", f1.name, bst1, f2.name, bst2, w1, w2), (255, 235, 140), true, cw, gold);
    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    for st in &steps {
        push_wrapped_row(&mut box_lines, &margin, &st.log_text, st.col, false, cw, gold);
    }

    let (pct1, pct2) = (
        ((end_hp1 as f32 / f1.max_hp as f32) * 100.0).round() as i32,
        ((end_hp2 as f32 / f2.max_hp as f32) * 100.0).round() as i32,
    );
    box_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    push_wrapped_row(
        &mut box_lines,
        &margin,
        &format!(
            "ANALYTICS: Total Dmg {} vs {} | Biggest Hit: {}'s {} (-{} HP) | Crits {}-{} | SE {}-{}",
            analytics.p1_dmg, analytics.p2_dmg, analytics.biggest_hit_by, analytics.biggest_hit_move,
            analytics.biggest_hit_dmg, analytics.p1_crits, analytics.p2_crits, analytics.p1_se, analytics.p2_se
        ),
        (140, 225, 255),
        false,
        cw,
        gold,
    );
    for (gl, vis) in render_vs_hp_timeline(&analytics.hp_timeline, f1.color, f2.color, cw) {
        let rp = cw.saturating_sub(vis);
        box_lines.push(format!("{}{} {}{} {}", margin, bv, gl, " ".repeat(rp), bv));
    }
    let hp_w = cw.saturating_sub(24).clamp(6, 42);
    let pad_e = cw.saturating_sub(24 + hp_w);
    box_lines.push(format!("{}{} {} {} {:>3}%{} {}", margin, bv, pad_right(&f1.name, 16).truecolor(f1.color.0, f1.color.1, f1.color.2).bold(), hp_bar(end_hp1, f1.max_hp, hp_w), pct1, " ".repeat(pad_e), bv));
    box_lines.push(format!("{}{} {} {} {:>3}%{} {}", margin, bv, pad_right(&f2.name, 16).truecolor(f2.color.0, f2.color.1, f2.color.2).bold(), hp_bar(end_hp2, f2.max_hp, hp_w), pct2, " ".repeat(pad_e), bv));
    push_wrapped_row(
        &mut box_lines,
        &margin,
        &format!("★ CHAMPION: {} (KO in {} turns | Tip: add --animate for Pro Broadcast & Trophy Screen!) ★", winner, steps.last().map(|s| s.turn).unwrap_or(1)),
        gold,
        true,
        cw,
        gold,
    );
    box_lines.push(format!("{}{}", margin, format!("╰{}╯", "─".repeat(inner_w)).truecolor(gold.0, gold.1, gold.2)));
    box_lines.push(String::new());

    let l1 = format!("[P1] {} ({:.1}m)", f1.name, f1.height_m);
    let l2 = format!("[P2] {} ({:.1}m)", f2.name, f2.height_m);

    println!();
    for l in &title_lines {
        println!("{}", l);
    }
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
        let slot_cols = if tw >= 120 {
            ((inner_w + 2).saturating_sub(24)) / 2
        } else if tw >= 76 {
            (tw.saturating_sub(20)) / 2
        } else {
            tw.saturating_sub(6)
        };
        let max_sp_h: usize = if th >= 50 { 22 } else if th >= 38 { 18 } else if th >= 28 { 15 } else { 12 };
        let b1 = bake_vs_quad_frames(&raw1, slot_cols.max(12), max_sp_h, f1.height_m, SpriteTint::None);
        let b2 = bake_vs_quad_frames(&raw2, slot_cols.max(12), max_sp_h, f2.height_m, SpriteTint::None);
        let (sp1, sp2) = (&b1[0], &b2[0]);
        for l in build_vs_sprite_lines(&l1, sp1.0, &sp1.1, f1.color, &l2, sp2.0, &sp2.1, f2.color, tw) {
            println!("{}", l);
        }
    }

    for l in &box_lines {
        println!("{}", l);
    }
    if let Some(h) = audio_h {
        let _ = h.join();
    }
}
