use std::collections::{HashMap, HashSet};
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
use image::{imageops::FilterType, DynamicImage, GenericImageView, Rgba, RgbaImage};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::{json, Value};

use crate::audio::{auto_select_track, play_defeat_dirge, play_victory_fanfare, BgmPlayer, BgmTrack};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_opaque, fetch_animated_form_frames, render_image_halfblock,
    scale_pixel_art_for_gfx,
};
use crate::modes::{catch_pokemon, load_box_names};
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

const STAPLE_SLUGS: &[&str] = &[
    "flare-blitz", "v-create", "pyro-ball", "sacred-fire", "fire-punch", "flamethrower", "fire-blast", "overheat", "heat-wave", "will-o-wisp",
    "wave-crash", "liquidation", "waterfall", "surging-strikes", "aqua-jet", "origin-pulse", "hydro-pump", "surf", "scald",
    "wood-hammer", "power-whip", "leaf-blade", "horn-leech", "flower-trick", "leaf-storm", "energy-ball", "giga-drain", "spore", "leech-seed", "synthesis",
    "volt-tackle", "fusion-bolt", "plasma-fists", "wild-charge", "thunder-punch", "electro-drift", "thunderbolt", "thunder", "volt-switch", "thunder-wave",
    "glacial-lance", "icicle-crash", "ice-spinner", "ice-punch", "ice-shard", "ice-beam", "blizzard", "freeze-dry", "aurora-veil",
    "close-combat", "high-jump-kick", "superpower", "collision-course", "sacred-sword", "drain-punch", "mach-punch", "aura-sphere", "focus-blast", "bulk-up",
    "gunk-shot", "poison-jab", "sludge-wave", "sludge-bomb", "toxic", "toxic-spikes",
    "headlong-rush", "precipice-blades", "earthquake", "high-horsepower", "earth-power", "spikes",
    "dragon-ascent", "brave-bird", "acrobatics", "dual-wingbeat", "oblivion-wing", "hurricane", "air-slash", "roost", "tailwind", "defog",
    "psychic-fangs", "zen-headbutt", "psystrike", "photon-geyser", "psychic", "psyshock", "calm-mind", "trick-room", "reflect", "light-screen",
    "megahorn", "first-impression", "leech-life", "x-scissor", "u-turn", "bug-buzz", "quiver-dance", "sticky-web",
    "head-smash", "diamond-storm", "stone-edge", "rock-slide", "power-gem", "stealth-rock",
    "poltergeist", "rage-fist", "spectral-thief", "shadow-claw", "shadow-sneak", "astral-barrage", "moongeist-beam", "shadow-ball",
    "outrage", "glaive-rush", "dragon-darts", "dragon-claw", "draco-meteor", "spacial-rend", "dynamax-cannon", "dragon-pulse", "dragon-dance",
    "wicked-blow", "kowtow-cleave", "knock-off", "crunch", "sucker-punch", "dark-pulse", "nasty-plot",
    "gigaton-hammer", "behemoth-blade", "sunsteel-strike", "meteor-mash", "iron-head", "bullet-punch", "make-it-rain", "flash-cannon",
    "play-rough", "spirit-break", "fleur-cannon", "moonblast", "dazzling-gleam", "moonlight",
    "extreme-speed", "double-edge", "body-slam", "rapid-spin", "quick-attack", "boomburst", "judgment", "hyper-voice", "swords-dance", "shell-smash", "recover", "soft-boiled", "slack-off", "protect",
];

fn cap_word(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
    }
}

fn title_slug(slug: &str) -> String {
    slug.split(['-', '_']).filter(|w| !w.is_empty()).map(cap_word).collect::<Vec<_>>().join(" ")
}

fn moves_cache_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_moves_cache.json");
    d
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

fn move_from_json(v: &Value) -> BattleMove {
    let dc = v["dc"].as_str().unwrap_or("physical");
    let pp = v["pp"].as_i64().unwrap_or(15).clamp(1, 40) as i32;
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
        healing: v["heal"].as_i64().unwrap_or(0) as i32,
        ailment: v["ail"].as_str().unwrap_or("").to_string(),
        target_self: v["self_t"].as_bool().unwrap_or(false),
        stat_changes,
    }
}

fn fetch_move_raw(slug: &str) -> Option<Value> {
    let url = format!("https://pokeapi.co/api/v2/move/{}", slug);
    for _ in 0..2 {
        if let Ok(resp) = ureq::get(&url).set("User-Agent", "pokefact/1.0").call() {
            if let Ok(j) = resp.into_json::<Value>() {
                let name = title_slug(j["name"].as_str().unwrap_or(slug));
                let mtype = cap_word(j["type"]["name"].as_str().unwrap_or("normal"));
                let dc = j["damage_class"]["name"].as_str().unwrap_or("physical");
                let power = j["power"].as_i64().unwrap_or(0);
                let acc = j["accuracy"].as_i64().unwrap_or(100);
                let pp = j["pp"].as_i64().unwrap_or(15).clamp(1, 40);
                let prio = j["priority"].as_i64().unwrap_or(0);
                let drain = j["meta"]["drain"].as_i64().unwrap_or(0);
                let heal = j["meta"]["healing"].as_i64().unwrap_or(0);
                let ail = j["meta"]["ailment"]["name"].as_str().filter(|&a| a != "none").unwrap_or("");
                let target = j["target"]["name"].as_str().unwrap_or("selected-pokemon");
                let self_t = matches!(target, "user" | "users-field" | "user-and-allies");
                let sc: Vec<Value> = j["stat_changes"].as_array().unwrap_or(&vec![]).iter().filter_map(|it| {
                    Some(json!([it["stat"]["name"].as_str()?, it["change"].as_i64()?]))
                }).collect();
                return Some(json!({
                    "name": name, "type": mtype, "dc": dc, "power": power, "acc": acc, "pp": pp,
                    "prio": prio, "drain": drain, "heal": heal, "ail": ail, "self_t": self_t, "sc": sc
                }));
            }
        }
    }
    None
}

fn fetch_moves_batch(slugs: &[String]) -> HashMap<String, BattleMove> {
    let mut cache = load_moves_cache();
    let missing: Vec<String> = slugs.iter().filter(|s| !s.is_empty() && !cache.contains_key(*s)).cloned().collect();
    if !missing.is_empty() {
        let fetched: Vec<(String, Value)> = thread::scope(|s| {
            let hs: Vec<_> = missing.iter().map(|sl| {
                let sl = sl.clone();
                s.spawn(move || fetch_move_raw(&sl).map(|v| (sl, v)))
            }).collect();
            hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
        });
        if !fetched.is_empty() {
            for (k, v) in fetched { cache.insert(k, v); }
            save_moves_cache(&cache);
        }
    }
    let mut out = HashMap::new();
    for sl in slugs {
        if let Some(v) = cache.get(sl) {
            out.insert(sl.clone(), move_from_json(v));
        }
    }
    out
}

pub fn fetch_move_detail(raw_slug: &str) -> Option<BattleMove> {
    let slug = raw_slug.trim().to_lowercase().replace([' ', '_'], "-");
    if slug.is_empty() { return None; }
    fetch_moves_batch(&[slug.clone()]).remove(&slug)
}

pub fn build_optimal_movepool(data: &Value, types: &[String], atk: i32, spa: i32, allow_gmax: bool) -> Vec<BattleMove> {
    let prefer_phys = atk >= spa;
    let mixed = (atk - spa).abs() <= 24;
    let raw_slug = data["raw_slug"].as_str().unwrap_or("");
    let learnset: Vec<String> = data["all_learnset"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_lowercase())).collect())
        .unwrap_or_default();
    let learn_set: HashSet<String> = learnset.iter().cloned().collect();

    let mut cand_slugs: Vec<String> = STAPLE_SLUGS.iter()
        .filter(|&&s| learn_set.contains(s))
        .map(|&s| s.to_string())
        .collect();
    if cand_slugs.len() < 8 {
        if let Some(lvls) = data["level_moves"].as_array() {
            for m in lvls.iter().rev() {
                if let Some(nm) = m[1].as_str() {
                    let sl = nm.to_lowercase().replace(' ', "-");
                    if !cand_slugs.contains(&sl) {
                        cand_slugs.push(sl);
                        if cand_slugs.len() >= 14 { break; }
                    }
                }
            }
        }
    }
    cand_slugs.truncate(16);

    let map = fetch_moves_batch(&cand_slugs);
    let mut pool: Vec<BattleMove> = cand_slugs.iter().filter_map(|s| map.get(s).cloned()).collect();
    let mut chosen: Vec<BattleMove> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();

    if allow_gmax {
        if let Some(pt) = types.first() {
            if let Some((gn, gt, gp)) = gmax_signature_move(raw_slug, pt) {
                used.insert(gn.to_string());
                chosen.push(BattleMove {
                    name: gn.to_string(), mtype: gt.to_string(), power: gp, accuracy: 100,
                    pp: 5, max_pp: 5, is_physical: prefer_phys, is_status: false, priority: 0,
                    drain: 0, healing: 0, ailment: String::new(), target_self: false, stat_changes: vec![],
                });
            }
        }
    }

    let score_atk = |m: &BattleMove, stab: bool| -> i32 {
        let mut sc = (m.power as f32 * (m.accuracy as f32 / 100.0)) as i32;
        if stab { sc += 45; }
        sc += if m.is_physical == prefer_phys { 35 } else if mixed { 10 } else { -40 };
        if m.drain > 0 { sc += 14; }
        if m.drain < 0 { sc -= 8; }
        if m.priority > 0 { sc += 16; }
        sc
    };

    for t in types {
        if chosen.len() >= 4 { break; }
        if let Some(idx) = pool.iter().enumerate()
            .filter(|(_, m)| !m.is_status && m.power > 0 && m.mtype.eq_ignore_ascii_case(t) && !used.contains(&m.name))
            .max_by_key(|(_, m)| score_atk(m, true))
            .map(|(i, _)| i)
        {
            let m = pool.remove(idx);
            used.insert(m.name.clone());
            chosen.push(m);
        }
    }

    let best_st_idx = pool.iter().enumerate()
        .filter(|(_, m)| m.is_status && !used.contains(&m.name))
        .max_by_key(|(_, m)| {
            let nl = m.name.to_lowercase();
            if nl == "stealth rock" || nl == "spikes" || nl == "sticky web" { 130 }
            else if m.healing > 0 { 115 }
            else if m.target_self && !m.stat_changes.is_empty() { 125 }
            else if m.ailment == "sleep" { 110 }
            else if m.ailment == "burn" || m.ailment == "paralysis" || m.ailment == "poison" { 95 }
            else if nl == "protect" || nl == "tailwind" || nl == "trick room" || nl == "reflect" || nl == "light screen" { 90 }
            else { 20 }
        })
        .map(|(i, _)| i);

    let target_atks = if best_st_idx.is_some() { 3 } else { 4 };
    while chosen.len() < target_atks {
        let best_i = pool.iter().enumerate()
            .filter(|(_, m)| !m.is_status && m.power > 0 && !used.contains(&m.name))
            .max_by_key(|(_, m)| {
                let stab = types.iter().any(|t| t.eq_ignore_ascii_case(&m.mtype));
                let dup = chosen.iter().any(|c| !c.is_status && c.mtype.eq_ignore_ascii_case(&m.mtype));
                score_atk(m, stab) + if dup { -35 } else { 15 }
            })
            .map(|(i, _)| i);
        let Some(bi) = best_i else { break; };
        let m = pool.remove(bi);
        used.insert(m.name.clone());
        chosen.push(m);
    }

    if chosen.len() < 4 {
        if let Some(si) = pool.iter().enumerate()
            .filter(|(_, m)| m.is_status && !used.contains(&m.name))
            .max_by_key(|(_, m)| if m.healing > 0 { 110 } else if m.target_self { 120 } else { 95 })
            .map(|(i, _)| i)
        {
            let m = pool.remove(si);
            used.insert(m.name.clone());
            chosen.push(m);
        }
    }

    let fb_types = ["Normal", "Fighting", "Dark", "Ground", "Ice", "Electric"];
    let mut fi = 0usize;
    while chosen.len() < 4 {
        let t = types.get(fi).map(|s| s.as_str()).unwrap_or(fb_types[fi % fb_types.len()]);
        fi += 1;
        let nm = signature_move_for_type(t, prefer_phys);
        let final_nm = if used.insert(nm.to_string()) { nm.to_string() } else { format!("Strike {}", chosen.len() + 1) };
        chosen.push(BattleMove {
            name: final_nm, mtype: t.to_string(), power: 85, accuracy: 100, pp: 15, max_pp: 15,
            is_physical: prefer_phys, is_status: false, priority: 0, drain: 0, healing: 0,
            ailment: String::new(), target_self: false, stat_changes: vec![],
        });
    }
    chosen
}

#[derive(Clone, Copy, PartialEq)]
enum Status { None, Burn, Paralyze, Sleep(u8), Poison(u8), Frostbite }

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Status::None => "",
            Status::Burn => " [BRN]",
            Status::Paralyze => " [PAR]",
            Status::Sleep(_) => " [SLP]",
            Status::Poison(_) => " [TOX]",
            Status::Frostbite => " [FRZ]",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Weather { None, Sun(u8), Rain(u8), Sand(u8), Snow(u8) }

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
enum Terrain { None, Electric(u8), Grassy(u8), Psychic(u8), Misty(u8) }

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

#[derive(Clone, Copy, PartialEq)]
enum CompItem {
    None, ChoiceBand, ChoiceSpecs, ChoiceScarf, LifeOrb, Leftovers,
    AssaultVest, FocusSash, HeavyDutyBoots, RockyHelmet, AirBalloon, SitrusBerry, ExpertBelt, WeaknessPolicy,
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
        if self.stealth_rock { p.push("SR".into()); }
        if self.spikes > 0 { p.push(format!("SPKx{}", self.spikes)); }
        if self.toxic_spikes > 0 { p.push(format!("TSPx{}", self.toxic_spikes)); }
        if self.sticky_web { p.push("WEB".into()); }
        if self.reflect > 0 { p.push(format!("REF({})", self.reflect)); }
        if self.light_screen > 0 { p.push(format!("LS({})", self.light_screen)); }
        if self.aurora_veil > 0 { p.push(format!("VEIL({})", self.aurora_veil)); }
        if self.tailwind > 0 { p.push(format!("TW({})", self.tailwind)); }
        if p.is_empty() { "Clean".into() } else { p.join(" ") }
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
        Self { weather: Weather::None, terrain: Terrain::None, trick_room: 0, p1: SideField::default(), p2: SideField::default() }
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

#[derive(Clone, Copy)]
struct Bag {
    hyper_potions: u32,
    max_potions: u32,
    full_restores: u32,
    revives: u32,
    max_elixirs: u32,
    x_attacks: u32,
    x_sp_atks: u32,
    x_speeds: u32,
    poke_balls: u32,
    great_balls: u32,
    ultra_balls: u32,
    quick_balls: u32,
    timer_balls: u32,
    master_balls: u32,
}

impl Bag {
    fn for_pro_battle(is_tower: bool) -> Self {
        Self {
            hyper_potions: if is_tower { 3 } else { 2 },
            max_potions: 1,
            full_restores: if is_tower { 2 } else { 1 },
            revives: if is_tower { 1 } else { 0 },
            max_elixirs: 1,
            x_attacks: 1,
            x_sp_atks: 1,
            x_speeds: 1,
            poke_balls: 5,
            great_balls: 3,
            ultra_balls: 3,
            quick_balls: 2,
            timer_balls: 2,
            master_balls: 1,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MenuPage {
    Main,
    Fight,
    BagItems,
    BagBalls,
    Team,
    Music,
}

#[derive(Clone, Copy, Default)]
struct MatchStats {
    turns: u32,
    dmg_dealt: i32,
    dmg_taken: i32,
    biggest_hit: i32,
    crits: u32,
    super_eff: u32,
    tera_used: bool,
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
    tera_type: String,
    terastallized: bool,
    ability: String,
    nature: &'static str,
    ev_tag: &'static str,
    item: CompItem,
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
    leech_seeded: bool,
    protected: bool,
    choice_lock: Option<String>,
    moves: Vec<BattleMove>,
    all_move_slugs: Vec<String>,
    move_pages: HashMap<usize, Vec<BattleMove>>,
    raw_frames: Vec<(DynamicImage, u64)>,
}

fn auto_build_profile(types: &[String], hp_b: i32, atk_b: i32, def_b: i32, spa_b: i32, spd_b: i32, spe_b: i32) -> (&'static str, &'static str, CompItem, [f32; 5]) {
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
    let item = if rock_weak && bulk >= 230 { CompItem::HeavyDutyBoots }
        else if bulk >= 295 { CompItem::Leftovers }
        else if def_b >= 115 { CompItem::RockyHelmet }
        else if bulk < 215 && spe_b >= 90 { CompItem::FocusSash }
        else if spe_b >= 70 && spe_b <= 96 && atk_b.max(spa_b) >= 105 { CompItem::ChoiceScarf }
        else if atk_b >= 115 && spa_b < 85 { CompItem::LifeOrb }
        else if spa_b >= 115 && atk_b < 85 { CompItem::ExpertBelt }
        else if spd_b >= 95 && atk_b.max(spa_b) >= 95 { CompItem::AssaultVest }
        else { CompItem::SitrusBerry };
    (nature, ev_tag, item, mults)
}

impl Fighter {
    fn build(data: Value, is_player: bool, shiny: bool, stat_mult: f32) -> Self {
        let id = data["id"].as_i64().unwrap_or(0);
        let name = data["name"].as_str().unwrap_or("POKEMON").to_string();
        let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
        let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();
        let height_m = data["height"].as_f64().unwrap_or(1.0) as f32;
        let is_gmax = data["is_gmax"].as_bool().unwrap_or(false);
        let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
        let tera_type = types.first().cloned().unwrap_or_else(|| "Normal".into());
        let ability = data["abilities"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("Inner Focus").replace(" (Hidden)", "");
        let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
        let color = if shiny { (255, 215, 70) } else { type_rgb(types.first().map(|s| s.as_str()).unwrap_or("cyan")) };

        let (hp_b, atk_b, def_b, spa_b, spd_b, spe_b) = (
            get_stat(&stats, "HP"), get_stat(&stats, "Attack"), get_stat(&stats, "Defense"),
            get_stat(&stats, "Sp. Atk"), get_stat(&stats, "Sp. Def"), get_stat(&stats, "Speed"),
        );
        let (nature, ev_tag, item, nm) = auto_build_profile(&types, hp_b, atk_b, def_b, spa_b, spd_b, spe_b);
        let base_hp = ((hp_b * 2 + 141) as f32 * 1.18 * stat_mult).round() as i32;
        let max_hp = if is_gmax { (base_hp as f32 * 1.25).round() as i32 } else { base_hp };
        let sc = |b: i32, m: f32| -> i32 { (((b * 2 + 52) as f32) * m * stat_mult).round().max(25.0) as i32 };
        let (atk, def, spa, spd, spe) = (sc(atk_b, nm[0]), sc(def_b, nm[1]), sc(spa_b, nm[2]), sc(spd_b, nm[3]), sc(spe_b, nm[4]));

        let core_moves = build_optimal_movepool(&data, &types, atk, spa, true);
        let mut all_slugs: Vec<String> = data["all_learnset"].as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_lowercase())).collect())
            .unwrap_or_default();
        all_slugs.sort();
        all_slugs.dedup();

        let mut move_pages = HashMap::new();
        move_pages.insert(0, core_moves.clone());
        let raw_frames = fetch_animated_form_frames(&data, is_player, shiny, 36);

        Self {
            data, id, name, raw_slug, cry_url, height_m, types, tera_type, terastallized: false,
            ability, nature, ev_tag, item, color, hp: max_hp, max_hp, atk, def, spa, spd, spe,
            stages: [0; 5], status: Status::None, flash_fire: false, leech_seeded: false,
            protected: false, choice_lock: None, moves: core_moves, all_move_slugs: all_slugs,
            move_pages, raw_frames,
        }
    }

    fn ability_is(&self, key: &str) -> bool { self.ability.to_lowercase().contains(key) }

    fn active_types(&self) -> Vec<String> {
        if self.terastallized { vec![self.tera_type.clone()] } else { self.types.clone() }
    }

    fn is_grounded(&self) -> bool {
        let cur = self.active_types();
        !cur.iter().any(|t| t.eq_ignore_ascii_case("Flying"))
            && !self.ability_is("levitate")
            && self.item != CompItem::AirBalloon
    }

    fn total_move_pages(&self) -> usize {
        1 + (self.all_move_slugs.len() + 3) / 4
    }

    fn ensure_move_page(&mut self, page: usize) -> &[BattleMove] {
        if !self.move_pages.contains_key(&page) && page > 0 {
            let start = (page - 1) * 4;
            let end = (start + 4).min(self.all_move_slugs.len());
            let slice: Vec<String> = if start < end { self.all_move_slugs[start..end].to_vec() } else { vec![] };
            let fetched = fetch_moves_batch(&slice);
            let list: Vec<BattleMove> = slice.iter().filter_map(|sl| fetched.get(sl).cloned()).collect();
            self.move_pages.insert(page, list);
        }
        self.move_pages.get(&page).map(|v| v.as_slice()).unwrap_or(&self.moves)
    }

    fn take_move_on_page(&mut self, page: usize, slot: usize) -> Option<BattleMove> {
        self.ensure_move_page(page);
        let list = self.move_pages.get_mut(&page)?;
        let mv = list.get_mut(slot)?;
        if mv.pp <= 0 { return None; }
        mv.pp -= 1;
        Some(mv.clone())
    }
}

#[derive(Clone, Copy, Default)]
struct TowerRelics {
    atk_pct: i32,
    hp_pct: i32,
    spe_pct: i32,
    crit_bonus: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Pose {
    hide: bool,
    shift: usize,
    hop: usize,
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
    slot1_w: usize,
    slot2_w: usize,
    uc1: usize, ur1: usize, uc2: usize, ur2: usize,
    gfx1: Vec<(String, u64)>, gfx2: Vec<(String, u64)>,
    hb1: Vec<(usize, Vec<String>, u64)>, hb2: Vec<(usize, Vec<String>, u64)>,
    f1_idx: usize, f2_idx: usize,
    next_f1: Instant, next_f2: Instant,
    prev_p1: Pose, prev_p2: Pose,
    full_clear: bool,
}

impl ArenaGfx {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            proto: detect_terminal_gfx(),
            cache_key: (0, 0, String::new(), String::new()),
            use_gfx: false, slot1_w: 16, slot2_w: 16,
            uc1: 1, ur1: 1, uc2: 1, ur2: 1,
            gfx1: vec![], gfx2: vec![], hb1: vec![], hb2: vec![],
            f1_idx: 0, f2_idx: 0, next_f1: now, next_f2: now,
            prev_p1: Pose::default(), prev_p2: Pose::default(), full_clear: true,
        }
    }

    fn invalidate(&mut self) {
        self.cache_key = (0, 0, String::new(), String::new());
        self.full_clear = true;
    }
}

fn visual_scale(height_m: f32) -> f32 { height_m.clamp(0.2, 8.0).powf(0.32) }

fn sprite_aspect(frames: &[(DynamicImage, u64)]) -> f32 {
    frames.first().map(|(im, _)| { let (w, h) = im.dimensions(); (w.max(1) as f32 / h.max(1) as f32).clamp(0.65, 1.95) }).unwrap_or(1.0)
}

fn split_arena_slots(cw: usize, f1: &[(DynamicImage, u64)], f2: &[(DynamicImage, u64)]) -> (usize, usize) {
    let usable = cw.saturating_sub(2).max(16);
    let (a1, a2) = (sprite_aspect(f1), sprite_aspect(f2));
    let ratio = (a1 / (a1 + a2)).clamp(0.40, 0.60);
    let s1 = ((usable as f32 * ratio).round() as usize).clamp(8, usable.saturating_sub(8));
    (s1, usable.saturating_sub(s1).max(8))
}

fn premul_lanczos_downscale(img: &DynamicImage, tw: u32, th: u32) -> DynamicImage {
    let src = img.to_rgba8();
    let (cw, ch) = src.dimensions();
    let mut pm = RgbaImage::new(cw, ch);
    for (x, y, p) in src.enumerate_pixels() {
        let a = p[3] as u32;
        pm.put_pixel(x, y, Rgba([((p[0] as u32 * a + 127) / 255) as u8, ((p[1] as u32 * a + 127) / 255) as u8, ((p[2] as u32 * a + 127) / 255) as u8, p[3]]));
    }
    let resized = DynamicImage::ImageRgba8(pm).resize_exact(tw, th, FilterType::Lanczos3).to_rgba8();
    let mut out = RgbaImage::new(tw, th);
    for (x, y, p) in resized.enumerate_pixels() {
        let a = p[3] as u32;
        if p[3] >= 95 && a > 0 {
            out.put_pixel(x, y, Rgba([((p[0] as u32 * 255 + a / 2) / a).min(255) as u8, ((p[1] as u32 * 255 + a / 2) / a).min(255) as u8, ((p[2] as u32 * 255 + a / 2) / a).min(255) as u8, 255]));
        } else {
            out.put_pixel(x, y, Rgba([0, 0, 0, 0]));
        }
    }
    DynamicImage::ImageRgba8(out)
}

fn scale_hb_sprite(img: &DynamicImage, tw: u32, th: u32) -> DynamicImage {
    let (cw, ch) = img.dimensions();
    let (tw, th) = (tw.max(4), th.max(4));
    if tw >= cw && th >= ch && cw <= 128 && ch <= 128 {
        let k = (tw / cw.max(1)).min(th / ch.max(1)).max(1);
        let src = img.to_rgba8();
        let (sw, sh) = (cw * k, ch * k);
        let mut canvas = RgbaImage::from_pixel(tw, th, Rgba([0, 0, 0, 0]));
        let (ox, oy) = (tw.saturating_sub(sw) / 2, th.saturating_sub(sh));
        for y in 0..ch {
            for x in 0..cw {
                let p = *src.get_pixel(x, y);
                if p[3] < 45 { continue; }
                for dy in 0..k { for dx in 0..k { if ox + x * k + dx < tw && oy + y * k + dy < th { canvas.put_pixel(ox + x * k + dx, oy + y * k + dy, p); } } }
            }
        }
        DynamicImage::ImageRgba8(canvas)
    } else {
        premul_lanczos_downscale(img, tw, th)
    }
}

fn bake_battle_gfx(frames: &[(DynamicImage, u64)], slot_w: usize, arena_h: usize, h_frac: f32, is_kitty: bool, is_sixel: bool, kitty_id: u32) -> (usize, usize, Vec<(String, u64)>) {
    if frames.is_empty() || (!is_kitty && !is_sixel) { return (1, 1, vec![]); }
    let safe_cols = slot_w.saturating_sub(3).max(6);
    let safe_rows = arena_h.saturating_sub(1).max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let max_px_w = (safe_cols as u32) * cell_w;
    let max_px_h = (((safe_rows as f32) * (cell_h as f32) * h_frac).round() as u32).clamp(40, (safe_rows as u32) * cell_h);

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
                    resized = DynamicImage::ImageRgba8(resized).resize_exact(rw, rh, FilterType::Nearest).to_rgba8();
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
                            if i == 0 { out.push_str(&format!("\x1b_Ga=T,f=100,i={},q=2,c={},r={},m={};{}\x1b\\", kitty_id, used_cols, used_rows, more, st)); }
                            else { out.push_str(&format!("\x1b_Gm={};{}\x1b\\", more, st)); }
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

fn bake_battle_hb(frames: &[(DynamicImage, u64)], slot_w: usize, arena_h: usize, h_frac: f32) -> Vec<(usize, Vec<String>, u64)> {
    if frames.is_empty() { return vec![(6, vec!["[Art]".into()], 160)]; }
    let mw = slot_w.saturating_sub(2).max(6) as u32;
    let max_px_h = (arena_h.max(4) * 2) as u32;
    let mh = ((((max_px_h as f32 * h_frac).round() as u32 + 1) / 2) * 2).clamp(8, max_px_h);
    let (rw, rh) = frames[0].0.dimensions();
    let sc = (mw as f32 / rw.max(1) as f32).min(mh as f32 / rh.max(1) as f32).min(2.0);
    let fw = ((rw as f32 * sc).round() as u32).clamp(6, mw);
    let fh = ((((rh as f32 * sc).round() as u32 + 1) / 2) * 2).clamp(6, mh);
    frames.iter().map(|(im, d)| {
        let (sw, rows) = render_image_halfblock(&scale_hb_sprite(im, fw, fh), false);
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

fn eff_speed(f: &Fighter, side: SideField, field: FieldState) -> i32 {
    let mut sp = (f.spe as f32) * stage_mult(f.stages[4]);
    if f.status == Status::Paralyze { sp *= 0.5; }
    if f.item == CompItem::ChoiceScarf { sp *= 1.5; }
    if side.tailwind > 0 { sp *= 2.0; }
    if matches!(field.weather, Weather::Sun(_)) && f.ability_is("chlorophyll") { sp *= 2.0; }
    if matches!(field.weather, Weather::Rain(_)) && f.ability_is("swift swim") { sp *= 2.0; }
    if matches!(field.weather, Weather::Sand(_)) && f.ability_is("sand rush") { sp *= 2.0; }
    if matches!(field.weather, Weather::Snow(_)) && f.ability_is("slush rush") { sp *= 2.0; }
    if matches!(field.terrain, Terrain::Electric(_)) && f.ability_is("surge surfer") { sp *= 2.0; }
    sp.round().max(1.0) as i32
}

fn short_type(t: &str) -> &'static str {
    match t.to_lowercase().as_str() {
        "normal" => "NRM", "fire" => "FIR", "water" => "WTR", "electric" => "ELC",
        "grass" => "GRS", "ice" => "ICE", "fighting" => "FGT", "poison" => "PSN",
        "ground" => "GRD", "flying" => "FLY", "psychic" => "PSY", "bug" => "BUG",
        "rock" => "RCK", "ghost" => "GHO", "dragon" => "DRG", "dark" => "DRK",
        "steel" => "STL", "fairy" => "FRY", _ => "???",
    }
}

fn calc_dmg(mv: &BattleMove, atk: &Fighter, def: &Fighter, def_side: SideField, field: FieldState, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
    if mv.is_status || mv.power <= 0 { return (0, 1.0, None); }
    let mold = atk.ability_is("mold breaker") || atk.ability_is("teravolt") || atk.ability_is("turboblaze");
    if !mold {
        if mv.mtype.eq_ignore_ascii_case("Ground") && (def.ability_is("levitate") || def.ability_is("earth eater") || def.item == CompItem::AirBalloon) {
            return (0, 0.0, Some(if def.item == CompItem::AirBalloon { "Air Balloon" } else { "Levitate" }));
        }
        if mv.mtype.eq_ignore_ascii_case("Fire") && (def.ability_is("flash fire") || def.ability_is("well-baked body")) { return (0, 0.0, Some("Flash Fire")); }
        if mv.mtype.eq_ignore_ascii_case("Water") && (def.ability_is("water absorb") || def.ability_is("storm drain") || def.ability_is("dry skin")) { return (0, 0.0, Some("Water Absorb")); }
        if mv.mtype.eq_ignore_ascii_case("Electric") && (def.ability_is("volt absorb") || def.ability_is("lightning rod") || def.ability_is("motor drive")) { return (0, 0.0, Some("Volt Absorb")); }
        if mv.mtype.eq_ignore_ascii_case("Grass") && def.ability_is("sap sipper") { return (0, 0.0, Some("Sap Sipper")); }
    }
    if mv.priority > 0 && matches!(field.terrain, Terrain::Psychic(_)) && def.is_grounded() {
        return (0, 0.0, Some("Psychic Terrain"));
    }

    let def_types = def.active_types();
    let mults = defensive_multipliers(&def_types);
    let eff = mults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype)).map(|(_, &m)| m).unwrap_or(1.0);
    if !mold && def.ability_is("wonder guard") && eff < 1.9 { return (0, 0.0, Some("Wonder Guard")); }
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

    let atk_stage = if def.ability_is("unaware") { 0 } else if mv.is_physical { atk.stages[0] } else { atk.stages[2] };
    let def_stage = if atk.ability_is("unaware") { 0 } else if mv.is_physical { def.stages[1] } else { def.stages[3] };
    let mut off = (if mv.is_physical { atk.atk } else { atk.spa } as f32) * stage_mult(if crit && atk_stage < 0 { 0 } else { atk_stage });
    if mv.is_physical && atk.status == Status::Burn { off *= 0.5; }
    if !mv.is_physical && atk.status == Status::Frostbite { off *= 0.5; }
    if mv.is_physical && atk.item == CompItem::ChoiceBand { off *= 1.5; }
    if !mv.is_physical && atk.item == CompItem::ChoiceSpecs { off *= 1.5; }

    let mut df = ((if mv.is_physical { def.def } else { def.spd } as f32) * stage_mult(if crit && def_stage > 0 { 0 } else { def_stage })).max(1.0);
    if !mv.is_physical && def.item == CompItem::AssaultVest { df *= 1.5; }
    if matches!(field.weather, Weather::Sand(_)) && !mv.is_physical && def_types.iter().any(|t| t.eq_ignore_ascii_case("Rock")) { df *= 1.5; }
    if matches!(field.weather, Weather::Snow(_)) && mv.is_physical && def_types.iter().any(|t| t.eq_ignore_ascii_case("Ice")) { df *= 1.5; }

    let orig_stab = atk.types.iter().any(|t| t.eq_ignore_ascii_case(&mv.mtype));
    let tera_stab = atk.terastallized && atk.tera_type.eq_ignore_ascii_case(&mv.mtype);
    let stab = if orig_stab && tera_stab { 2.0 }
        else if orig_stab || tera_stab { if atk.ability_is("adaptability") { 2.0 } else { 1.5 } }
        else { 1.0 };

    let mut item_m = 1.0f32;
    if atk.item == CompItem::LifeOrb { item_m *= 1.3; }
    if atk.item == CompItem::ExpertBelt && eff >= 1.9 { item_m *= 1.2; }

    let mut def_m = 1.0f32;
    if !mold && def.hp == def.max_hp && (def.ability_is("multiscale") || def.ability_is("shadow shield")) { def_m *= 0.5; }
    if !mold && def.ability_is("thick fat") && (mv.mtype.eq_ignore_ascii_case("Fire") || mv.mtype.eq_ignore_ascii_case("Ice")) { def_m *= 0.5; }
    if !mold && (def.ability_is("filter") || def.ability_is("solid rock") || def.ability_is("prism armor")) && eff >= 1.9 { def_m *= 0.75; }
    if !crit {
        if def_side.aurora_veil > 0 { def_m *= 0.5; }
        else if mv.is_physical && def_side.reflect > 0 { def_m *= 0.5; }
        else if !mv.is_physical && def_side.light_screen > 0 { def_m *= 0.5; }
    }

    let dmg = ((((22.0 * pow * (off / df)) / 50.0) + 2.0) * stab * eff * weather_m * terrain_m * item_m * def_m * (if crit { 1.5 } else { 1.0 }) * roll).round().max(1.0) as i32;
    (dmg, eff, None)
}

fn move_eff_tag(mv: &BattleMove, atk: &Fighter, def: &Fighter, def_side: SideField, field: FieldState) -> (&'static str, Rgb) {
    if mv.is_status || mv.power <= 0 { return ("[ST]", (165, 200, 235)); }
    let (_, eff, ab) = calc_dmg(mv, atk, def, def_side, field, false, 0.92);
    if ab.is_some() || eff == 0.0 { return ("[0x]", (135, 140, 160)); }
    if eff >= 3.9 { ("[4x]", (80, 245, 255)) }
    else if eff >= 1.9 { ("[2x]", (90, 240, 125)) }
    else if eff <= 0.26 { ("[.2]", (255, 100, 85)) }
    else if eff <= 0.51 { ("[.5]", (255, 175, 85)) }
    else { ("[1x]", (190, 195, 210)) }
}

fn ai_pick_move(atk: &Fighter, def: &Fighter, atk_side: SideField, def_side: SideField, field: FieldState) -> usize {
    if let Some(lock) = &atk.choice_lock {
        if let Some(i) = atk.moves.iter().position(|m| &m.name == lock && m.pp > 0) { return i; }
    }
    let def_threat = def.moves.iter().filter(|m| !m.is_status && m.pp > 0)
        .map(|m| calc_dmg(m, def, atk, atk_side, field, false, 0.95).0).max().unwrap_or(50);
    let atk_faster = eff_speed(atk, atk_side, field) >= eff_speed(def, def_side, field);
    let (mut best_i, mut best_s) = (0usize, -10_000i32);

    for (i, mv) in atk.moves.iter().enumerate() {
        if mv.pp <= 0 { continue; }
        if atk.item == CompItem::AssaultVest && mv.is_status { continue; }
        let mut sc = -30i32;
        let nl = mv.name.to_lowercase();
        if mv.is_status {
            if nl == "stealth rock" && !def_side.stealth_rock { sc = 175; }
            else if nl == "spikes" && def_side.spikes < 3 { sc = 140; }
            else if nl == "sticky web" && !def_side.sticky_web { sc = 155; }
            else if (nl == "reflect" && atk_side.reflect == 0) || (nl == "light screen" && atk_side.light_screen == 0) { sc = 145; }
            else if nl == "tailwind" && atk_side.tailwind == 0 && !atk_faster { sc = 160; }
            else if nl == "leech seed" && !def.leech_seeded && !def.active_types().iter().any(|t| t.eq_ignore_ascii_case("Grass")) { sc = 150; }
            else if mv.healing > 0 && atk.hp * 100 <= atk.max_hp * 50 && (atk.hp + atk.max_hp / 2).min(atk.max_hp) > def_threat { sc = 210; }
            else if mv.target_self && !mv.stat_changes.is_empty() && atk.stages.iter().sum::<i32>() < 3 && atk.hp > (def_threat * 3 / 2) { sc = 160; }
            else if !mv.target_self && def.status == Status::None && def.hp * 100 > def.max_hp * 45 {
                sc = match mv.ailment.as_str() {
                    "sleep" => 170, "burn" if def.atk >= def.spa => 155,
                    "paralysis" if !atk_faster => 150, "poison" => 130, _ => -30,
                };
            }
        } else {
            let (dmg, eff, ab) = calc_dmg(mv, atk, def, def_side, field, false, 0.93);
            if ab.is_some() || eff == 0.0 { sc = -5000; }
            else {
                sc = (dmg as f32 * (mv.accuracy as f32 / 100.0)) as i32;
                if dmg >= def.hp { sc += 900 + mv.priority * 200; }
                if mv.drain > 0 && atk.hp < atk.max_hp { sc += (dmg * mv.drain / 150).min(45); }
                if mv.priority > 0 && !atk_faster && atk.hp <= def_threat { sc += 75; }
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

fn two_col_row(left: &str, lcol: Rgb, lbold: bool, right: &str, rcol: Rgb, rbold: bool, cw: usize) -> String {
    let half = cw.saturating_sub(2) / 2;
    let gap = cw.saturating_sub(half * 2);
    let (lr, rr) = (pad_right(left, half), pad_right(right, half));
    let ls = if lbold { lr.truecolor(lcol.0, lcol.1, lcol.2).bold() } else { lr.truecolor(lcol.0, lcol.1, lcol.2) };
    let rs = if rbold { rr.truecolor(rcol.0, rcol.1, rcol.2).bold() } else { rr.truecolor(rcol.0, rcol.1, rcol.2) };
    format!("{}{}{}", ls, " ".repeat(gap), rs)
}

fn format_move_cell(idx: usize, mv: &BattleMove, atk: &Fighter, def: &Fighter, def_side: SideField, field: FieldState, cell_w: usize) -> String {
    let (eff_s, eff_c) = move_eff_tag(mv, atk, def, def_side, field);
    let mc = type_rgb(&mv.mtype);
    let info_w = cell_w.saturating_sub(5);
    let pow_s = if mv.is_status { "STAT".to_string() } else { format!("{:>3}P", mv.power) };
    let meta = format!(" {} {} {:>2}/{:<2}", short_type(&mv.mtype), pow_s, mv.pp, mv.max_pp);
    let prefix = format!("[{}] ", idx + 1);
    let name_w = info_w.saturating_sub(prefix.len() + meta.len()).max(5);
    let body = pad_right(&format!("{}{}{}", prefix, pad_right(&mv.name, name_w), meta), info_w);
    let locked_out = atk.choice_lock.as_ref().map(|l| l != &mv.name).unwrap_or(false)
        || (atk.item == CompItem::AssaultVest && mv.is_status);
    let styled_body = if mv.pp > 0 && !locked_out {
        body.truecolor(mc.0, mc.1, mc.2).bold()
    } else {
        body.truecolor(105, 108, 120)
    };
    format!("{} {}", styled_body, eff_s.truecolor(eff_c.0, eff_c.1, eff_c.2).bold())
}

#[allow(clippy::too_many_arguments)]
fn build_menu_rows(
    page: MenuPage,
    move_page: usize,
    team: &mut [Fighter],
    active: usize,
    enemy: &Fighter,
    field: FieldState,
    bag: Bag,
    force_switch: bool,
    track: BgmTrack,
    bgm_muted: bool,
    cw: usize,
) -> [String; 4] {
    let dim = (175, 200, 225);
    let gold = (255, 215, 70);
    let cyan = (80, 235, 255);
    let green = (95, 235, 130);
    let pink = (255, 135, 200);
    let red = (255, 105, 105);

    match page {
        MenuPage::Main => {
            let p1 = &team[active];
            let tera_s = if p1.terastallized { format!("★TERA:{} ON", p1.tera_type) } else { format!("[T] TERA:{}", p1.tera_type) };
            let team_lbl = if team.len() > 1 {
                format!("[3] ⇄ TEAM ({}/{} Alive)", team.iter().filter(|f| f.hp > 0).count(), team.len())
            } else { "[3] ⇄ BUILD & STATS".into() };
            let r0 = pad_right(&format!("PRO CONSOLE — {} ({} moves) | {} | BGM: {}", p1.name, p1.all_move_slugs.len().max(4), tera_s, if bgm_muted { "OFF" } else { track.name() }), cw)
                .truecolor(gold.0, gold.1, gold.2).bold().to_string();
            let r1 = two_col_row("[1] ▶ FIGHT (Full Learnset)", red, true, "[2] ✚ BAG (Items & 6 Balls)", green, true, cw);
            let r2 = two_col_row(&team_lbl, cyan, true, "[4] ♪ RADIO (8 Chiptunes)", pink, true, cw);
            let r3 = two_col_row("[5] ✕ FLEE BATTLE", (220, 175, 105), true, "[T] Tera  [C] Cry  [M] Mute  [Q] Quit", dim, false, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::Fight => {
            let total_pages = team[active].total_move_pages();
            let p_clamped = move_page.min(total_pages.saturating_sub(1));
            let moves_snapshot = team[active].ensure_move_page(p_clamped).to_vec();
            let p1 = &team[active];
            let pg_tag = if p_clamped == 0 {
                format!("CORE 4 (Pg 1/{})", total_pages)
            } else {
                format!("FULL LEARNSET (Pg {}/{})", p_clamped + 1, total_pages)
            };
            let tera_hint = if p1.terastallized { "TERA ACTIVE" } else { "[T] Tera" };
            if cw >= 78 {
                let half = cw.saturating_sub(2) / 2;
                let gap = " ".repeat(cw.saturating_sub(half * 2));
                let r0 = pad_right(&format!("FIGHT — {} | [←/→] Browse All Moves | {} | [0/ESC] Back", pg_tag, tera_hint), cw)
                    .truecolor(red.0, red.1, red.2).bold().to_string();
                let m0 = moves_snapshot.first().map(|m| format_move_cell(0, m, p1, enemy, field.p2, field, half)).unwrap_or_else(|| " ".repeat(half));
                let m1 = moves_snapshot.get(1).map(|m| format_move_cell(1, m, p1, enemy, field.p2, field, half)).unwrap_or_else(|| " ".repeat(half));
                let m2 = moves_snapshot.get(2).map(|m| format_move_cell(2, m, p1, enemy, field.p2, field, half)).unwrap_or_else(|| " ".repeat(half));
                let m3 = moves_snapshot.get(3).map(|m| format_move_cell(3, m, p1, enemy, field.p2, field, half)).unwrap_or_else(|| " ".repeat(half));
                let r3 = pad_right("[1-4] Execute Move  |  [←/→] Flip Learnset Page  |  Live Calcs on Right HUD  |  [0/ESC] Back", cw)
                    .truecolor(dim.0, dim.1, dim.2).to_string();
                [r0, format!("{}{}{}", m0, gap, m1), format!("{}{}{}", m2, gap, m3), r3]
            } else {
                let m0 = moves_snapshot.first().map(|m| format_move_cell(0, m, p1, enemy, field.p2, field, cw)).unwrap_or_else(|| " ".repeat(cw));
                let m1 = moves_snapshot.get(1).map(|m| format_move_cell(1, m, p1, enemy, field.p2, field, cw)).unwrap_or_else(|| " ".repeat(cw));
                let m2 = moves_snapshot.get(2).map(|m| format_move_cell(2, m, p1, enemy, field.p2, field, cw)).unwrap_or_else(|| " ".repeat(cw));
                let m3 = moves_snapshot.get(3).map(|m| format_move_cell(3, m, p1, enemy, field.p2, field, cw)).unwrap_or_else(|| " ".repeat(cw));
                [m0, m1, m2, m3]
            }
        }
        MenuPage::BagItems => {
            let r0 = pad_right("BAG [1/2]: MEDICINE & BATTLE BOOSTS  |  [←/→] Switch to POKE BALLS  |  [0/ESC] Back", cw)
                .truecolor(green.0, green.1, green.2).bold().to_string();
            let r1 = two_col_row(&format!("[1] Hyper Potion x{} (+50%HP)", bag.hyper_potions), if bag.hyper_potions > 0 { green } else { (110,110,120) }, bag.hyper_potions > 0,
                                 &format!("[2] Max Potion x{} (Full HP)", bag.max_potions), if bag.max_potions > 0 { cyan } else { (110,110,120) }, bag.max_potions > 0, cw);
            let r2 = two_col_row(&format!("[3] Full Restore x{} (HP+Cure)", bag.full_restores), if bag.full_restores > 0 { cyan } else { (110,110,120) }, bag.full_restores > 0,
                                 &format!("[4] Max Elixir x{} (+All PP)", bag.max_elixirs), if bag.max_elixirs > 0 { pink } else { (110,110,120) }, bag.max_elixirs > 0, cw);
            let r3 = two_col_row(&format!("[5] X-Atk({}) [6] X-SpA({}) [7] X-Spe({})", bag.x_attacks, bag.x_sp_atks, bag.x_speeds), gold, true,
                                 &format!("[8] Revive x{}  |  [→] Balls", bag.revives), dim, false, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::BagBalls => {
            let r0 = pad_right("BAG [2/2]: POKE BALLS (Caught Pokemon save straight to --box!)  |  [←/→] Medicine", cw)
                .truecolor(red.0, red.1, red.2).bold().to_string();
            let r1 = two_col_row(&format!("[1] Poke Ball x{} (1.0x)", bag.poke_balls), if bag.poke_balls > 0 { (240,120,120) } else { (110,110,120) }, bag.poke_balls > 0,
                                 &format!("[2] Great Ball x{} (1.5x)", bag.great_balls), if bag.great_balls > 0 { cyan } else { (110,110,120) }, bag.great_balls > 0, cw);
            let r2 = two_col_row(&format!("[3] Ultra Ball x{} (2.0x)", bag.ultra_balls), if bag.ultra_balls > 0 { gold } else { (110,110,120) }, bag.ultra_balls > 0,
                                 &format!("[4] Quick Ball x{} (5x T1)", bag.quick_balls), if bag.quick_balls > 0 { green } else { (110,110,120) }, bag.quick_balls > 0, cw);
            let r3 = two_col_row(&format!("[5] Timer Ball x{} (4x Late)", bag.timer_balls), if bag.timer_balls > 0 { (255,165,85) } else { (110,110,120) }, bag.timer_balls > 0,
                                 &format!("[6] MASTER BALL x{} (100%)", bag.master_balls), if bag.master_balls > 0 { pink } else { (110,110,120) }, bag.master_balls > 0, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::Team => {
            let p1 = &team[active];
            let mut lines: Vec<String> = Vec::with_capacity(4);
            for i in 0..3usize {
                if let Some(f) = team.get(i) {
                    let tag = if i == active { " [ACTIVE]" } else if f.hp <= 0 { " [KO]" } else { " [READY]" };
                    let s = format!("[{}] {} {}/{}{} | {} | {}{}", i + 1, f.name, f.hp, f.max_hp, f.status.tag(), f.item.tag(), f.ability, tag);
                    let col = if f.hp <= 0 { (145, 85, 85) } else if i == active { gold } else { green };
                    lines.push(pad_right(&s, cw).truecolor(col.0, col.1, col.2).bold().to_string());
                } else if i == 1 && team.len() == 1 {
                    let st = format!("BUILD: {} | {} | Item: {} | Tera: {}", p1.nature, p1.ev_tag, p1.item.tag(), p1.tera_type);
                    lines.push(pad_right(&st, cw).truecolor(210, 220, 235).to_string());
                } else if i == 2 && team.len() == 1 {
                    let st = format!("STATS: ATK {}  DEF {}  SPA {}  SPD {}  SPE {}  |  Learned: {} moves", p1.atk, p1.def, p1.spa, p1.spd, p1.spe, p1.all_move_slugs.len());
                    lines.push(pad_right(&st, cw).truecolor(cyan.0, cyan.1, cyan.2).to_string());
                } else {
                    lines.push(" ".repeat(cw));
                }
            }
            let foot = if force_switch { "POKEMON FAINTED! Press [1-3] to send out next fighter!" }
                else if team.len() > 1 { "[1-3] Switch Fighter (triggers Regenerator / Entry Hazards)  |  [0/ESC] Back" }
                else { "[0 / ESC] Back to Command Menu" };
            let fc = if force_switch { red } else { dim };
            lines.push(pad_right(foot, cw).truecolor(fc.0, fc.1, fc.2).bold().to_string());
            [lines[0].clone(), lines[1].clone(), lines[2].clone(), lines[3].clone()]
        }
        MenuPage::Music => {
            let all = BgmTrack::all();
            let fmt_t = |idx: usize| -> (String, Rgb, bool) {
                let tr = all[idx];
                let on = !bgm_muted && tr == track;
                let txt = format!("[{}] {}{}", idx + 1, tr.name(), if on { " ♪" } else { "" });
                (txt, if on { gold } else { tr.color() }, on)
            };
            let (a0, c0, b0) = fmt_t(0); let (a1, c1, b1) = fmt_t(1);
            let (a2, c2, b2) = fmt_t(2); let (a3, c3, b3) = fmt_t(3);
            let (a4, c4, b4) = fmt_t(4); let (a5, c5, b5) = fmt_t(5);
            let (a6, c6, b6) = fmt_t(6); let (a7, c7, b7) = fmt_t(7);
            [
                two_col_row(&a0, c0, b0, &a1, c1, b1, cw),
                two_col_row(&a2, c2, b2, &a3, c3, b3, cw),
                two_col_row(&a4, c4, b4, &a5, c5, b5, cw),
                two_col_row(&format!("{} | {}", a6, a7), if b7 { c7 } else { c6 }, b6 || b7, if bgm_muted { "[M] Unmute | [0] Back" } else { "[M] Mute | [0] Back" }, dim, false, cw),
            ]
        }
    }
}

fn build_telemetry_panel(
    team: &mut [Fighter],
    active: usize,
    p2: &Fighter,
    field: FieldState,
    move_page: usize,
    tel_w: usize,
    total_rows: usize,
) -> Vec<String> {
    let p_clamped = move_page.min(team[active].total_move_pages().saturating_sub(1));
    let page_moves = team[active].ensure_move_page(p_clamped).to_vec();
    let p1 = &team[active];

    let mut rows: Vec<String> = Vec::new();
    let sep = "─".repeat(tel_w).truecolor(65, 95, 120).to_string();
    let (sp1, sp2) = (eff_speed(p1, field.p1, field), eff_speed(p2, field.p2, field));
    let p1_first = if field.trick_room > 0 { sp1 < sp2 } else { sp1 >= sp2 };

    rows.push(center_str("PRO TACTICAL HUD", tel_w).truecolor(80, 240, 255).bold().to_string());
    rows.push(sep.clone());
    rows.push(pad_right(&format!("WTH: {}  TRN: {}", field.weather.tag(), field.terrain.tag()), tel_w).truecolor(130, 225, 255).to_string());
    let tr_s = if field.trick_room > 0 { format!("TRICK ROOM ({}t)", field.trick_room) } else { "Normal Speed Order".into() };
    rows.push(pad_right(&tr_s, tel_w).truecolor(255, 185, 110).to_string());
    rows.push(pad_right(&format!("YOU: {}", field.p1.summary()), tel_w).truecolor(140, 235, 165).to_string());
    rows.push(pad_right(&format!("FOE: {}", field.p2.summary()), tel_w).truecolor(255, 140, 140).to_string());
    rows.push(sep.clone());

    rows.push(pad_right("SPEED & PRIORITY", tel_w).truecolor(255, 215, 70).bold().to_string());
    rows.push(pad_right(&format!("YOU {:>3} SPE  vs  FOE {:>3} SPE", sp1, sp2), tel_w).truecolor(220, 225, 235).to_string());
    let ord = if p1_first { format!("▸ YOU MOVE FIRST ({:+})", sp1 - sp2) } else { format!("▸ FOE MOVES FIRST ({:+})", sp2 - sp1) };
    rows.push(pad_right(&ord, tel_w).truecolor(if p1_first { 90 } else { 255 }, if p1_first { 240 } else { 110 }, if p1_first { 130 } else { 110 }).bold().to_string());
    rows.push(sep.clone());

    rows.push(pad_right(&format!("LIVE CALCS (PG {}/{})", p_clamped + 1, p1.total_move_pages()), tel_w).truecolor(255, 215, 70).bold().to_string());
    for mv in &page_moves {
        let mc = type_rgb(&mv.mtype);
        let short_n: String = mv.name.chars().take(12).collect();
        let line = if mv.is_status || mv.power <= 0 {
            format!("{:<12} STATUS ({}PP)", short_n, mv.pp)
        } else {
            let (dmin, eff, ab) = calc_dmg(mv, p1, p2, field.p2, field, false, 0.85);
            let (dmax, _, _) = calc_dmg(mv, p1, p2, field.p2, field, false, 1.00);
            if ab.is_some() || eff == 0.0 {
                format!("{:<12} IMMUNE (0%)", short_n)
            } else {
                let p_lo = (dmin as f32 / p2.max_hp.max(1) as f32 * 100.0).round() as i32;
                let p_hi = (dmax as f32 / p2.max_hp.max(1) as f32 * 100.0).round() as i32;
                let ko = if dmin >= p2.hp { "OHKO" } else if dmax >= p2.hp { "KO?" } else if dmin * 2 >= p2.hp { "2HKO" } else { "" };
                format!("{:<12} {:>2}-{:>3}% {}", short_n, p_lo.min(999), p_hi.min(999), ko)
            }
        };
        rows.push(pad_right(&line, tel_w).truecolor(mc.0, mc.1, mc.2).to_string());
    }
    rows.push(sep.clone());

    rows.push(pad_right("BUILD INSPECTOR", tel_w).truecolor(255, 215, 70).bold().to_string());
    rows.push(pad_right(&format!("YOU: {}", p1.item.tag()), tel_w).truecolor(185, 225, 255).to_string());
    rows.push(pad_right(&format!("     {}", p1.nature), tel_w).dimmed().to_string());
    rows.push(pad_right(&format!("FOE: {} | {}", p2.item.tag(), p2.ability), tel_w).truecolor(255, 195, 165).to_string());
    let tera_s = if p1.terastallized { format!("TERA ACTIVE: {}", p1.tera_type) } else { format!("TERA READY: {} [T]", p1.tera_type) };
    rows.push(pad_right(&tera_s, tel_w).truecolor(255, 145, 235).bold().to_string());

    rows.truncate(total_rows);
    while rows.len() < total_rows { rows.push(" ".repeat(tel_w)); }
    rows
}

#[allow(clippy::too_many_arguments)]
fn draw_battle_frame(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &mut [Fighter],
    active: usize,
    p2: &Fighter,
    title: &str,
    field: FieldState,
    logs: &[(String, Rgb)],
    fx_override: Option<(&str, Rgb)>,
    menu_rows: &[String; 4],
    move_page: usize,
    pose1: Pose,
    pose2: Pose,
    force_ui: bool,
) {
    let now = Instant::now();
    let (tw, th) = term_dims();
    let show_tel = tw >= 116 && th >= 24;
    let tel_w: usize = if show_tel { if tw >= 156 { 34 } else { 30 } } else { 0 };
    let tel_in: usize = if show_tel { tel_w + 2 } else { 0 };

    let is_micro = tw < 42 || th < 19;
    let total_w = if is_micro { tw.max(24) }
        else if show_tel { tw.saturating_sub(2).clamp(112, 184).min(tw) }
        else { tw.saturating_sub(2).clamp(44, 132).min(tw) };
    let left_in = if show_tel { total_w.saturating_sub(tel_in + 3) } else { total_w.saturating_sub(2) };
    let cw = left_in.saturating_sub(2).max(20);
    let col0 = tw.saturating_sub(total_w) / 2 + 1;
    let show_hud3 = th >= 26 && cw >= 56;
    let log_h: usize = if th >= 29 { 2 } else { 1 };
    let menu_h: usize = 4;
    let overhead = (if show_hud3 { 8 } else { 7 }) + log_h + menu_h;
    let arena_h = th.saturating_sub(overhead).clamp(5, 22);
    let arena_start_row = if show_hud3 { 7 } else { 6 };

    let (slot1_w, slot2_w) = split_arena_slots(cw, &team[active].raw_frames, &p2.raw_frames);
    let use_gfx = gfx.proto.is_some() && !is_micro && slot1_w.min(slot2_w) >= 12 && arena_h >= 5;

    let key = (tw, th, team[active].raw_slug.clone(), p2.raw_slug.clone());
    let mut ui_dirty = force_ui;
    let mut p1_dirty = false;
    let mut p2_dirty = false;

    if gfx.cache_key != key {
        gfx.cache_key = key;
        gfx.use_gfx = use_gfx;
        gfx.slot1_w = slot1_w;
        gfx.slot2_w = slot2_w;
        let (v1, v2) = (visual_scale(team[active].height_m), visual_scale(p2.height_m));
        let ref_v = v1.max(v2).max(0.95);
        let (hf1, hf2) = ((v1 / ref_v).clamp(0.66, 1.0), (v2 / ref_v).clamp(0.66, 1.0));

        if use_gfx {
            let (is_kitty, is_sixel) = gfx.proto.unwrap();
            let r1_ref = &team[active].raw_frames;
            let r2_ref = &p2.raw_frames;
            let ((c1, r1, g1), (c2, r2, g2)) = thread::scope(|s| {
                let j1 = s.spawn(|| bake_battle_gfx(r1_ref, slot1_w, arena_h, hf1, is_kitty, is_sixel, 80));
                let j2 = s.spawn(|| bake_battle_gfx(r2_ref, slot2_w, arena_h, hf2, is_kitty, is_sixel, 81));
                (j1.join().unwrap(), j2.join().unwrap())
            });
            gfx.uc1 = c1; gfx.ur1 = r1; gfx.gfx1 = g1;
            gfx.uc2 = c2; gfx.ur2 = r2; gfx.gfx2 = g2;
            gfx.hb1.clear(); gfx.hb2.clear();
        } else {
            gfx.hb1 = bake_battle_hb(&team[active].raw_frames, slot1_w, arena_h, hf1);
            gfx.hb2 = bake_battle_hb(&p2.raw_frames, slot2_w, arena_h, hf2);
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
        } else { gfx.next_f1 = now + Duration::from_millis(120); }
    }
    if now >= gfx.next_f2 {
        let len = if gfx.use_gfx { gfx.gfx2.len() } else { gfx.hb2.len() };
        if len > 1 && !pose2.hide {
            gfx.f2_idx = (gfx.f2_idx + 1) % len;
            let d = if gfx.use_gfx { gfx.gfx2[gfx.f2_idx].1 } else { gfx.hb2[gfx.f2_idx].2 };
            gfx.next_f2 = now + Duration::from_millis(d.clamp(40, 220));
            p2_dirty = true;
            if !gfx.use_gfx { ui_dirty = true; }
        } else { gfx.next_f2 = now + Duration::from_millis(120); }
    }

    if !ui_dirty && !p1_dirty && !p2_dirty && !gfx.full_clear { return; }

    let body_rows = (if show_hud3 { 5 } else { 4 }) + arena_h + log_h + 1 + menu_h;
    let tel_rows = if show_tel {
        build_telemetry_panel(team, active, p2, field, move_page, tel_w, body_rows)
    } else { vec![] };

    let p1 = &team[active];
    let accent = if p1.terastallized { (255, 130, 235) } else { (80, 220, 255) };
    let bv = "│".truecolor(accent.0, accent.1, accent.2).to_string();
    let mid_col = col0 + 1 + left_in;

    let mut buf = String::with_capacity(28672);
    buf.push_str("\x1b[?2026h");
    if gfx.full_clear {
        buf.push_str("\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
        ui_dirty = true; p1_dirty = true; p2_dirty = true;
    }

    if ui_dirty {
        let top = if show_tel {
            format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(accent.0, accent.1, accent.2)
        } else { format!("╭{}╮", "─".repeat(left_in)).truecolor(accent.0, accent.1, accent.2) };
        let sep_l = if show_tel {
            format!("├{}┤", "─".repeat(left_in)).truecolor(accent.0, accent.1, accent.2)
        } else { format!("├{}┤", "─".repeat(left_in)).truecolor(accent.0, accent.1, accent.2) };
        let bot = if show_tel {
            format!("╰{}┴{}╯", "─".repeat(left_in), "─".repeat(tel_in)).truecolor(accent.0, accent.1, accent.2)
        } else { format!("╰{}╯", "─".repeat(left_in)).truecolor(accent.0, accent.1, accent.2) };

        let mut left_lines: Vec<Option<String>> = Vec::with_capacity(body_rows);
        let hdr_s = if field.weather == Weather::None { title.to_string() } else { format!("{} | {}", title, field.weather.tag()) };
        left_lines.push(Some(center_str(&hdr_s, cw).truecolor(255, 215, 70).bold().to_string()));
        left_lines.push(None);

        let side_w = cw.saturating_sub(2) / 2;
        let mid_sp = cw.saturating_sub(side_w * 2);
        let dots = if team.len() > 1 {
            let mut s = String::from(" ");
            for f in team.iter() { s.push(if f.hp > 0 { '●' } else { '○' }); }
            s
        } else { String::new() };
        let t_b1 = if p1.terastallized { "★" } else { "" };
        let t_b2 = if p2.terastallized { "★" } else { "" };
        let n1 = pad_right(&format!("YOU: {}{}{}{}", t_b1, p1.name, p1.status.tag(), dots), side_w);
        let n2 = pad_right(&format!("FOE: {}{}{}", t_b2, p2.name, p2.status.tag()), side_w);
        left_lines.push(Some(format!("{}{}{}", n1.truecolor(p1.color.0, p1.color.1, p1.color.2).bold(), " ".repeat(mid_sp), n2.truecolor(p2.color.0, p2.color.1, p2.color.2).bold())));

        let (hp1_s, hp2_s) = (format!("{}/{}", p1.hp, p1.max_hp), format!("{}/{}", p2.hp, p2.max_hp));
        let hp_w = side_w.saturating_sub(6 + hp1_s.len().max(hp2_s.len())).clamp(4, 22);
        let h1 = format!("HP {} {}", hp_bar(p1.hp, p1.max_hp, hp_w), hp1_s);
        let h2 = format!("HP {} {}", hp_bar(p2.hp, p2.max_hp, hp_w), hp2_s);
        let (v1, v2) = (6 + hp_w + hp1_s.len(), 6 + hp_w + hp2_s.len());
        left_lines.push(Some(format!("{}{}{}{}{}", h1, " ".repeat(side_w.saturating_sub(v1)), " ".repeat(mid_sp), h2, " ".repeat(side_w.saturating_sub(v2)))));

        if show_hud3 {
            let sub1 = format!("{} | {} {}", p1.active_types().join("/"), p1.ability, format_stages(&p1.stages));
            let sub2 = format!("{} | {} {}", p2.active_types().join("/"), p2.ability, format_stages(&p2.stages));
            left_lines.push(Some(format!("{}{}{}", pad_right(&sub1, side_w).dimmed(), " ".repeat(mid_sp), pad_right(&sub2, side_w).dimmed())));
        }

        let arena_idx_start = left_lines.len();
        if gfx.use_gfx {
            for _ in 0..arena_h { left_lines.push(Some(String::new())); }
        } else {
            let (w1, l1, _) = &gfx.hb1[gfx.f1_idx % gfx.hb1.len().max(1)];
            let (w2, l2, _) = &gfx.hb2[gfx.f2_idx % gfx.hb2.len().max(1)];
            let (s1w, s2w) = (gfx.slot1_w, gfx.slot2_w);
            let gap_mid = cw.saturating_sub(s1w + s2w);
            let p1_top = arena_h.saturating_sub(l1.len() + pose1.hop);
            let p2_top = arena_h.saturating_sub(l2.len() + pose2.hop);
            let p1_lp = (s1w.saturating_sub(*w1) / 2 + pose1.shift).min(s1w.saturating_sub(*w1));
            let p2_lp = (s2w.saturating_sub(*w2) / 2).saturating_sub(pose2.shift);
            for r in 0..arena_h {
                let s1 = if !pose1.hide && r >= p1_top && r < p1_top + l1.len() {
                    format!("{}{}{}", " ".repeat(p1_lp), l1[r - p1_top], " ".repeat(s1w.saturating_sub(*w1 + p1_lp)))
                } else { " ".repeat(s1w) };
                let s2 = if !pose2.hide && r >= p2_top && r < p2_top + l2.len() {
                    format!("{}{}{}", " ".repeat(p2_lp), l2[r - p2_top], " ".repeat(s2w.saturating_sub(*w2 + p2_lp)))
                } else { " ".repeat(s2w) };
                left_lines.push(Some(format!("{}{}{}", s1, " ".repeat(gap_mid), s2)));
            }
        }

        if let Some((fx_txt, fx_col)) = fx_override {
            left_lines.push(Some(pad_right(fx_txt, cw).truecolor(fx_col.0, fx_col.1, fx_col.2).bold().to_string()));
            if log_h > 1 {
                let (txt, col) = logs.last().map(|(t, c)| (t.as_str(), *c)).unwrap_or(("", (170, 180, 195)));
                left_lines.push(Some(pad_right(txt, cw).truecolor(col.0, col.1, col.2).to_string()));
            }
        } else {
            let start_l = logs.len().saturating_sub(log_h);
            for li in 0..log_h {
                if let Some((txt, col)) = logs.get(start_l + li) {
                    let s = if start_l + li + 1 == logs.len() { pad_right(txt, cw).truecolor(col.0, col.1, col.2).bold() }
                        else { pad_right(txt, cw).truecolor(col.0, col.1, col.2) };
                    left_lines.push(Some(s.to_string()));
                } else {
                    left_lines.push(Some(" ".repeat(cw)));
                }
            }
        }

        left_lines.push(None);
        for ml in menu_rows { left_lines.push(Some(ml.clone())); }

        buf.push_str(&format!("\x1b[1;{}H{}", col0, top));
        for (i, lopt) in left_lines.iter().enumerate() {
            let r1 = 2 + i;
            let is_gfx_arena = gfx.use_gfx && i >= arena_idx_start && i < arena_idx_start + arena_h;
            if is_gfx_arena {
                buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, bv));
                if show_tel {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, mid_col, bv, &tel_rows[i], bv));
                } else {
                    buf.push_str(&format!("\x1b[{};{}H{}", r1, mid_col, bv));
                }
            } else if let Some(l) = lopt {
                if show_tel {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {} {} {}", r1, col0, bv, l, bv, &tel_rows[i], bv));
                } else {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, col0, bv, l, bv));
                }
            } else if show_tel {
                buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, col0, sep_l, &tel_rows[i], bv));
            } else {
                buf.push_str(&format!("\x1b[{};{}H{}", r1, col0, sep_l));
            }
        }
        buf.push_str(&format!("\x1b[{};{}H{}", 2 + left_lines.len(), col0, bot));
    }

    if gfx.use_gfx {
        let (is_kitty, _) = gfx.proto.unwrap();
        let (s1w, s2w) = (gfx.slot1_w, gfx.slot2_w);
        let p1_slot_col = col0 + 2;
        let p2_slot_col = col0 + 2 + cw.saturating_sub(s2w);

        if p1_dirty {
            if p1_pose_chg && !gfx.full_clear {
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=80,q=2\x1b\\"); }
                let blanks = " ".repeat(s1w);
                for r in 0..arena_h { buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + r, p1_slot_col, blanks)); }
            }
            if !pose1.hide && !gfx.gfx1.is_empty() {
                let bx = p1_slot_col + s1w.saturating_sub(gfx.uc1) / 2;
                let x = (bx + pose1.shift).min(p1_slot_col + s1w.saturating_sub(gfx.uc1));
                let y = arena_start_row + arena_h.saturating_sub(gfx.ur1).saturating_sub(pose1.hop);
                buf.push_str(&format!("\x1b[{};{}H{}", y, x, &gfx.gfx1[gfx.f1_idx % gfx.gfx1.len()].0));
            }
        }
        if p2_dirty {
            if p2_pose_chg && !gfx.full_clear {
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=81,q=2\x1b\\"); }
                let blanks = " ".repeat(s2w);
                for r in 0..arena_h { buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + r, p2_slot_col, blanks)); }
            }
            if !pose2.hide && !gfx.gfx2.is_empty() {
                let bx = p2_slot_col + s2w.saturating_sub(gfx.uc2) / 2;
                let x = bx.saturating_sub(pose2.shift).max(p2_slot_col);
                let y = arena_start_row + arena_h.saturating_sub(gfx.ur2).saturating_sub(pose2.hop);
                buf.push_str(&format!("\x1b[{};{}H{}", y, x, &gfx.gfx2[gfx.f2_idx % gfx.gfx2.len()].0));
            }
        }
    }

    gfx.full_clear = false;
    buf.push_str("\x1b[?2026l");
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

fn current_left_cw() -> usize {
    let (tw, th) = term_dims();
    let show_tel = tw >= 116 && th >= 24;
    let tel_in: usize = if show_tel { if tw >= 156 { 36 } else { 32 } } else { 0 };
    let total_w = if tw < 42 { tw.max(24) } else if show_tel { tw.saturating_sub(2).clamp(112, 184).min(tw) } else { tw.saturating_sub(2).clamp(44, 132).min(tw) };
    let left_in = if show_tel { total_w.saturating_sub(tel_in + 3) } else { total_w.saturating_sub(2) };
    left_in.saturating_sub(2).max(20)
}

#[allow(clippy::too_many_arguments)]
fn animate_pause(
    out: &mut io::Stdout, gfx: &mut ArenaGfx, team: &mut [Fighter], active: usize, p2: &Fighter,
    title: &str, field: FieldState, logs: &[(String, Rgb)], fx_text: &str, fx_col: Rgb,
    bgm_label: &str, move_page: usize, pose1: Pose, pose2: Pose, dur_ms: u64,
) {
    let start = Instant::now();
    let mut first = true;
    while start.elapsed() < Duration::from_millis(dur_ms) {
        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(Event::Resize(_, _)) = event::read() { gfx.invalidate(); first = true; }
        }
        let cw = current_left_cw();
        let busy = [
            center_str("⚔  EXECUTING TURN  ⚔", cw).truecolor(255, 215, 70).bold().to_string(),
            " ".repeat(cw),
            center_str(&format!("BGM: {}  |  Full Telemetry Active", bgm_label), cw).truecolor(175, 200, 225).to_string(),
            " ".repeat(cw),
        ];
        draw_battle_frame(out, gfx, team, active, p2, title, field, logs, Some((fx_text, fx_col)), &busy, move_page, pose1, pose2, first);
        first = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn animate_attack_fx(
    out: &mut io::Stdout, gfx: &mut ArenaGfx, team: &mut [Fighter], active: usize, p2: &Fighter,
    title: &str, field: FieldState, logs: &[(String, Rgb)], mv: &BattleMove, p1_atk: bool, bgm_label: &str, move_page: usize,
) {
    let cw = current_left_cw();
    let col = type_rgb(&mv.mtype);
    for step in 0..5usize {
        let (pose1, pose2) = if mv.is_status {
            if p1_atk { (Pose { hide: false, shift: 0, hop: step % 2 }, Pose::default()) }
            else { (Pose::default(), Pose { hide: false, shift: 0, hop: step % 2 }) }
        } else if p1_atk {
            (Pose { hide: false, shift: if step == 1 || step == 2 { 3 } else { 0 }, hop: 0 }, Pose::default())
        } else {
            (Pose::default(), Pose { hide: false, shift: if step == 1 || step == 2 { 3 } else { 0 }, hop: 0 })
        };
        let beam = fx_beam(&mv.name, &mv.mtype, mv.is_status, p1_atk, step, cw);
        animate_pause(out, gfx, team, active, p2, title, field, logs, &beam, col, bgm_label, move_page, pose1, pose2, if step == 4 { 230 } else { 110 });
    }
}

#[allow(clippy::too_many_arguments)]
fn animate_hit_blink(
    out: &mut io::Stdout, gfx: &mut ArenaGfx, team: &mut [Fighter], active: usize, p2: &Fighter,
    title: &str, field: FieldState, logs: &[(String, Rgb)], msg: &str, msg_col: Rgb, target_p1: bool, bgm_label: &str, move_page: usize,
) {
    for blink in 0..4usize {
        let hide = blink % 2 == 0;
        let (pose1, pose2) = if target_p1 { (Pose { hide, shift: 0, hop: 0 }, Pose::default()) } else { (Pose::default(), Pose { hide, shift: 0, hop: 0 }) };
        animate_pause(out, gfx, team, active, p2, title, field, logs, msg, msg_col, bgm_label, move_page, pose1, pose2, 105);
    }
    let f1 = Pose { hide: team[active].hp == 0, shift: 0, hop: 0 };
    let f2 = Pose { hide: p2.hp == 0, shift: 0, hop: 0 };
    animate_pause(out, gfx, team, active, p2, title, field, logs, msg, msg_col, bgm_label, move_page, f1, f2, 460);
}

#[derive(Clone, Copy)]
enum BallKind { Poke, Great, Ultra, Quick, Timer, Master }

enum PlayerAction {
    Move { page: usize, slot: usize },
    HyperPotion, MaxPotion, FullRestore, MaxElixir, XAttack, XSpAtk, XSpeed, Revive,
    ThrowBall(BallKind),
    Switch(usize),
    Quit,
}

#[allow(clippy::too_many_arguments)]
fn wait_player_action(
    out: &mut io::Stdout, gfx: &mut ArenaGfx, team: &mut [Fighter], active: usize, p2: &Fighter,
    title: &str, field: FieldState, logs: &mut Vec<(String, Rgb)>, bag: Bag, move_page: &mut usize,
    force_switch: bool, bgm: &mut BgmPlayer, track: &mut BgmTrack, stats: &mut MatchStats,
) -> PlayerAction {
    let mut page = if force_switch { MenuPage::Team } else { MenuPage::Main };
    let mut force_ui = true;
    let p1_pose = Pose { hide: team[active].hp == 0, shift: 0, hop: 0 };
    let p2_pose = Pose { hide: p2.hp == 0, shift: 0, hop: 0 };

    loop {
        let cw = current_left_cw();
        let menu = build_menu_rows(page, *move_page, team, active, p2, field, bag, force_switch, *track, bgm.is_muted(), cw);
        let hint = if page == MenuPage::Fight && cw < 78 {
            Some(("FIGHT: [1-4] Move | [←/→] All Pages | [T] Tera | [0] Back", (255, 130, 120)))
        } else { None };
        draw_battle_frame(out, gfx, team, active, p2, title, field, logs, hint, &menu, *move_page, p1_pose, p2_pose, force_ui);
        force_ui = false;

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q'))
                        { return PlayerAction::Quit; }
                        if matches!(k.code, KeyCode::Char('m') | KeyCode::Char('M')) { bgm.toggle_mute(); force_ui = true; continue; }
                        if matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                            let pf = &team[active];
                            let _ = spawn_play_cry(pf.id, pf.raw_slug.clone(), pf.cry_url.clone());
                            continue;
                        }
                        if matches!(k.code, KeyCode::Char('t') | KeyCode::Char('T')) && !force_switch && !team[active].terastallized && matches!(page, MenuPage::Main | MenuPage::Fight) {
                            team[active].terastallized = true;
                            stats.tera_used = true;
                            let msg = format!("✦ {} TERASTALLIZED into pure {} type! (2x STAB Boost!) ✦", team[active].name, team[active].tera_type);
                            push_log(logs, msg, (255, 130, 235));
                            force_ui = true;
                            continue;
                        }

                        match page {
                            MenuPage::Main => match k.code {
                                KeyCode::Char('1') | KeyCode::Char('f') | KeyCode::Char('F') => { page = MenuPage::Fight; force_ui = true; }
                                KeyCode::Char('2') | KeyCode::Char('i') | KeyCode::Char('I') => { page = MenuPage::BagItems; force_ui = true; }
                                KeyCode::Char('3') | KeyCode::Char('s') | KeyCode::Char('S') => { page = MenuPage::Team; force_ui = true; }
                                KeyCode::Char('4') => { page = MenuPage::Music; force_ui = true; }
                                KeyCode::Char('5') | KeyCode::Esc => return PlayerAction::Quit,
                                KeyCode::Char('b') | KeyCode::Char('B') => {
                                    let m = bgm.is_muted(); bgm.stop(); *track = track.next(); *bgm = BgmPlayer::start(*track, m); force_ui = true;
                                }
                                _ => {}
                            },
                            MenuPage::Fight => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Right => {
                                    let tot = team[active].total_move_pages();
                                    *move_page = (*move_page + 1) % tot;
                                    team[active].ensure_move_page(*move_page);
                                    force_ui = true;
                                }
                                KeyCode::Left => {
                                    let tot = team[active].total_move_pages();
                                    *move_page = (*move_page + tot - 1) % tot;
                                    team[active].ensure_move_page(*move_page);
                                    force_ui = true;
                                }
                                KeyCode::Char(c) if ('1'..='4').contains(&c) => {
                                    let slot = (c as usize) - ('1' as usize);
                                    let pg = *move_page;
                                    let locked = team[active].choice_lock.clone();
                                    let is_av = team[active].item == CompItem::AssaultVest;
                                    let ok = team[active].ensure_move_page(pg).get(slot).map(|m| {
                                        m.pp > 0 && !(is_av && m.is_status) && locked.as_ref().map(|l| l == &m.name).unwrap_or(true)
                                    }).unwrap_or(false);
                                    if ok { return PlayerAction::Move { page: pg, slot }; }
                                }
                                _ => {}
                            },
                            MenuPage::BagItems => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Left | KeyCode::Right | KeyCode::Tab => { page = MenuPage::BagBalls; force_ui = true; }
                                KeyCode::Char('1') if bag.hyper_potions > 0 => return PlayerAction::HyperPotion,
                                KeyCode::Char('2') if bag.max_potions > 0 => return PlayerAction::MaxPotion,
                                KeyCode::Char('3') if bag.full_restores > 0 => return PlayerAction::FullRestore,
                                KeyCode::Char('4') if bag.max_elixirs > 0 => return PlayerAction::MaxElixir,
                                KeyCode::Char('5') if bag.x_attacks > 0 => return PlayerAction::XAttack,
                                KeyCode::Char('6') if bag.x_sp_atks > 0 => return PlayerAction::XSpAtk,
                                KeyCode::Char('7') if bag.x_speeds > 0 => return PlayerAction::XSpeed,
                                KeyCode::Char('8') if bag.revives > 0 && team.iter().any(|f| f.hp <= 0) => return PlayerAction::Revive,
                                _ => {}
                            },
                            MenuPage::BagBalls => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Left | KeyCode::Right | KeyCode::Tab => { page = MenuPage::BagItems; force_ui = true; }
                                KeyCode::Char('1') if bag.poke_balls > 0 => return PlayerAction::ThrowBall(BallKind::Poke),
                                KeyCode::Char('2') if bag.great_balls > 0 => return PlayerAction::ThrowBall(BallKind::Great),
                                KeyCode::Char('3') if bag.ultra_balls > 0 => return PlayerAction::ThrowBall(BallKind::Ultra),
                                KeyCode::Char('4') if bag.quick_balls > 0 => return PlayerAction::ThrowBall(BallKind::Quick),
                                KeyCode::Char('5') if bag.timer_balls > 0 => return PlayerAction::ThrowBall(BallKind::Timer),
                                KeyCode::Char('6') if bag.master_balls > 0 => return PlayerAction::ThrowBall(BallKind::Master),
                                _ => {}
                            },
                            MenuPage::Team => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace if !force_switch => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Char(c) if ('1'..='3').contains(&c) => {
                                    let idx = (c as usize) - ('1' as usize);
                                    if idx != active && team.get(idx).map(|f| f.hp > 0).unwrap_or(false) {
                                        return PlayerAction::Switch(idx);
                                    }
                                }
                                _ => {}
                            },
                            MenuPage::Music => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Char(c) if ('1'..='8').contains(&c) => {
                                    let idx = (c as usize) - ('1' as usize);
                                    bgm.stop();
                                    *track = BgmTrack::from_index(idx);
                                    *bgm = BgmPlayer::start(*track, false);
                                    force_ui = true;
                                }
                                _ => {}
                            },
                        }
                    }
                    Event::Resize(_, _) => { gfx.invalidate(); force_ui = true; }
                    _ => {}
                }
            }
        }
    }
}

fn push_log(logs: &mut Vec<(String, Rgb)>, msg: String, col: Rgb) {
    logs.push((msg, col));
    if logs.len() > 30 { logs.remove(0); }
}

fn apply_entry_abilities(f_in: &mut Fighter, foe: &mut Fighter, field: &mut FieldState) -> Option<String> {
    let ab = f_in.ability.clone();
    let low = ab.to_lowercase();
    if low.contains("drought") || low.contains("desolate land") {
        field.weather = Weather::Sun(5);
        return Some(format!("{}'s {} intensified the sun!", f_in.name, ab));
    }
    if low.contains("drizzle") || low.contains("primordial sea") {
        field.weather = Weather::Rain(5);
        return Some(format!("{}'s {} summoned heavy rain!", f_in.name, ab));
    }
    if low.contains("sand stream") {
        field.weather = Weather::Sand(5);
        return Some(format!("{}'s {} whipped up a sandstorm!", f_in.name, ab));
    }
    if low.contains("snow warning") {
        field.weather = Weather::Snow(5);
        return Some(format!("{}'s {} summoned snow!", f_in.name, ab));
    }
    if low.contains("electric surge") || low.contains("hadron engine") {
        field.terrain = Terrain::Electric(5);
        return Some(format!("{}'s {} electrified the battlefield!", f_in.name, ab));
    }
    if low.contains("grassy surge") {
        field.terrain = Terrain::Grassy(5);
        return Some(format!("{}'s {} grew Grassy Terrain!", f_in.name, ab));
    }
    if low.contains("psychic surge") {
        field.terrain = Terrain::Psychic(5);
        return Some(format!("{}'s {} warped Psychic Terrain!", f_in.name, ab));
    }
    if low.contains("misty surge") {
        field.terrain = Terrain::Misty(5);
        return Some(format!("{}'s {} shrouded the field in Mist!", f_in.name, ab));
    }
    if low.contains("intimidate") {
        foe.stages[0] = (foe.stages[0] - 1).clamp(-6, 6);
        return Some(format!("{}'s Intimidate cut {}'s Attack (-1)!", f_in.name, foe.name));
    }
    None
}

fn apply_entry_hazards(f: &mut Fighter, side: &mut SideField) -> Option<String> {
    if f.item == CompItem::HeavyDutyBoots { return None; }
    let mut notes = Vec::new();
    if side.stealth_rock {
        let rk = defensive_multipliers(&f.active_types()).get("Rock").copied().unwrap_or(1.0);
        let dmg = ((f.max_hp as f32 * 0.125 * rk).round() as i32).max(1);
        f.hp = (f.hp - dmg).max(0);
        notes.push(format!("Stealth Rock -{} HP", dmg));
    }
    if f.is_grounded() {
        if side.spikes > 0 {
            let frac = match side.spikes { 1 => 0.125, 2 => 0.166, _ => 0.25 };
            let dmg = ((f.max_hp as f32 * frac).round() as i32).max(1);
            f.hp = (f.hp - dmg).max(0);
            notes.push(format!("Spikes -{} HP", dmg));
        }
        if side.toxic_spikes > 0 {
            if f.active_types().iter().any(|t| t.eq_ignore_ascii_case("Poison")) {
                side.toxic_spikes = 0;
                notes.push("absorbed Toxic Spikes".into());
            } else if f.status == Status::None && !f.active_types().iter().any(|t| t.eq_ignore_ascii_case("Steel")) {
                f.status = Status::Poison(if side.toxic_spikes >= 2 { 2 } else { 1 });
                notes.push("badly poisoned".into());
            }
        }
        if side.sticky_web {
            f.stages[4] = (f.stages[4] - 1).clamp(-6, 6);
            notes.push("Sticky Web (-1 Spe)".into());
        }
    }
    if notes.is_empty() { None } else { Some(format!("{} entered hazards: {}!", f.name, notes.join(", "))) }
}

#[allow(clippy::too_many_arguments)]
fn execute_move(
    out: &mut io::Stdout, gfx: &mut ArenaGfx, team: &mut [Fighter], active: usize, p2: &mut Fighter,
    p1_atk: bool, mv: BattleMove, title: &str, field: &mut FieldState, logs: &mut Vec<(String, Rgb)>,
    bgm_label: &str, move_page: usize, rng: &mut u32, crit_bonus: bool, stats: &mut MatchStats,
) {
    let mut next_r = || -> u32 { *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223); *rng >> 16 };
    let r = next_r();

    let blocked = {
        let atk = if p1_atk { &mut team[active] } else { &mut *p2 };
        match atk.status {
            Status::Sleep(rem) if rem > 1 => { atk.status = Status::Sleep(rem - 1); Some(format!("{} is fast asleep!", atk.name)) }
            Status::Sleep(_) => { atk.status = Status::None; None }
            Status::Paralyze if r % 4 == 0 => Some(format!("{} is paralyzed and can't move!", atk.name)),
            _ => None,
        }
    };
    if let Some(msg) = blocked {
        push_log(logs, msg.clone(), (255, 215, 70));
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, (255, 215, 70), bgm_label, move_page, Pose::default(), Pose::default(), 650);
        return;
    }

    {
        let atk = if p1_atk { &mut team[active] } else { &mut *p2 };
        if matches!(atk.item, CompItem::ChoiceBand | CompItem::ChoiceSpecs | CompItem::ChoiceScarf) && atk.choice_lock.is_none() {
            atk.choice_lock = Some(mv.name.clone());
        }
    }
    let atk_name = if p1_atk { team[active].name.clone() } else { p2.name.clone() };
    let atk_col = if p1_atk { team[active].color } else { p2.color };

    animate_attack_fx(out, gfx, team, active, p2, title, *field, logs, &mv, p1_atk, bgm_label, move_page);

    let nl = mv.name.to_lowercase();
    if nl == "protect" || nl == "detect" || nl == "king's shield" || nl == "spiky shield" {
        if p1_atk { team[active].protected = true; } else { p2.protected = true; }
        let msg = format!("{} protected itself!", atk_name);
        push_log(logs, msg.clone(), (110, 235, 255));
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, (110, 235, 255), bgm_label, move_page, Pose::default(), Pose::default(), 600);
        return;
    }

    if !mv.target_self && (if p1_atk { p2.protected } else { team[active].protected }) {
        let def_n = if p1_atk { &p2.name } else { &team[active].name };
        let msg = format!("{} protected itself from {}!", def_n, mv.name);
        push_log(logs, msg.clone(), (110, 235, 255));
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, (110, 235, 255), bgm_label, move_page, Pose::default(), Pose::default(), 620);
        return;
    }

    if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
        let msg = format!("{} used {} — MISSED!", atk_name, mv.name);
        push_log(logs, msg.clone(), (200, 200, 215));
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, (200, 200, 215), bgm_label, move_page, Pose::default(), Pose::default(), 600);
        return;
    }

    if mv.is_status {
        let mut msg = format!("{} used {}!", atk_name, mv.name);
        if nl == "stealth rock" {
            if p1_atk { field.p2.stealth_rock = true; } else { field.p1.stealth_rock = true; }
            msg = format!("{} set Stealth Rock on the opposing side!", atk_name);
        } else if nl == "spikes" {
            let s = if p1_atk { &mut field.p2.spikes } else { &mut field.p1.spikes };
            *s = (*s + 1).min(3);
            msg = format!("{} scattered Spikes (Layer {})!", atk_name, *s);
        } else if nl == "toxic spikes" {
            let s = if p1_atk { &mut field.p2.toxic_spikes } else { &mut field.p1.toxic_spikes };
            *s = (*s + 1).min(2);
            msg = format!("{} set Toxic Spikes (Layer {})!", atk_name, *s);
        } else if nl == "sticky web" {
            if p1_atk { field.p2.sticky_web = true; } else { field.p1.sticky_web = true; }
            msg = format!("{} spun a Sticky Web!", atk_name);
        } else if nl == "defog" {
            field.p1.clear_hazards(); field.p2.clear_hazards();
            field.p2.reflect = 0; field.p2.light_screen = 0; field.p2.aurora_veil = 0;
            msg = format!("{} blew away all hazards and screens with Defog!", atk_name);
        } else if nl == "reflect" {
            if p1_atk { field.p1.reflect = 5; } else { field.p2.reflect = 5; }
            msg = format!("{} raised Reflect (5 turns, 0.5x Phys)!", atk_name);
        } else if nl == "light screen" {
            if p1_atk { field.p1.light_screen = 5; } else { field.p2.light_screen = 5; }
            msg = format!("{} raised Light Screen (5 turns, 0.5x Spec)!", atk_name);
        } else if nl == "aurora veil" {
            if p1_atk { field.p1.aurora_veil = 5; } else { field.p2.aurora_veil = 5; }
            msg = format!("{} raised Aurora Veil (5 turns, 0.5x ALL dmg)!", atk_name);
        } else if nl == "tailwind" {
            if p1_atk { field.p1.tailwind = 4; } else { field.p2.tailwind = 4; }
            msg = format!("{} whipped up a Tailwind (2x Speed for 4 turns)!", atk_name);
        } else if nl == "trick room" {
            field.trick_room = if field.trick_room > 0 { 0 } else { 5 };
            msg = if field.trick_room > 0 { format!("{} twisted dimensions with Trick Room (5 turns)!", atk_name) }
                else { format!("{} restored normal dimensions!", atk_name) };
        } else if nl == "leech seed" {
            let def = if p1_atk { &mut *p2 } else { &mut team[active] };
            if !def.active_types().iter().any(|t| t.eq_ignore_ascii_case("Grass")) {
                def.leech_seeded = true;
                msg = format!("{} planted Leech Seed on {}!", atk_name, def.name);
            }
        } else if mv.healing > 0 {
            let h = {
                let atk = if p1_atk { &mut team[active] } else { &mut *p2 };
                let heal = (atk.max_hp * mv.healing / 100).max(25);
                atk.hp = (atk.hp + heal).min(atk.max_hp);
                heal
            };
            msg = format!("{} used {} and recovered +{} HP!", atk_name, mv.name, h);
        } else if !mv.stat_changes.is_empty() {
            let tgt = if mv.target_self == p1_atk { &mut team[active] } else { &mut *p2 };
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
            let def = if p1_atk { &mut *p2 } else { &mut team[active] };
            if def.status == Status::None && !(matches!(field.terrain, Terrain::Misty(_)) && def.is_grounded()) {
                match mv.ailment.as_str() {
                    "burn" => { def.status = Status::Burn; msg = format!("{} burned {}!", atk_name, def.name); }
                    "paralysis" => { def.status = Status::Paralyze; msg = format!("{} paralyzed {}!", atk_name, def.name); }
                    "sleep" => { def.status = Status::Sleep(((r % 3) + 1) as u8); msg = format!("{} put {} to sleep!", atk_name, def.name); }
                    "poison" => { def.status = Status::Poison(1); msg = format!("{} badly poisoned {}!", atk_name, def.name); }
                    "freeze" => { def.status = Status::Frostbite; msg = format!("{} frostbit {}!", atk_name, def.name); }
                    _ => {}
                }
            }
        }
        push_log(logs, msg.clone(), atk_col);
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, atk_col, bgm_label, move_page, Pose::default(), Pose::default(), 680);
        return;
    }

    let crit_mod = if p1_atk && crit_bonus { 8 } else { 16 };
    let crit = r % crit_mod == 0;
    let roll = 0.85 + ((r % 16) as f32 * 0.01);
    let (mut dmg, eff, ab) = if p1_atk {
        calc_dmg(&mv, &team[active], p2, field.p2, *field, crit, roll)
    } else {
        calc_dmg(&mv, p2, &team[active], field.p1, *field, crit, roll)
    };

    if let Some(ab_name) = ab {
        let def = if p1_atk { &mut *p2 } else { &mut team[active] };
        if ab_name == "Flash Fire" { def.flash_fire = true; }
        else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
        let msg = format!("{}'s {} negated {}!", def.name, ab_name, mv.name);
        push_log(logs, msg.clone(), (110, 235, 255));
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, (110, 235, 255), bgm_label, move_page, Pose::default(), Pose::default(), 680);
        return;
    }

    if eff == 0.0 {
        let def_n = if p1_atk { &p2.name } else { &team[active].name };
        let msg = format!("{} used {} — No effect on {}!", atk_name, mv.name, def_n);
        push_log(logs, msg.clone(), (180, 185, 200));
        animate_pause(out, gfx, team, active, p2, title, *field, logs, &msg, (180, 185, 200), bgm_label, move_page, Pose::default(), Pose::default(), 650);
        return;
    }

    let mut extra = String::new();
    {
        let def = if p1_atk { &mut *p2 } else { &mut team[active] };
        if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 {
            if def.ability_is("sturdy") { dmg = def.hp - 1; extra.push_str(" [Sturdy!]"); }
            else if def.item == CompItem::FocusSash { def.item = CompItem::None; dmg = def.hp - 1; extra.push_str(" [Focus Sash!]"); }
        }
        def.hp = (def.hp - dmg).max(0);
        if def.item == CompItem::AirBalloon && dmg > 0 { def.item = CompItem::None; extra.push_str(" [Balloon popped!]"); }
        if def.hp > 0 && def.item == CompItem::SitrusBerry && def.hp * 2 <= def.max_hp {
            def.item = CompItem::None;
            let bh = (def.max_hp / 4).max(30);
            def.hp = (def.hp + bh).min(def.max_hp);
            extra.push_str(&format!(" [Sitrus +{}]", bh));
        }
        if def.hp > 0 && def.item == CompItem::WeaknessPolicy && eff >= 1.9 {
            def.item = CompItem::None;
            def.stages[0] = (def.stages[0] + 2).clamp(-6, 6);
            def.stages[2] = (def.stages[2] + 2).clamp(-6, 6);
            extra.push_str(" [Weakness Policy +2!]");
        }
    }
    {
        let def_helmet = if p1_atk { p2.item == CompItem::RockyHelmet } else { team[active].item == CompItem::RockyHelmet };
        let atk = if p1_atk { &mut team[active] } else { &mut *p2 };
        if mv.drain > 0 && dmg > 0 {
            let h = (dmg * mv.drain / 100).max(1);
            atk.hp = (atk.hp + h).min(atk.max_hp);
            extra.push_str(&format!(" (+{} drain)", h));
        } else if mv.drain < 0 && dmg > 0 {
            let rec = (dmg * (-mv.drain) / 100).max(1);
            atk.hp = (atk.hp - rec).max(0);
            extra.push_str(&format!(" (-{} recoil)", rec));
        }
        if atk.item == CompItem::LifeOrb && dmg > 0 && atk.hp > 0 {
            let lo = (atk.max_hp / 10).max(1);
            atk.hp = (atk.hp - lo).max(0);
            extra.push_str(&format!(" (-{} Orb)", lo));
        }
        if def_helmet && mv.is_physical && dmg > 0 && atk.hp > 0 {
            let rh = (atk.max_hp / 6).max(1);
            atk.hp = (atk.hp - rh).max(0);
            extra.push_str(&format!(" (-{} Helmet)", rh));
        }
        if nl == "rapid spin" && dmg > 0 {
            let cleared = if p1_atk { field.p1.clear_hazards() } else { field.p2.clear_hazards() };
            atk.stages[4] = (atk.stages[4] + 1).clamp(-6, 6);
            if cleared { extra.push_str(" [Hazards cleared +1 Spe]"); }
        }
        if nl == "close combat" || nl == "headlong rush" { atk.stages[1] = (atk.stages[1] - 1).clamp(-6, 6); atk.stages[3] = (atk.stages[3] - 1).clamp(-6, 6); }
        else if nl == "draco meteor" || nl == "overheat" || nl == "leaf storm" || nl == "fleur cannon" { atk.stages[2] = (atk.stages[2] - 2).clamp(-6, 6); }
    }

    if p1_atk {
        stats.dmg_dealt += dmg;
        stats.biggest_hit = stats.biggest_hit.max(dmg);
        if crit { stats.crits += 1; }
        if eff >= 1.9 { stats.super_eff += 1; }
        if p2.hp == 0 && team[active].ability_is("moxie") { team[active].stages[0] = (team[active].stages[0] + 1).clamp(-6, 6); }
    } else {
        stats.dmg_taken += dmg;
    }

    let eff_tag = if eff >= 3.9 { " SUPER EFFECTIVE (4x)!" } else if eff >= 1.9 { " Super Effective (2x)!" } else if eff <= 0.51 { " Resisted..." } else { "" };
    let crit_tag = if crit { " CRIT!" } else { "" };
    let msg = format!("{} -> {} ({}) -{} HP!{}{}{}", atk_name, mv.name, mv.mtype, dmg, crit_tag, eff_tag, extra);
    let col = if eff >= 1.9 || crit { (255, 110, 90) } else { type_rgb(&mv.mtype) };
    push_log(logs, msg.clone(), col);
    animate_hit_blink(out, gfx, team, active, p2, title, *field, logs, &msg, col, !p1_atk, bgm_label, move_page);
}

fn end_of_turn_effects(f: &mut Fighter, foe: &mut Fighter, field: FieldState) -> Vec<String> {
    let mut notes = Vec::new();
    if f.hp <= 0 { return notes; }
    f.protected = false;
    if f.item == CompItem::Leftovers && f.hp < f.max_hp {
        let h = (f.max_hp / 16).max(1);
        f.hp = (f.hp + h).min(f.max_hp);
        notes.push(format!("{} Leftovers +{} HP", f.name, h));
    }
    if matches!(field.terrain, Terrain::Grassy(_)) && f.is_grounded() && f.hp < f.max_hp {
        let h = (f.max_hp / 16).max(1);
        f.hp = (f.hp + h).min(f.max_hp);
        notes.push(format!("Grassy Terrain +{} HP", h));
    }
    if f.ability_is("speed boost") && f.stages[4] < 6 {
        f.stages[4] += 1;
        notes.push(format!("{} Speed Boost +1", f.name));
    }
    if f.leech_seeded && foe.hp > 0 {
        let d = (f.max_hp / 8).max(1);
        f.hp = (f.hp - d).max(0);
        foe.hp = (foe.hp + d).min(foe.max_hp);
        notes.push(format!("Leech Seed drained {} HP", d));
    }
    if matches!(field.weather, Weather::Sand(_)) && !f.active_types().iter().any(|t| matches!(t.to_lowercase().as_str(), "rock" | "ground" | "steel")) {
        let d = (f.max_hp / 16).max(1);
        f.hp = (f.hp - d).max(0);
        notes.push(format!("Sandstorm -{} HP", d));
    }
    match f.status {
        Status::Burn | Status::Frostbite => {
            let d = (f.max_hp / 16).max(1);
            f.hp = (f.hp - d).max(0);
            notes.push(format!("Status -{} HP", d));
        }
        Status::Poison(n) => {
            let d = (f.max_hp * n as i32 / 16).max(1);
            f.hp = (f.hp - d).max(0);
            f.status = Status::Poison(n.saturating_add(1).min(6));
            notes.push(format!("Toxic -{} HP", d));
        }
        _ => {}
    }
    notes
}

fn streak_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_streak.json"); d }
fn history_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_history.json"); d }

fn read_streak_json() -> Value {
    fs::read_to_string(streak_path()).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({ "current": 0, "best": 0, "wins": 0, "losses": 0, "tower_best": 0, "elo": 1200 }))
}

fn elo_tier(elo: i64) -> (&'static str, Rgb) {
    if elo >= 1800 { ("GRANDMASTER", (255, 110, 235)) }
    else if elo >= 1550 { ("MASTER BALL", (185, 115, 255)) }
    else if elo >= 1350 { ("ULTRA BALL", (255, 215, 70)) }
    else if elo >= 1200 { ("GREAT BALL", (80, 225, 255)) }
    else { ("POKE BALL", (240, 120, 120)) }
}

fn record_ranked_result(won: bool, p1_name: &str, p2_name: &str, turns: u32) -> (i64, i64, i64) {
    let s = read_streak_json();
    let cur = s["current"].as_i64().or_else(|| s["current_streak"].as_i64()).unwrap_or(0);
    let best = s["best"].as_i64().or_else(|| s["best_streak"].as_i64()).unwrap_or(0);
    let wins = s["wins"].as_i64().unwrap_or(0);
    let losses = s["losses"].as_i64().unwrap_or(0);
    let tower_best = s["tower_best"].as_i64().unwrap_or(0);
    let elo = s["elo"].as_i64().unwrap_or(1200);
    let delta = if won { 24 + (cur.min(5) * 3) } else { -18 };
    let new_elo = (elo + delta).max(800);
    let (new_cur, new_best, new_w, new_l) = if won { let nc = cur + 1; (nc, best.max(nc), wins + 1, losses) } else { (0, best, wins, losses + 1) };
    let updated = json!({ "current": new_cur, "best": new_best, "wins": new_w, "losses": new_l, "tower_best": tower_best, "elo": new_elo });
    let _ = fs::write(streak_path(), serde_json::to_string_pretty(&updated).unwrap_or_default());

    let mut hist: Vec<Value> = fs::read_to_string(history_path()).ok().and_then(|c| serde_json::from_str::<Vec<Value>>(&c).ok()).unwrap_or_default();
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    hist.push(json!({ "ts": ts, "player": p1_name, "opponent": p2_name, "result": if won { "WIN" } else { "LOSS" }, "turns": turns, "elo": new_elo }));
    if hist.len() > 50 { hist.drain(0..(hist.len() - 50)); }
    let _ = fs::write(history_path(), serde_json::to_string_pretty(&hist).unwrap_or_default());
    (new_elo, delta, new_cur)
}

fn record_tower_floor(floor_cleared: u32) {
    let s = read_streak_json();
    let updated = json!({
        "current": s["current"].as_i64().unwrap_or(0),
        "best": s["best"].as_i64().unwrap_or(0),
        "wins": s["wins"].as_i64().unwrap_or(0),
        "losses": s["losses"].as_i64().unwrap_or(0),
        "tower_best": s["tower_best"].as_i64().unwrap_or(0).max(floor_cleared as i64),
        "elo": s["elo"].as_i64().unwrap_or(1200)
    });
    let _ = fs::write(streak_path(), serde_json::to_string_pretty(&updated).unwrap_or_default());
}

pub fn show_streak() {
    let s = read_streak_json();
    let cur = s["current"].as_i64().unwrap_or(0);
    let best = s["best"].as_i64().unwrap_or(0);
    let wins = s["wins"].as_i64().unwrap_or(0);
    let losses = s["losses"].as_i64().unwrap_or(0);
    let tower = s["tower_best"].as_i64().unwrap_or(0);
    let elo = s["elo"].as_i64().unwrap_or(1200);
    let (tier, tc) = elo_tier(elo);
    println!("\n  {}", "POKEFACT PRO LADDER & TOWER RECORDS".bright_cyan().bold());
    println!("  {}", "──────────────────────────────────────────────".dimmed());
    println!("  Ladder Rating     : {} ELO [{}]", elo.to_string().bright_white().bold(), tier.truecolor(tc.0, tc.1, tc.2).bold());
    println!("  Ranked Win Streak : {}  (Best: {})", cur.to_string().bright_yellow().bold(), best.to_string().bright_green().bold());
    println!("  Total W / L       : {} W  /  {} L", wins.to_string().green().bold(), losses.to_string().red().bold());
    println!("  Battle Tower Best : Floor {}\n", tower.to_string().bright_magenta().bold());
}

pub fn show_history() {
    let hist: Vec<Value> = fs::read_to_string(history_path()).ok().and_then(|c| serde_json::from_str::<Vec<Value>>(&c).ok()).unwrap_or_default();
    println!("\n  {}", "RECENT PRO BATTLE LOG".bright_cyan().bold());
    println!("  {}", "──────────────────────────────────────────────────────────".dimmed());
    if hist.is_empty() { println!("  No battles recorded yet. Run `pokefact --battle gengar` to start!\n"); return; }
    for (i, item) in hist.iter().rev().take(20).enumerate() {
        let res = item["result"].as_str().unwrap_or("?");
        let rc = if res == "WIN" { res.green().bold() } else { res.red().bold() };
        println!("  {:>2}. [{}] {} vs {} ({} turns | ELO {})", i + 1, rc, item["player"].as_str().unwrap_or("?").bright_white().bold(), item["opponent"].as_str().unwrap_or("?").bright_yellow(), item["turns"].as_u64().unwrap_or(0), item["elo"].as_i64().unwrap_or(1200));
    }
    println!();
}

fn show_post_battle_console(
    out: &mut io::Stdout,
    won: bool,
    caught: bool,
    p1_name: &str,
    p2_name: &str,
    stats: MatchStats,
    elo_info: Option<(i64, i64, i64)>,
    tower_floor: Option<u32>,
) {
    let start = Instant::now();
    loop {
        let (tw, th) = term_dims();
        let w = tw.saturating_sub(4).clamp(48, 86).min(tw);
        let cw = w.saturating_sub(4);
        let col0 = tw.saturating_sub(w) / 2 + 1;
        let row0 = th.saturating_sub(17) / 2 + 1;
        let pulse = ((start.elapsed().as_millis() / 320) % 2) == 0;
        let bcol: Rgb = if caught { if pulse { (255, 215, 70) } else { (80, 240, 255) } }
            else if won { if pulse { (90, 245, 130) } else { (255, 215, 70) } }
            else if pulse { (255, 85, 85) } else { (190, 60, 90) };
        let bv = "│".truecolor(bcol.0, bcol.1, bcol.2).to_string();

        let banner_art: [&str; 3] = if caught {
            ["★  C A P T U R E   C O N F I R M E D !  ★", "POKEMON REGISTERED TO YOUR PC --BOX!", "══════════════════════════════════════"]
        } else if won {
            ["★   V I C T O R Y   A C H I E V E D !   ★", "CHAMPION-CLASS TACTICAL EXECUTION", "══════════════════════════════════════"]
        } else {
            ["✖    D E F E A T  —  B L A C K E D  O U T    ✖", "ANALYZE THE MATCHUP & RUN IT BACK", "══════════════════════════════════════"]
        };

        let mut buf = String::with_capacity(6144);
        buf.push_str("\x1b[?2026h\x1b_Ga=d,d=A\x1b\\\x1b[2J");
        let mut r = row0;
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, format!("╭{}╮", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2))); r += 1;
        for bl in banner_art {
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(bl, cw).truecolor(bcol.0, bcol.1, bcol.2).bold(), bv)); r += 1;
        }
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2))); r += 1;
        let vs_l = format!("MATCHUP: {}  vs  {}  ({} Turns)", p1_name, p2_name, stats.turns.max(1));
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&vs_l, cw).bright_white().bold(), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&format!("Total Damage Dealt: {} HP  |  Damage Taken: {} HP", stats.dmg_dealt, stats.dmg_taken), cw).truecolor(130, 225, 255), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&format!("Biggest Single Hit: {} HP  |  Crits: {}  |  Super Effective: {}", stats.biggest_hit, stats.crits, stats.super_eff), cw).truecolor(255, 215, 110), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&format!("Terastallization Used: {}", if stats.tera_used { "YES (★)" } else { "NO" }), cw).truecolor(255, 145, 235), bv)); r += 1;

        if let Some((elo, delta, streak)) = elo_info {
            let (tier, tc) = elo_tier(elo);
            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2))); r += 1;
            let elo_l = format!("RANKED ELO: {} ({:+})  |  TIER: {}  |  STREAK: {}", elo, delta, tier, streak);
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&elo_l, cw).truecolor(tc.0, tc.1, tc.2).bold(), bv)); r += 1;
        }
        if let Some(fl) = tower_floor {
            buf.push_str(&format!("\x1b[{};{}H{}", r, col0, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2))); r += 1;
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&format!("BATTLE TOWER PROGRESS: {} FLOOR(S) CLEARED", fl), cw).bright_magenta().bold(), bv)); r += 1;
        }
        if caught {
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&format!("★ {} was added to your PC Box! View with `pokefact --box` ★", p2_name), cw).truecolor(90, 245, 130).bold(), bv)); r += 1;
        }
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2))); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str("Press [ENTER], [SPACE], or [Q] to Continue", cw).truecolor(185, 210, 235).bold(), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", r, col0, format!("╰{}╯", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2)));
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();

        if event::poll(Duration::from_millis(80)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() {
                if k.kind == KeyEventKind::Press && matches!(k.code, KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc) {
                    break;
                }
            }
        }
    }
}

enum DuelOutcome {
    PlayerWon(MatchStats),
    PlayerLost(MatchStats),
    Caught(MatchStats),
    Fled,
}

#[allow(clippy::too_many_arguments)]
fn run_interactive_duel(
    out: &mut io::Stdout, gfx: &mut ArenaGfx, team: &mut [Fighter], active: &mut usize, enemy: &mut Fighter,
    title: &str, bag: &mut Bag, relics: TowerRelics, bgm: &mut BgmPlayer, track: &mut BgmTrack,
) -> DuelOutcome {
    let mut rng = rand_seed();
    let mut field = FieldState::default();
    let mut logs: Vec<(String, Rgb)> = Vec::new();
    let mut stats = MatchStats::default();
    let mut move_page: usize = 0;

    push_log(&mut logs, format!("A wild {} appeared! ({} | {})", enemy.name, enemy.item.tag(), enemy.ability), (255, 225, 110));
    if let Some(m) = apply_entry_abilities(&mut team[*active], enemy, &mut field) { push_log(&mut logs, m, (110, 235, 255)); }
    if let Some(m) = apply_entry_abilities(enemy, &mut team[*active], &mut field) { push_log(&mut logs, m, (255, 155, 110)); }
    let _ = spawn_play_cry(enemy.id, enemy.raw_slug.clone(), enemy.cry_url.clone());

    loop {
        let action = wait_player_action(out, gfx, team, *active, enemy, title, field, &mut logs, *bag, &mut move_page, false, bgm, track, &mut stats);
        let bgm_lbl = if bgm.is_muted() { "OFF" } else { track.name() };

        match action {
            PlayerAction::Quit => return DuelOutcome::Fled,
            PlayerAction::Switch(ni) => {
                if team[*active].ability_is("regenerator") && team[*active].hp > 0 {
                    let h = team[*active].max_hp / 3;
                    team[*active].hp = (team[*active].hp + h).min(team[*active].max_hp);
                }
                team[*active].choice_lock = None;
                team[*active].stages = [0; 5];
                *active = ni;
                move_page = 0;
                gfx.invalidate();
                let msg = format!("Go! {}!", team[*active].name);
                push_log(&mut logs, msg.clone(), team[*active].color);
                if let Some(hm) = apply_entry_hazards(&mut team[*active], &mut field.p1) { push_log(&mut logs, hm, (255, 120, 100)); }
                if let Some(am) = apply_entry_abilities(&mut team[*active], enemy, &mut field) { push_log(&mut logs, am, (110, 235, 255)); }
                let _ = spawn_play_cry(team[*active].id, team[*active].raw_slug.clone(), team[*active].cry_url.clone());
                animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &msg, team[*active].color, bgm_lbl, move_page, Pose::default(), Pose::default(), 620);
                if team[*active].hp > 0 {
                    let ai_i = ai_pick_move(enemy, &team[*active], field.p2, field.p1, field);
                    let e_mv = enemy.moves[ai_i].clone();
                    if enemy.moves[ai_i].pp > 0 { enemy.moves[ai_i].pp -= 1; }
                    execute_move(out, gfx, team, *active, enemy, false, e_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                }
                stats.turns += 1;
            }
            PlayerAction::HyperPotion | PlayerAction::MaxPotion | PlayerAction::FullRestore | PlayerAction::MaxElixir | PlayerAction::XAttack | PlayerAction::XSpAtk | PlayerAction::XSpeed | PlayerAction::Revive => {
                let (msg, col) = match action {
                    PlayerAction::HyperPotion => {
                        bag.hyper_potions -= 1;
                        let h = (team[*active].max_hp / 2).max(50);
                        team[*active].hp = (team[*active].hp + h).min(team[*active].max_hp);
                        (format!("Hyper Potion restored +{} HP to {}!", h, team[*active].name), (90, 235, 115))
                    }
                    PlayerAction::MaxPotion => {
                        bag.max_potions -= 1;
                        team[*active].hp = team[*active].max_hp;
                        (format!("Max Potion fully healed {}!", team[*active].name), (80, 240, 255))
                    }
                    PlayerAction::FullRestore => {
                        bag.full_restores -= 1;
                        team[*active].hp = team[*active].max_hp;
                        team[*active].status = Status::None;
                        (format!("Full Restore healed & cured {}!", team[*active].name), (80, 240, 255))
                    }
                    PlayerAction::MaxElixir => {
                        bag.max_elixirs -= 1;
                        for m in &mut team[*active].moves { m.pp = m.max_pp; }
                        for list in team[*active].move_pages.values_mut() { for m in list { m.pp = m.max_pp; } }
                        (format!("Max Elixir restored ALL PP for {}!", team[*active].name), (255, 145, 235))
                    }
                    PlayerAction::XAttack => {
                        bag.x_attacks -= 1;
                        team[*active].stages[0] = (team[*active].stages[0] + 2).clamp(-6, 6);
                        (format!("X-Attack boosted {}'s Attack (+2)!", team[*active].name), (255, 155, 85))
                    }
                    PlayerAction::XSpAtk => {
                        bag.x_sp_atks -= 1;
                        team[*active].stages[2] = (team[*active].stages[2] + 2).clamp(-6, 6);
                        (format!("X-Sp.Atk boosted {}'s Sp. Atk (+2)!", team[*active].name), (195, 130, 255))
                    }
                    PlayerAction::XSpeed => {
                        bag.x_speeds -= 1;
                        team[*active].stages[4] = (team[*active].stages[4] + 2).clamp(-6, 6);
                        (format!("X-Speed boosted {}'s Speed (+2)!", team[*active].name), (255, 215, 70))
                    }
                    PlayerAction::Revive => {
                        bag.revives -= 1;
                        if let Some(f) = team.iter_mut().find(|m| m.hp <= 0) {
                            f.hp = f.max_hp / 2;
                            f.status = Status::None;
                            (format!("Revived {} with 50% HP!", f.name), (90, 245, 130))
                        } else { ("No fainted Pokemon!".into(), (200, 200, 210)) }
                    }
                    _ => unreachable!(),
                };
                push_log(&mut logs, msg.clone(), col);
                animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &msg, col, bgm_lbl, move_page, Pose { hide: false, shift: 0, hop: 1 }, Pose::default(), 680);
                let ai_i = ai_pick_move(enemy, &team[*active], field.p2, field.p1, field);
                let e_mv = enemy.moves[ai_i].clone();
                if enemy.moves[ai_i].pp > 0 { enemy.moves[ai_i].pp -= 1; }
                execute_move(out, gfx, team, *active, enemy, false, e_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                stats.turns += 1;
            }
            PlayerAction::ThrowBall(kind) => {
                let (bname, mult) = match kind {
                    BallKind::Poke => { bag.poke_balls -= 1; ("Poke Ball", 1.0f32) }
                    BallKind::Great => { bag.great_balls -= 1; ("Great Ball", 1.5) }
                    BallKind::Ultra => { bag.ultra_balls -= 1; ("Ultra Ball", 2.0) }
                    BallKind::Quick => { bag.quick_balls -= 1; ("Quick Ball", if stats.turns == 0 { 5.0 } else { 1.0 }) }
                    BallKind::Timer => { bag.timer_balls -= 1; ("Timer Ball", (1.0 + stats.turns as f32 * 0.35).min(4.0)) }
                    BallKind::Master => { bag.master_balls -= 1; ("MASTER BALL", 999.0) }
                };
                let hp_frac = enemy.hp as f32 / enemy.max_hp.max(1) as f32;
                let st_bonus = if enemy.status != Status::None { 1.45 } else { 1.0 };
                let chance = if mult > 100.0 { 100u32 } else { (((1.0 - hp_frac * 0.68) * 44.0 * mult * st_bonus).clamp(12.0, 96.0)) as u32 };
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let roll = (rng >> 16) % 100;
                animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &format!("Threw {}... wobble... wobble...", bname), (255, 115, 115), bgm_lbl, move_page, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 950);
                stats.turns += 1;
                if roll < chance {
                    catch_pokemon(&enemy.data);
                    let msg = format!("★ GOTCHA! {} was caught in {} & saved to --box! ★", enemy.name, bname);
                    push_log(&mut logs, msg.clone(), (90, 245, 130));
                    animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &msg, (90, 245, 130), bgm_lbl, move_page, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 900);
                    return DuelOutcome::Caught(stats);
                } else {
                    let msg = format!("{} broke free from the {}!", enemy.name, bname);
                    push_log(&mut logs, msg.clone(), (255, 165, 85));
                    animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &msg, (255, 165, 85), bgm_lbl, move_page, Pose::default(), Pose::default(), 650);
                    let ai_i = ai_pick_move(enemy, &team[*active], field.p2, field.p1, field);
                    let e_mv = enemy.moves[ai_i].clone();
                    if enemy.moves[ai_i].pp > 0 { enemy.moves[ai_i].pp -= 1; }
                    execute_move(out, gfx, team, *active, enemy, false, e_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                }
            }
            PlayerAction::Move { page, slot } => {
                let Some(p_mv) = team[*active].take_move_on_page(page, slot) else { continue; };
                stats.turns += 1;
                let ai_i = ai_pick_move(enemy, &team[*active], field.p2, field.p1, field);
                let e_mv = enemy.moves[ai_i].clone();
                if enemy.moves[ai_i].pp > 0 { enemy.moves[ai_i].pp -= 1; }

                let p_prio = p_mv.priority + if p_mv.is_status && team[*active].ability_is("prankster") { 1 } else { 0 };
                let e_prio = e_mv.priority + if e_mv.is_status && enemy.ability_is("prankster") { 1 } else { 0 };
                let (sp1, sp2) = (eff_speed(&team[*active], field.p1, field), eff_speed(enemy, field.p2, field));
                let p_first = if p_prio != e_prio { p_prio > e_prio }
                    else if sp1 != sp2 { if field.trick_room > 0 { sp1 < sp2 } else { sp1 > sp2 } }
                    else { rng % 2 == 0 };

                if p_first {
                    execute_move(out, gfx, team, *active, enemy, true, p_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                    if enemy.hp > 0 && team[*active].hp > 0 {
                        execute_move(out, gfx, team, *active, enemy, false, e_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                    }
                } else {
                    execute_move(out, gfx, team, *active, enemy, false, e_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                    if team[*active].hp > 0 && enemy.hp > 0 {
                        execute_move(out, gfx, team, *active, enemy, true, p_mv, title, &mut field, &mut logs, bgm_lbl, move_page, &mut rng, relics.crit_bonus, &mut stats);
                    }
                }
            }
        }

        if enemy.hp > 0 && team[*active].hp > 0 {
            let n1 = end_of_turn_effects(&mut team[*active], enemy, field);
            let n2 = end_of_turn_effects(enemy, &mut team[*active], field);
            let combined: Vec<String> = n1.into_iter().chain(n2).collect();
            if !combined.is_empty() {
                let m = combined.join(" | ");
                push_log(&mut logs, m.clone(), (255, 160, 100));
                animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &m, (255, 160, 100), bgm_lbl, move_page, Pose::default(), Pose::default(), 520);
            }
            field.tick();
        }

        if enemy.hp <= 0 {
            let win_msg = format!("★ {} FAINTED! {} WINS in {} turns! ★", enemy.name, team[*active].name, stats.turns);
            push_log(&mut logs, win_msg.clone(), (90, 245, 130));
            animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &win_msg, (90, 245, 130), bgm_lbl, move_page, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 950);
            return DuelOutcome::PlayerWon(stats);
        }

        if team[*active].hp <= 0 {
            let faint_msg = format!("{} fainted!", team[*active].name);
            push_log(&mut logs, faint_msg.clone(), (255, 95, 95));
            animate_pause(out, gfx, team, *active, enemy, title, field, &logs, &faint_msg, (255, 95, 95), bgm_lbl, move_page, Pose { hide: true, shift: 0, hop: 0 }, Pose::default(), 800);
            let alive: Vec<usize> = team.iter().enumerate().filter(|(_, f)| f.hp > 0).map(|(i, _)| i).collect();
            if alive.is_empty() { return DuelOutcome::PlayerLost(stats); }
            else if alive.len() == 1 {
                *active = alive[0];
                move_page = 0;
                gfx.invalidate();
                push_log(&mut logs, format!("Go! {}!", team[*active].name), team[*active].color);
                if let Some(hm) = apply_entry_hazards(&mut team[*active], &mut field.p1) { push_log(&mut logs, hm, (255, 120, 100)); }
            } else {
                match wait_player_action(out, gfx, team, *active, enemy, title, field, &mut logs, *bag, &mut move_page, true, bgm, track, &mut stats) {
                    PlayerAction::Switch(ni) => {
                        *active = ni;
                        move_page = 0;
                        gfx.invalidate();
                        push_log(&mut logs, format!("Go! {}!", team[*active].name), team[*active].color);
                        if let Some(hm) = apply_entry_hazards(&mut team[*active], &mut field.p1) { push_log(&mut logs, hm, (255, 120, 100)); }
                    }
                    _ => return DuelOutcome::Fled,
                }
            }
        }
    }
}

pub fn run_fight_mode(p1_opt: Option<&str>, p2_opt: Option<&str>, muted: bool, shiny: bool, bgm_override: Option<BgmTrack>) {
    let is_ranked = p2_opt.is_none();
    let pick_box = |offset: usize| -> String {
        let bx = load_box_names();
        if bx.is_empty() { ((rand_seed().wrapping_add(offset as u32) % 1025) + 1).to_string() }
        else { bx[(rand_seed() as usize + offset) % bx.len()].clone() }
    };
    let p1_q = match p1_opt { Some("--box") => pick_box(0), Some(q) => q.to_string(), None => ((rand_seed() % 1025) + 1).to_string() };
    let p2_q = match p2_opt { Some("--box") => pick_box(7), Some(q) => q.to_string(), None => ((rand_seed().wrapping_mul(31) % 1025) + 1).to_string() };

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Loading Pro Arena, Movesets & Animated Sprites...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));
    let (d1, d2) = thread::scope(|s| {
        let h1 = s.spawn(|| fetch_pokemon(&p1_q, false));
        let h2 = s.spawn(|| fetch_pokemon(&p2_q, false));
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

    let (p1_name, p2_name) = (f1.name.clone(), f2.name.clone());
    let mut team = vec![f1];
    let mut active = 0usize;
    let mut bag = Bag::for_pro_battle(false);
    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&f2.types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, muted);

    let _guard = BattleScreenGuard::enter();
    let mut out = io::stdout();
    let mut gfx = ArenaGfx::new();
    let title = if is_ranked { format!("PRO RANKED | {} VS {}", p1_name, p2_name) } else { format!("PRO CUSTOM | {} VS {}", p1_name, p2_name) };
    let outcome = run_interactive_duel(&mut out, &mut gfx, &mut team, &mut active, &mut f2, &title, &mut bag, TowerRelics::default(), &mut bgm, &mut track);
    let final_muted = bgm.is_muted();
    bgm.stop();

    match outcome {
        DuelOutcome::PlayerWon(st) => {
            play_victory_fanfare(final_muted);
            let elo = if is_ranked { Some(record_ranked_result(true, &p1_name, &p2_name, st.turns)) } else { None };
            show_post_battle_console(&mut out, true, false, &p1_name, &p2_name, st, elo, None);
        }
        DuelOutcome::Caught(st) => {
            play_victory_fanfare(final_muted);
            let elo = if is_ranked { Some(record_ranked_result(true, &p1_name, &p2_name, st.turns)) } else { None };
            show_post_battle_console(&mut out, true, true, &p1_name, &p2_name, st, elo, None);
        }
        DuelOutcome::PlayerLost(st) => {
            play_defeat_dirge(final_muted);
            let elo = if is_ranked { Some(record_ranked_result(false, &p1_name, &p2_name, st.turns)) } else { None };
            show_post_battle_console(&mut out, false, false, &p1_name, &p2_name, st, elo, None);
        }
        DuelOutcome::Fled => {}
    }
    drop(_guard);
    if is_ranked { show_streak(); }
}

fn pick_tower_relic(out: &mut io::Stdout, floor: u32, team: &mut [Fighter], relics: &mut TowerRelics, bag: &mut Bag) -> bool {
    let (tw, th) = term_dims();
    let w = tw.saturating_sub(4).clamp(48, 86);
    let col0 = tw.saturating_sub(w) / 2 + 1;
    let row0 = th.saturating_sub(11) / 2 + 1;
    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J");
    let _ = write!(out, "\x1b[{};{}H{}", row0, col0, format!("╭{}╮", "─".repeat(w - 2)).bright_yellow());
    let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 1, col0, center_str(&format!("FLOOR {} CLEARED! CHOOSE A TOWER RELIC", floor), w - 4).bright_cyan().bold());
    let _ = write!(out, "\x1b[{};{}H{}", row0 + 2, col0, format!("├{}┤", "─".repeat(w - 2)).bright_yellow());
    let opts = [
        "[1] Sacred Elixir   — Full Team Heal + Revive + All PP + 1 Max Potion",
        "[2] Choice Relic    — +15% Atk & Sp.Atk permanently + Heal 50% HP",
        "[3] Aegis Relic     — +15% Max HP, Def & Sp.Def + Heal 50% HP",
        "[4] Razor Relic     — +18% Speed & 2x Crit Rate + 2 Ultra Balls",
        "[Q] Cash Out & View Tower Trophy Screen",
    ];
    for (i, o) in opts.iter().enumerate() {
        let lines = wrap_text(o, w - 4);
        let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 3 + i, col0, pad_right(lines.first().map(|s| s.as_str()).unwrap_or(o), w - 4).bright_white());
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
                                f.hp = f.max_hp; f.status = Status::None; f.stages = [0; 5]; f.terastallized = false; f.choice_lock = None;
                                for m in &mut f.moves { m.pp = m.max_pp; }
                                for list in f.move_pages.values_mut() { for m in list { m.pp = m.max_pp; } }
                            }
                            bag.max_potions += 1;
                            return true;
                        }
                        KeyCode::Char('2') => {
                            relics.atk_pct += 15;
                            for f in team.iter_mut() {
                                f.atk = (f.atk as f32 * 1.15).round() as i32;
                                f.spa = (f.spa as f32 * 1.15).round() as i32;
                                if f.hp > 0 { f.hp = (f.hp + f.max_hp / 2).min(f.max_hp); }
                                f.stages = [0; 5]; f.terastallized = false; f.choice_lock = None;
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
                                f.stages = [0; 5]; f.terastallized = false; f.choice_lock = None;
                            }
                            return true;
                        }
                        KeyCode::Char('4') => {
                            relics.spe_pct += 18; relics.crit_bonus = true; bag.ultra_balls += 2;
                            for f in team.iter_mut() {
                                f.spe = (f.spe as f32 * 1.18).round() as i32;
                                if f.hp > 0 { f.hp = (f.hp + f.max_hp / 2).min(f.max_hp); }
                                f.stages = [0; 5]; f.terastallized = false; f.choice_lock = None;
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
        Some(spec) if spec.trim().eq_ignore_ascii_case("--box") => { let mut bx = load_box_names(); bx.truncate(3); bx }
        Some(spec) => spec.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(3).collect(),
        None => vec![],
    };
    let defaults = ["gengar", "charizard-mega-x", "lucario"];
    while picks.len() < 3 { picks.push(defaults[picks.len()].to_string()); }

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.magenta} Assembling Pro Battle Tower squad...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));
    let mut team: Vec<Fighter> = thread::scope(|s| {
        let hs: Vec<_> = picks.iter().map(|q| { let q = q.clone(); s.spawn(move || fetch_pokemon(&q, false).map(|d| Fighter::build(d, true, shiny, 1.0))) }).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    pb.finish_and_clear();
    if team.is_empty() { eprintln!("  {}", "Could not load your Battle Tower team.".red().bold()); return; }

    let bosses = ["scizor", "garchomp", "tyranitar", "metagross-mega", "dragapult", "rayquaza", "mewtwo-mega-y", "arceus", "necrozma-ultra", "eternatus"];
    let (mut floor, mut cleared, mut active) = (1u32, 0u32, 0usize);
    let mut bag = Bag::for_pro_battle(true);
    let mut relics = TowerRelics::default();
    let mut total_stats = MatchStats::default();
    let mut last_foe = String::from("Tower");
    let mut won_run = true;

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&team[0].types, 1, false, false));
    let mut bgm = BgmPlayer::start(track, muted);

    let _guard = BattleScreenGuard::enter();
    let mut out = io::stdout();
    let mut gfx = ArenaGfx::new();

    loop {
        let is_boss = floor == 4 || floor >= 7;
        let is_champ = floor >= 7;
        let opp_q = if is_boss { bosses[((floor as usize).wrapping_add(rand_seed() as usize)) % bosses.len()].to_string() }
            else { ((rand_seed().wrapping_mul(17).wrapping_add(floor * 37) % 1025) + 1).to_string() };

        let (tw, th) = term_dims();
        let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[{};1H{}", th / 2, center_str(&format!("PRO BATTLE TOWER — FLOOR {} — Summoning Challenger...", floor), tw).bright_magenta().bold());
        let _ = out.flush();

        let Some(opp_data) = fetch_pokemon(&opp_q, false) else { break; };
        let mult = 0.90 + (floor as f32 * 0.06);
        let mut enemy = Fighter::build(opp_data, false, is_champ && rand_seed() % 3 == 0, mult);
        last_foe = enemy.name.clone();
        gfx.invalidate();

        if bgm_override.is_none() {
            let desired = auto_select_track(&enemy.types, floor, is_boss, is_champ);
            if desired != track { let m = bgm.is_muted(); bgm.stop(); track = desired; bgm = BgmPlayer::start(track, m); }
        }

        let tier = if floor == 7 { "CHAMPION" } else if floor > 7 { "ENDLESS" } else if floor == 4 { "FRONTIER BOSS" } else { "CHALLENGER" };
        let rel = if relics.atk_pct + relics.hp_pct + relics.spe_pct > 0 { format!(" | +{}A/+{}H/+{}S", relics.atk_pct, relics.hp_pct, relics.spe_pct) } else { String::new() };
        let title = format!("TOWER F{} [{}]: {} VS {}{}", floor, tier, team[active].name, enemy.name, rel);

        match run_interactive_duel(&mut out, &mut gfx, &mut team, &mut active, &mut enemy, &title, &mut bag, relics, &mut bgm, &mut track) {
            DuelOutcome::PlayerWon(st) | DuelOutcome::Caught(st) => {
                total_stats.turns += st.turns; total_stats.dmg_dealt += st.dmg_dealt; total_stats.dmg_taken += st.dmg_taken;
                total_stats.biggest_hit = total_stats.biggest_hit.max(st.biggest_hit); total_stats.crits += st.crits; total_stats.super_eff += st.super_eff;
                total_stats.tera_used |= st.tera_used;
                cleared = floor;
                record_tower_floor(cleared);
                if !pick_tower_relic(&mut out, floor, &mut team, &mut relics, &mut bag) { break; }
                if team[active].hp <= 0 { if let Some(i) = team.iter().position(|f| f.hp > 0) { active = i; } }
                floor += 1;
            }
            DuelOutcome::PlayerLost(st) => {
                total_stats.turns += st.turns; total_stats.dmg_dealt += st.dmg_dealt; total_stats.dmg_taken += st.dmg_taken;
                total_stats.biggest_hit = total_stats.biggest_hit.max(st.biggest_hit); total_stats.crits += st.crits; total_stats.super_eff += st.super_eff;
                won_run = false;
                break;
            }
            DuelOutcome::Fled => break,
        }
    }

    let final_muted = bgm.is_muted();
    bgm.stop();
    if won_run && cleared > 0 { play_victory_fanfare(final_muted); } else { play_defeat_dirge(final_muted); }
    show_post_battle_console(&mut out, won_run && cleared > 0, false, &team[active].name, &last_foe, total_stats, None, Some(cleared));
    drop(_guard);
    show_streak();
}
