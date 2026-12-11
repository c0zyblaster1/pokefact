use std::collections::{HashMap, HashSet};
use std::env;
use std::io::{self, BufRead, BufReader, Cursor, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::{json, Value};

use crate::audio::{
    play_defeat_dirge, play_sfx, play_victory_fanfare, BgmPlayer, BgmTrack, SfxKind,
};
use crate::battle::{build_optimal_movepool, fetch_move_detail, BattleMove};
use crate::graphics::{
    detect_terminal_gfx, encode_sixel_opaque, fetch_animated_form_frames, fit_quadrant_box,
    fit_visual_box, render_image_quadrant, resize_pixel_crisp, scale_pixel_art_for_gfx,
    tint_image, SpriteTint,
};
use crate::modes::{canonical_species_key, load_box_names, load_saved_team, CustomMonSpec};
use crate::{
    center_str, defensive_multipliers, fetch_pokemon, get_stat, hp_bar, normalize_form_query,
    pad_right, rand_seed, spawn_play_cry, term_dims, type_rgb, Rgb,
};

const DEFAULT_PORT: u16 = 7788;
const DEFAULT_RELAY: &str = "https://ntfy.sh";

const ROOM_WORDS: [&str; 16] = [
    "GENGAR", "ZARD", "MEWTWO", "PIKA", "LUCARIO", "CHOMP", "RAYQ", "UMBREON",
    "EEVEE", "ARCEUS", "TYRAN", "SCIZOR", "METAG", "DRAGA", "GREN", "MIMIKYU",
];

const TAUNTS: [&str; 6] = [
    "Good luck, have fun!",
    "Read like a book!",
    "Calculated.",
    "Nice Tera! Watch this!",
    "Clutch or kick!",
    "GG well played!",
];

#[derive(Clone, Copy, PartialEq)]
enum Status { None, Burn, Paralyze, Sleep(u8), Poison(u8), Frostbite }

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Self::None => "", Self::Burn => " [BRN]", Self::Paralyze => " [PAR]",
            Self::Sleep(_) => " [SLP]", Self::Poison(_) => " [TOX]", Self::Frostbite => " [FRZ]",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Weather { None, Sun(u8), Rain(u8), Sand(u8), Snow(u8) }

impl Weather {
    fn tag(self) -> String {
        match self {
            Self::None => "CLEAR".into(), Self::Sun(t) => format!("SUN({})", t),
            Self::Rain(t) => format!("RAIN({})", t), Self::Sand(t) => format!("SAND({})", t),
            Self::Snow(t) => format!("SNOW({})", t),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Terrain { None, Electric(u8), Grassy(u8), Psychic(u8), Misty(u8) }

impl Terrain {
    fn tag(self) -> String {
        match self {
            Self::None => "NONE".into(), Self::Electric(t) => format!("ELEC({})", t),
            Self::Grassy(t) => format!("GRAS({})", t), Self::Psychic(t) => format!("PSYC({})", t),
            Self::Misty(t) => format!("MIST({})", t),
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
            Self::None => "None", Self::ChoiceBand => "Choice Band", Self::ChoiceSpecs => "Choice Specs",
            Self::ChoiceScarf => "Choice Scarf", Self::LifeOrb => "Life Orb", Self::Leftovers => "Leftovers",
            Self::AssaultVest => "Assault Vest", Self::FocusSash => "Focus Sash",
            Self::HeavyDutyBoots => "Heavy-Duty Boots", Self::RockyHelmet => "Rocky Helmet",
            Self::AirBalloon => "Air Balloon", Self::SitrusBerry => "Sitrus Berry",
            Self::ExpertBelt => "Expert Belt", Self::WeaknessPolicy => "Weakness Policy",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().to_lowercase();
        if s.contains("band") { Some(Self::ChoiceBand) }
        else if s.contains("specs") { Some(Self::ChoiceSpecs) }
        else if s.contains("scarf") { Some(Self::ChoiceScarf) }
        else if s.contains("life orb") { Some(Self::LifeOrb) }
        else if s.contains("leftovers") { Some(Self::Leftovers) }
        else if s.contains("assault") { Some(Self::AssaultVest) }
        else if s.contains("sash") { Some(Self::FocusSash) }
        else if s.contains("boots") { Some(Self::HeavyDutyBoots) }
        else if s.contains("helmet") { Some(Self::RockyHelmet) }
        else if s.contains("balloon") { Some(Self::AirBalloon) }
        else if s.contains("sitrus") { Some(Self::SitrusBerry) }
        else if s.contains("expert") { Some(Self::ExpertBelt) }
        else if s.contains("weakness") { Some(Self::WeaknessPolicy) }
        else { None }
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
        self.stealth_rock = false; self.spikes = 0; self.toxic_spikes = 0; self.sticky_web = false;
        had
    }
}

#[derive(Clone, Copy)]
struct FieldState {
    weather: Weather,
    terrain: Terrain,
    trick_room: u8,
    host: SideField,
    guest: SideField,
}

impl Default for FieldState {
    fn default() -> Self {
        Self { weather: Weather::None, terrain: Terrain::None, trick_room: 0, host: SideField::default(), guest: SideField::default() }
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
        self.host.tick();
        self.guest.tick();
    }
}

struct NetMetrics {
    is_global: bool,
    room_label: String,
    rtt_ms: Option<u64>,
    min_rtt: Option<u64>,
    max_rtt: Option<u64>,
    jitter_ms: u64,
    tx_pkts: u64,
    rx_pkts: u64,
    next_pid: u64,
    last_ping_at: Instant,
    pending_pings: HashMap<u64, Instant>,
    opp_ready: bool,
}

impl NetMetrics {
    fn new(is_global: bool, room_label: String) -> Self {
        Self {
            is_global,
            room_label,
            rtt_ms: None,
            min_rtt: None,
            max_rtt: None,
            jitter_ms: 0,
            tx_pkts: 0,
            rx_pkts: 0,
            next_pid: 1,
            last_ping_at: Instant::now() - Duration::from_secs(30),
            pending_pings: HashMap::new(),
            opp_ready: false,
        }
    }

    fn ping_interval(&self) -> Duration {
        if self.is_global { Duration::from_secs(6) } else { Duration::from_millis(2500) }
    }

    fn record_pong(&mut self, pid: u64) {
        if let Some(sent) = self.pending_pings.remove(&pid) {
            let ms = sent.elapsed().as_millis().max(1) as u64;
            if let Some(prev) = self.rtt_ms {
                self.jitter_ms = ms.abs_diff(prev);
            }
            self.rtt_ms = Some(ms);
            self.min_rtt = Some(self.min_rtt.map(|m| m.min(ms)).unwrap_or(ms));
            self.max_rtt = Some(self.max_rtt.map(|m| m.max(ms)).unwrap_or(ms));
        }
        if self.pending_pings.len() > 24 {
            let now = Instant::now();
            self.pending_pings.retain(|_, t| now.duration_since(*t) < Duration::from_secs(20));
        }
    }

    fn quality_badge(&self) -> (&'static str, Rgb) {
        match self.rtt_ms {
            None => ("▁▁▁▁", (145, 155, 175)),
            Some(ms) if ms < 85 => ("▂▄▆█", (85, 245, 135)),
            Some(ms) if ms < 165 => ("▂▄▆░", (80, 230, 255)),
            Some(ms) if ms < 280 => ("▂▄░░", (255, 215, 70)),
            Some(_) => ("▂░░░", (255, 95, 95)),
        }
    }

    fn ping_text(&self) -> String {
        match self.rtt_ms {
            Some(ms) => format!("{}ms", ms),
            None => "...".into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum NetAction {
    Move { slot: usize, tera: bool },
    Switch(usize),
    Forfeit,
}

enum TransportInner {
    Lan(TcpStream),
    Relay {
        tx: Sender<String>,
        role: &'static str,
        seq: u64,
        stop: Arc<AtomicBool>,
    },
}

struct NetLink {
    inner: TransportInner,
    rx: Receiver<Value>,
    metrics: NetMetrics,
    disconnected: bool,
    queued_actions: HashMap<u32, NetAction>,
    queued_fswitches: HashMap<u32, usize>,
}

impl NetLink {
    fn from_lan(stream: TcpStream, label: String) -> Option<Self> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let clone_s = stream.try_clone().ok()?;
        let (tx, rx) = mpsc::channel::<Value>();
        thread::spawn(move || {
            let mut reader = BufReader::new(clone_s);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(json!({"type": "disconnect"}));
                        break;
                    }
                    Ok(_) => {
                        if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                            if tx.send(v).is_err() { break; }
                        }
                    }
                }
            }
        });
        Some(Self {
            inner: TransportInner::Lan(stream),
            rx,
            metrics: NetMetrics::new(false, label),
            disconnected: false,
            queued_actions: HashMap::new(),
            queued_fswitches: HashMap::new(),
        })
    }

    fn from_relay(room_code: &str, role: &'static str) -> Self {
        let base = env::var("POKEFACT_RELAY").unwrap_or_else(|_| DEFAULT_RELAY.to_string());
        let base_trim = base.trim_end_matches('/').to_string();
        let slug: String = room_code.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '-').collect();
        let topic = format!("pokefact-pvp-{}", slug);
        let stop = Arc::new(AtomicBool::new(false));

        let (out_tx, out_rx) = mpsc::channel::<String>();
        let post_url = format!("{}/{}", base_trim, topic);
        let stop_w = stop.clone();
        thread::spawn(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(12))
                .timeout_write(Duration::from_secs(10))
                .build();
            while let Ok(body) = out_rx.recv() {
                if stop_w.load(Ordering::Relaxed) { break; }
                for _ in 0..3 {
                    if agent.post(&post_url).set("User-Agent", "pokefact/1.0").send_string(&body).is_ok() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(220));
                }
            }
        });

        let (in_tx, in_rx) = mpsc::channel::<Value>();
        let sub_base = format!("{}/{}/json", base_trim, topic);
        let stop_r = stop.clone();
        thread::spawn(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(12))
                .build();
            let mut last_id = String::new();
            let mut seen_seqs: HashSet<u64> = HashSet::new();
            let mut fail_streak = 0u32;

            while !stop_r.load(Ordering::Relaxed) {
                let url = if last_id.is_empty() {
                    format!("{}?since=30s", sub_base)
                } else {
                    format!("{}?since={}", sub_base, last_id)
                };
                match agent.get(&url).set("User-Agent", "pokefact/1.0").call() {
                    Ok(resp) => {
                        fail_streak = 0;
                        let mut reader = BufReader::new(resp.into_reader());
                        let mut line = String::new();
                        loop {
                            if stop_r.load(Ordering::Relaxed) { break; }
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    let Ok(env_v) = serde_json::from_str::<Value>(line.trim()) else { continue; };
                                    if let Some(id) = env_v["id"].as_str() {
                                        last_id = id.to_string();
                                    }
                                    if env_v["event"].as_str() != Some("message") { continue; }
                                    let Some(msg_s) = env_v["message"].as_str() else { continue; };
                                    let Ok(pkt) = serde_json::from_str::<Value>(msg_s) else { continue; };
                                    if pkt["from"].as_str() == Some(role) { continue; }
                                    if let Some(sq) = pkt["seq"].as_u64() {
                                        if !seen_seqs.insert(sq) { continue; }
                                    }
                                    if in_tx.send(pkt).is_err() { return; }
                                }
                            }
                        }
                    }
                    Err(_) => {
                        fail_streak += 1;
                        if fail_streak >= 10 {
                            let _ = in_tx.send(json!({"type": "disconnect"}));
                            break;
                        }
                        thread::sleep(Duration::from_millis(550));
                    }
                }
            }
        });

        Self {
            inner: TransportInner::Relay { tx: out_tx, role, seq: 1, stop },
            rx: in_rx,
            metrics: NetMetrics::new(true, room_code.to_uppercase()),
            disconnected: false,
            queued_actions: HashMap::new(),
            queued_fswitches: HashMap::new(),
        }
    }

    fn send(&mut self, mut val: Value) -> bool {
        self.metrics.tx_pkts += 1;
        match &mut self.inner {
            TransportInner::Lan(stream) => {
                if writeln!(stream, "{}", val).is_err() { return false; }
                stream.flush().is_ok()
            }
            TransportInner::Relay { tx, role, seq, .. } => {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("from".into(), Value::String((*role).to_string()));
                    obj.insert("seq".into(), json!(*seq));
                }
                *seq += 1;
                tx.send(val.to_string()).is_ok()
            }
        }
    }

    fn send_ping(&mut self) {
        let pid = self.metrics.next_pid;
        self.metrics.next_pid += 1;
        self.metrics.last_ping_at = Instant::now();
        self.metrics.pending_pings.insert(pid, Instant::now());
        let _ = self.send(json!({"type": "ping", "pid": pid}));
    }

    fn maybe_heartbeat(&mut self) {
        if self.metrics.last_ping_at.elapsed() >= self.metrics.ping_interval() {
            self.send_ping();
        }
    }

    fn poll_packet(&mut self) -> Option<Value> {
        loop {
            let pkt = self.rx.try_recv().ok()?;
            self.metrics.rx_pkts += 1;
            match pkt["type"].as_str().unwrap_or("") {
                "ping" => {
                    if let Some(pid) = pkt["pid"].as_u64() {
                        let _ = self.send(json!({"type": "pong", "pid": pid}));
                    }
                    continue;
                }
                "pong" => {
                    if let Some(pid) = pkt["pid"].as_u64() {
                        self.metrics.record_pong(pid);
                    }
                    continue;
                }
                "disconnect" => {
                    self.disconnected = true;
                    return Some(pkt);
                }
                _ => return Some(pkt),
            }
        }
    }

    fn pump_background(&mut self, logs: &mut Vec<(String, Rgb)>, chats: &mut Vec<String>, muted: bool) {
        self.maybe_heartbeat();
        while let Some(pkt) = self.poll_packet() {
            match pkt["type"].as_str().unwrap_or("") {
                "chat" => {
                    if let Some(txt) = pkt["text"].as_str() {
                        let line = format!("OPP: {}", txt);
                        chats.push(line.clone());
                        if chats.len() > 16 { chats.remove(0); }
                        push_log(logs, format!("💬 {}", line), (255, 225, 115));
                        play_sfx(SfxKind::Cursor, muted);
                    }
                }
                "action" => {
                    if let (Some(t), Some(a)) = (pkt["turn"].as_u64(), parse_action_pkt(&pkt)) {
                        self.queued_actions.insert(t as u32, a);
                    }
                }
                "fswitch" => {
                    if let (Some(t), Some(idx)) = (pkt["turn"].as_u64(), pkt["idx"].as_u64()) {
                        self.queued_fswitches.insert(t as u32, idx as usize);
                    }
                }
                _ => {}
            }
        }
    }

    fn close(&mut self) {
        if let TransportInner::Relay { stop, .. } = &self.inner {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for NetLink {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Clone)]
struct PvpFighter {
    id: i64,
    name: String,
    raw_slug: String,
    species_key: String,
    cry_url: String,
    height_m: f32,
    shiny: bool,
    types: Vec<String>,
    tera_type: String,
    terastallized: bool,
    ability: String,
    nature: String,
    item: CompItem,
    color: Rgb,
    hp: i32, max_hp: i32,
    atk: i32, def: i32, spa: i32, spd: i32, spe: i32,
    stages: [i32; 5],
    status: Status,
    flash_fire: bool,
    leech_seeded: bool,
    protected: bool,
    choice_lock: Option<String>,
    moves: Vec<BattleMove>,
    raw_frames: Vec<(DynamicImage, u64)>,
}

fn auto_build_profile(types: &[String], hp_b: i32, atk_b: i32, def_b: i32, spa_b: i32, spd_b: i32, spe_b: i32) -> (&'static str, CompItem, [f32; 5]) {
    let bulk = hp_b + def_b + spd_b;
    let rock_weak = defensive_multipliers(types).get("Rock").copied().unwrap_or(1.0) >= 1.9;
    let (nature, mults) = if spe_b >= 95 && atk_b >= spa_b {
        ("Jolly (+Spe -SpA)", [1.0, 1.0, 0.9, 1.0, 1.1])
    } else if spe_b >= 95 && spa_b > atk_b {
        ("Timid (+Spe -Atk)", [0.9, 1.0, 1.0, 1.0, 1.1])
    } else if atk_b >= spa_b && atk_b >= 95 {
        ("Adamant (+Atk -SpA)", [1.1, 1.0, 0.9, 1.0, 1.0])
    } else if spa_b > atk_b && spa_b >= 95 {
        ("Modest (+SpA -Atk)", [0.9, 1.0, 1.1, 1.0, 1.0])
    } else if def_b >= spd_b {
        ("Bold (+Def -Atk)", [0.9, 1.1, 1.0, 1.0, 1.0])
    } else {
        ("Calm (+SpD -Atk)", [0.9, 1.0, 1.0, 1.1, 1.0])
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
    (nature, item, mults)
}

impl PvpFighter {
    fn build(data: Value, back_sprite: bool, shiny: bool, spec: Option<&CustomMonSpec>) -> Self {
        let id = data["id"].as_i64().unwrap_or(0);
        let base_name = data["name"].as_str().unwrap_or("POKEMON").to_string();
        let name = spec.and_then(|s| s.nickname.clone()).filter(|s| !s.is_empty()).unwrap_or(base_name);
        let raw_slug = data["raw_slug"].as_str().unwrap_or(&name).to_string();
        let species_key = data["species"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| canonical_species_key(&raw_slug));
        let cry_url = data["cry_url"].as_str().unwrap_or("").to_string();
        let height_m = data["height"].as_f64().unwrap_or(1.0) as f32;
        let is_gmax = data["is_gmax"].as_bool().unwrap_or(false);
        let is_shiny = shiny || spec.map(|s| s.shiny).unwrap_or(false);
        let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
        let tera_type = spec.and_then(|s| s.tera_type.clone()).filter(|s| !s.is_empty())
            .unwrap_or_else(|| types.first().cloned().unwrap_or_else(|| "Normal".into()));
        let ability = spec.and_then(|s| s.ability.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            data["abilities"].as_array().and_then(|a| a.first()).and_then(|v| v.as_str()).unwrap_or("Inner Focus").replace(" (Hidden)", "")
        });
        let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
        let color = if is_shiny { (255, 215, 70) } else { type_rgb(types.first().map(|s| s.as_str()).unwrap_or("cyan")) };

        let (hp_b, atk_b, def_b, spa_b, spd_b, spe_b) = (
            get_stat(&stats, "HP"), get_stat(&stats, "Attack"), get_stat(&stats, "Defense"),
            get_stat(&stats, "Sp. Atk"), get_stat(&stats, "Sp. Def"), get_stat(&stats, "Speed"),
        );
        let (auto_nat, auto_item, nm) = auto_build_profile(&types, hp_b, atk_b, def_b, spa_b, spd_b, spe_b);
        let nature = spec.and_then(|s| s.nature.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| auto_nat.to_string());
        let item = spec.and_then(|s| s.item.as_deref()).and_then(CompItem::parse).unwrap_or(auto_item);

        let base_hp = ((hp_b * 2 + 141) as f32 * 1.18).round() as i32;
        let max_hp = if is_gmax { (base_hp as f32 * 1.25).round() as i32 } else { base_hp };
        let sc = |b: i32, m: f32| -> i32 { (((b * 2 + 52) as f32) * m).round().max(25.0) as i32 };
        let (atk, def, spa, spd, spe) = (sc(atk_b, nm[0]), sc(def_b, nm[1]), sc(spa_b, nm[2]), sc(spd_b, nm[3]), sc(spe_b, nm[4]));

        let mut moves = Vec::new();
        if let Some(sp) = spec {
            for m_raw in &sp.moves {
                if let Some(mv) = fetch_move_detail(m_raw) {
                    moves.push(mv);
                    if moves.len() >= 4 { break; }
                }
            }
        }
        if moves.len() < 4 {
            for m in build_optimal_movepool(&data, &types, atk, spa, true) {
                if moves.len() >= 4 { break; }
                if !moves.iter().any(|c| c.name.eq_ignore_ascii_case(&m.name)) { moves.push(m); }
            }
        }
        let raw_frames = fetch_animated_form_frames(&data, back_sprite, is_shiny, 36);

        Self {
            id, name, raw_slug, species_key, cry_url, height_m, shiny: is_shiny, types, tera_type,
            terastallized: false, ability, nature, item, color, hp: max_hp, max_hp, atk, def, spa, spd, spe,
            stages: [0; 5], status: Status::None, flash_fire: false, leech_seeded: false,
            protected: false, choice_lock: None, moves, raw_frames,
        }
    }

    fn to_wire_spec(&self) -> Value {
        json!({
            "s": self.raw_slug,
            "n": self.name,
            "i": self.item.tag(),
            "a": self.ability,
            "nt": self.nature,
            "t": self.tera_type,
            "sh": self.shiny,
            "m": self.moves.iter().map(|m| m.name.to_lowercase().replace(' ', "-")).collect::<Vec<_>>()
        })
    }

    fn ability_is(&self, key: &str) -> bool { self.ability.to_lowercase().contains(key) }
    fn active_types(&self) -> Vec<String> { if self.terastallized { vec![self.tera_type.clone()] } else { self.types.clone() } }
    fn is_grounded(&self) -> bool {
        !self.active_types().iter().any(|t| t.eq_ignore_ascii_case("Flying"))
            && !self.ability_is("levitate")
            && self.item != CompItem::AirBalloon
    }
    fn visual_tint(&self) -> SpriteTint {
        match self.status {
            Status::Burn => SpriteTint::Burn,
            Status::Poison(_) => SpriteTint::Poison,
            Status::Frostbite => SpriteTint::Frostbite,
            Status::Paralyze => SpriteTint::Paralyze,
            _ => if self.terastallized { SpriteTint::Tera } else { SpriteTint::None },
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MenuPage { Main, Fight, Team, Taunt, Music }

#[derive(Clone, Default)]
struct PvpStats {
    turns: u32,
    dmg_dealt: i32,
    dmg_taken: i32,
    biggest_hit: i32,
    crits: u32,
    super_eff: u32,
    kos: u32,
    tera_used: bool,
    hp_timeline: Vec<(u8, u8)>,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Pose { hide: bool, shift: usize, hop: usize, flash: bool }

struct NetGuard { used_stty: bool }

impl NetGuard {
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

impl Drop for NetGuard {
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
                    .stdin(Stdio::inherit()).stdout(Stdio::null()).stderr(Stdio::null())
                    .status();
            }
        }
    }
}

struct PvpGfx {
    proto: Option<(bool, bool)>,
    cache_key: (usize, usize, String, String, SpriteTint, SpriteTint),
    use_gfx: bool,
    slot1_w: usize, slot2_w: usize,
    uc1: usize, ur1: usize, uc2: usize, ur2: usize,
    gfx1: Vec<(String, u64)>, gfx2: Vec<(String, u64)>,
    q1: Vec<(usize, Vec<String>, u64)>, q2: Vec<(usize, Vec<String>, u64)>,
    f1_idx: usize, f2_idx: usize,
    next_f1: Instant, next_f2: Instant,
    prev_p1: Pose, prev_p2: Pose,
    full_clear: bool,
}

impl PvpGfx {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            proto: detect_terminal_gfx(),
            cache_key: (0, 0, String::new(), String::new(), SpriteTint::None, SpriteTint::None),
            use_gfx: false, slot1_w: 16, slot2_w: 16,
            uc1: 1, ur1: 1, uc2: 1, ur2: 1,
            gfx1: vec![], gfx2: vec![], q1: vec![], q2: vec![],
            f1_idx: 0, f2_idx: 0, next_f1: now, next_f2: now,
            prev_p1: Pose::default(), prev_p2: Pose::default(),
            full_clear: true,
        }
    }

    fn invalidate(&mut self) {
        self.cache_key = (0, 0, String::new(), String::new(), SpriteTint::None, SpriteTint::None);
        self.full_clear = true;
    }
}

fn detect_local_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".into()
}

fn generate_room_code() -> String {
    let s = rand_seed();
    let word = ROOM_WORDS[(s as usize) % ROOM_WORDS.len()];
    let num = 1000 + ((s.wrapping_mul(7919) >> 8) % 9000);
    format!("{}-{}", word, num)
}

fn looks_like_lan_addr(target: &str) -> bool {
    let t = target.trim();
    t.contains('.') || t.contains(':') || t.eq_ignore_ascii_case("localhost")
}

fn dedup_specs_species(raw: Vec<CustomMonSpec>, max_len: usize) -> (Vec<CustomMonSpec>, Vec<String>) {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut skipped = Vec::new();
    for mut sp in raw {
        sp.slug = normalize_form_query(&sp.slug);
        let key = canonical_species_key(&sp.slug);
        if sp.slug.is_empty() || key.is_empty() { continue; }
        if !seen.insert(key) {
            skipped.push(sp.slug);
            continue;
        }
        out.push(sp);
        if out.len() >= max_len { break; }
    }
    (out, skipped)
}

fn dedup_pvp_fighters(raw: Vec<PvpFighter>) -> (Vec<PvpFighter>, Vec<String>) {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut skipped = Vec::new();
    for f in raw {
        if !seen.insert(f.species_key.clone()) {
            skipped.push(f.name);
            continue;
        }
        out.push(f);
    }
    (out, skipped)
}

fn load_local_specs(team_spec: Option<&str>, shiny: bool) -> (Vec<CustomMonSpec>, Vec<String>) {
    let raw: Vec<CustomMonSpec> = match team_spec {
        Some(s) if s.trim().eq_ignore_ascii_case("--team") => load_saved_team(None).unwrap_or_default(),
        Some(s) if s.trim().to_lowercase().starts_with("team:") => load_saved_team(Some(&s.trim()[5..])).unwrap_or_default(),
        Some(s) if s.trim().eq_ignore_ascii_case("--box") => load_box_names().into_iter().map(|slug| CustomMonSpec { slug, nickname: None, item: None, ability: None, nature: None, tera_type: None, shiny, moves: vec![] }).collect(),
        Some(s) => s.split(',').map(|x| x.trim()).filter(|x| !x.is_empty()).map(|slug| CustomMonSpec { slug: normalize_form_query(slug), nickname: None, item: None, ability: None, nature: None, tera_type: None, shiny, moves: vec![] }).collect(),
        None => load_saved_team(None).unwrap_or_default(),
    };
    let (mut specs, skipped) = dedup_specs_species(raw, 6);
    if specs.is_empty() {
        for slug in ["gengar", "charizard-mega-x", "lucario"] {
            specs.push(CustomMonSpec { slug: slug.into(), nickname: None, item: None, ability: None, nature: None, tera_type: None, shiny, moves: vec![] });
        }
    }
    (specs, skipped)
}

fn build_squad_from_specs(specs: &[CustomMonSpec], back_sprite: bool, shiny: bool) -> (Vec<PvpFighter>, Vec<String>) {
    let raw_built: Vec<PvpFighter> = thread::scope(|s| {
        let hs: Vec<_> = specs.iter().map(|sp| {
            let sp = sp.clone();
            s.spawn(move || fetch_pokemon(&sp.slug, false).map(|d| PvpFighter::build(d, back_sprite, shiny, Some(&sp))))
        }).collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    dedup_pvp_fighters(raw_built)
}

fn wire_specs_to_custom(arr: &[Value]) -> Vec<CustomMonSpec> {
    let raw: Vec<CustomMonSpec> = arr.iter().filter_map(|v| {
        let slug = normalize_form_query(v["s"].as_str().or_else(|| v["slug"].as_str())?);
        if slug.is_empty() { return None; }
        let nick = v["n"].as_str().or_else(|| v["nickname"].as_str()).filter(|s| !s.is_empty()).map(String::from);
        let item = v["i"].as_str().or_else(|| v["item"].as_str()).filter(|s| !s.is_empty()).map(String::from);
        let abil = v["a"].as_str().or_else(|| v["ability"].as_str()).filter(|s| !s.is_empty()).map(String::from);
        let nat = v["nt"].as_str().or_else(|| v["nature"].as_str()).filter(|s| !s.is_empty()).map(String::from);
        let tera = v["t"].as_str().or_else(|| v["tera_type"].as_str()).filter(|s| !s.is_empty()).map(String::from);
        let shiny = v["sh"].as_bool().or_else(|| v["shiny"].as_bool()).unwrap_or(false);
        let moves = v["m"].as_array().or_else(|| v["moves"].as_array())
            .map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect()).unwrap_or_default();
        Some(CustomMonSpec { slug, nickname: nick, item, ability: abil, nature: nat, tera_type: tera, shiny, moves })
    }).collect();
    dedup_specs_species(raw, 6).0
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

fn eff_speed(f: &PvpFighter, side: SideField, field: FieldState) -> i32 {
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

fn calc_dmg(mv: &BattleMove, atk: &PvpFighter, def: &PvpFighter, def_side: SideField, field: FieldState, crit: bool, roll: f32) -> (i32, f32, Option<&'static str>) {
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

fn move_eff_tag(mv: &BattleMove, atk: &PvpFighter, def: &PvpFighter, def_side: SideField, field: FieldState) -> (&'static str, Rgb) {
    if mv.is_status || mv.power <= 0 { return ("[ST]", (165, 200, 235)); }
    let (_, eff, ab) = calc_dmg(mv, atk, def, def_side, field, false, 0.92);
    if ab.is_some() || eff == 0.0 { return ("[0x]", (135, 140, 160)); }
    if eff >= 3.9 { ("[4x]", (80, 245, 255)) }
    else if eff >= 1.9 { ("[2x]", (90, 240, 125)) }
    else if eff <= 0.26 { ("[.2]", (255, 100, 85)) }
    else if eff <= 0.51 { ("[.5]", (255, 175, 85)) }
    else { ("[1x]", (190, 195, 210)) }
}

fn pvp_win_prob(me: &[PvpFighter], my_i: usize, opp: &[PvpFighter], op_i: usize, my_side: SideField, op_side: SideField, field: FieldState) -> u32 {
    let sum_hp = |ts: &[PvpFighter]| -> f32 { ts.iter().map(|f| (f.hp.max(0) as f32 / f.max_hp.max(1) as f32) * 100.0).sum() };
    let (mut s1, mut s2) = (sum_hp(me), sum_hp(opp));
    let (sp1, sp2) = (eff_speed(&me[my_i], my_side, field), eff_speed(&opp[op_i], op_side, field));
    let fast = if field.trick_room > 0 { sp1 < sp2 } else { sp1 > sp2 };
    if fast { s1 += 8.0; } else if sp2 != sp1 { s2 += 8.0; }
    s1 = s1.max(5.0); s2 = s2.max(5.0);
    ((s1 / (s1 + s2)) * 100.0).round().clamp(5.0, 95.0) as u32
}

fn sprite_aspect(frames: &[(DynamicImage, u64)]) -> f32 {
    frames.first().map(|(im, _)| { let (w, h) = im.dimensions(); (w.max(1) as f32 / h.max(1) as f32).clamp(0.65, 1.85) }).unwrap_or(1.0)
}

fn split_arena_slots(cw: usize, f1: &[(DynamicImage, u64)], f2: &[(DynamicImage, u64)]) -> (usize, usize) {
    let usable = cw.saturating_sub(2).max(16);
    let (a1, a2) = (sprite_aspect(f1), sprite_aspect(f2));
    let ratio = (a1 / (a1 + a2)).clamp(0.43, 0.57);
    let s1 = ((usable as f32 * ratio).round() as usize).clamp(8, usable.saturating_sub(8));
    (s1, usable.saturating_sub(s1).max(8))
}

#[allow(clippy::too_many_arguments)]
fn bake_pvp_gfx(
    frames: &[(DynamicImage, u64)], slot_w: usize, arena_h: usize, height_m: f32,
    tint: SpriteTint, is_kitty: bool, is_sixel: bool, kitty_id: u32,
) -> (usize, usize, Vec<(String, u64)>) {
    if frames.is_empty() || (!is_kitty && !is_sixel) { return (1, 1, vec![]); }
    let safe_cols = slot_w.saturating_sub(2).max(6);
    let safe_rows = arena_h.saturating_sub(1).max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let (sw0, sh0) = frames[0].0.dimensions();
    let (max_px_w, max_px_h) = fit_visual_box(sw0, sh0, safe_cols as u32 * cell_w, safe_rows as u32 * cell_h, height_m);
    let first_r = scale_pixel_art_for_gfx(&frames[0].0, max_px_w, max_px_h);
    let (rw, rh) = first_r.dimensions();
    let used_cols = ((rw + cell_w - 1) / cell_w).clamp(1, safe_cols as u32) as usize;
    let used_rows = ((rh + cell_h - 1) / cell_h).clamp(1, safe_rows as u32) as usize;
    let bg: Rgb = if env::var("WT_SESSION").is_ok() { (12, 12, 12) } else { (0, 0, 0) };

    let encoded: Vec<(String, u64)> = thread::scope(|s| {
        let hs: Vec<_> = frames.iter().enumerate().map(|(fi, (im, delay))| {
            let d = *delay;
            s.spawn(move || {
                let tinted = if tint == SpriteTint::None { im.clone() } else { tint_image(im, tint, (fi / 3) as u8) };
                let mut resized = scale_pixel_art_for_gfx(&tinted, max_px_w, max_px_h);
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
                } else { encode_sixel_opaque(&resized, bg) };
                (payload, d)
            })
        }).collect();
        hs.into_iter().filter_map(|h| h.join().ok()).filter(|(p, _)| !p.is_empty()).collect()
    });
    (used_cols, used_rows, encoded)
}

fn bake_pvp_quad(frames: &[(DynamicImage, u64)], slot_w: usize, arena_h: usize, height_m: f32, tint: SpriteTint) -> Vec<(usize, Vec<String>, u64)> {
    if frames.is_empty() { return vec![(6, vec!["[Art]".into()], 160)]; }
    let (rw, rh) = frames[0].0.dimensions();
    let (fw, fh) = fit_quadrant_box(rw, rh, slot_w.saturating_sub(1).max(6), arena_h.max(4), height_m);
    frames.iter().enumerate().map(|(fi, (im, d))| {
        let src = if tint == SpriteTint::None { im.clone() } else { tint_image(im, tint, (fi / 3) as u8) };
        let (sw, rows) = render_image_quadrant(&resize_pixel_crisp(&src, fw, fh), false);
        (sw, rows, *d)
    }).collect()
}

fn two_col_row(left: &str, lcol: Rgb, lbold: bool, right: &str, rcol: Rgb, rbold: bool, cw: usize) -> String {
    let half = cw.saturating_sub(2) / 2;
    let gap = cw.saturating_sub(half * 2);
    let (lr, rr) = (pad_right(left, half), pad_right(right, half));
    let ls = if lbold { lr.truecolor(lcol.0, lcol.1, lcol.2).bold() } else { lr.truecolor(lcol.0, lcol.1, lcol.2) };
    let rs = if rbold { rr.truecolor(rcol.0, rcol.1, rcol.2).bold() } else { rr.truecolor(rcol.0, rcol.1, rcol.2) };
    format!("{}{}{}", ls, " ".repeat(gap), rs)
}

fn is_move_selectable(me: &PvpFighter, slot: usize) -> bool {
    let Some(mv) = me.moves.get(slot) else { return false; };
    if mv.pp <= 0 { return false; }
    if me.item == CompItem::AssaultVest && mv.is_status { return false; }
    if let Some(lock) = &me.choice_lock {
        if lock != &mv.name && me.moves.iter().any(|m| &m.name == lock && m.pp > 0) {
            return false;
        }
    }
    true
}

fn format_move_cell(idx: usize, mv: &BattleMove, atk: &PvpFighter, def: &PvpFighter, def_side: SideField, field: FieldState, cell_w: usize) -> String {
    let (eff_s, eff_c) = move_eff_tag(mv, atk, def, def_side, field);
    let mc = type_rgb(&mv.mtype);
    let info_w = cell_w.saturating_sub(5);
    let pow_s = if mv.is_status { "STAT".to_string() } else { format!("{:>3}P", mv.power) };
    let meta = format!(" {} {} {:>2}/{:<2}", short_type(&mv.mtype), pow_s, mv.pp, mv.max_pp);
    let prefix = format!("[{}] ", idx + 1);
    let name_w = info_w.saturating_sub(prefix.len() + meta.len()).max(5);
    let body = pad_right(&format!("{}{}{}", prefix, pad_right(&mv.name, name_w), meta), info_w);
    let usable = is_move_selectable(atk, idx);
    let styled = if usable { body.truecolor(mc.0, mc.1, mc.2).bold() } else { body.truecolor(105, 108, 120) };
    format!("{} {}", styled, eff_s.truecolor(eff_c.0, eff_c.1, eff_c.2).bold())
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
fn build_pvp_menu(
    page: MenuPage, my_team: &[PvpFighter], my_act: usize, opp: &PvpFighter,
    op_side: SideField, field: FieldState, tera_armed: bool, force_switch: bool,
    metrics: &NetMetrics, track: BgmTrack, muted: bool, cw: usize,
) -> [String; 4] {
    let (dim, gold, cyan, green, pink, red) = ((175, 200, 225), (255, 215, 70), (80, 235, 255), (95, 235, 130), (255, 135, 200), (255, 105, 105));
    let me = &my_team[my_act];
    match page {
        MenuPage::Main => {
            let tera_s = if me.terastallized { format!("★TERA:{}", me.tera_type) }
                else if tera_armed { format!("✦ARMED:{}", me.tera_type) }
                else { format!("[T] TERA:{}", me.tera_type) };
            let r0 = pad_right(&format!("ONLINE PvP — {} | {} | PING {} | BGM:{}", me.name, tera_s, metrics.ping_text(), if muted { "OFF" } else { track.name() }), cw).truecolor(gold.0, gold.1, gold.2).bold().to_string();
            let r1 = two_col_row("[1] ▶ FIGHT (Secret Move)", red, true, &format!("[2] ⇄ TEAM ({}/{} Alive)", my_team.iter().filter(|f| f.hp > 0).count(), my_team.len()), cyan, true, cw);
            let r2 = two_col_row("[3] ♪ RADIO (8 Tracks)", pink, true, "[4] 💬 TAUNT / CHAT", green, true, cw);
            let r3 = two_col_row("[5] ✕ FORFEIT MATCH", (220, 175, 105), true, "[T] Tera [P] Ping [C] Cry [M] Mute", dim, false, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::Fight => {
            let th = if me.terastallized { "TERA ON" } else if tera_armed { "TERA ARMED ★" } else { "[T] Arm Tera" };
            if cw >= 74 {
                let half = cw.saturating_sub(2) / 2;
                let gap = " ".repeat(cw.saturating_sub(half * 2));
                let r0 = pad_right(&format!("PVP FIGHT — Pick Secret Move | {} | [0/ESC] Back", th), cw).truecolor(red.0, red.1, red.2).bold().to_string();
                let m = |i: usize| me.moves.get(i).map(|mv| format_move_cell(i, mv, me, opp, op_side, field, half)).unwrap_or_else(|| " ".repeat(half));
                let r3 = pad_right("[1-4] Lock In Move (Hidden until Rival locks in!) | [T] Toggle Tera | [0] Back", cw).truecolor(dim.0, dim.1, dim.2).to_string();
                [r0, format!("{}{}{}", m(0), gap, m(1)), format!("{}{}{}", m(2), gap, m(3)), r3]
            } else {
                let m = |i: usize| me.moves.get(i).map(|mv| format_move_cell(i, mv, me, opp, op_side, field, cw)).unwrap_or_else(|| " ".repeat(cw));
                [m(0), m(1), m(2), m(3)]
            }
        }
        MenuPage::Team => {
            let mut rows = Vec::with_capacity(4);
            for row_i in 0..3usize {
                let fmt = |idx: usize| -> (String, Rgb, bool) {
                    if let Some(f) = my_team.get(idx) {
                        let tag = if idx == my_act { "★" } else if f.hp <= 0 { "✖" } else { "●" };
                        let s = format!("[{}]{} {} {}/{}{}", idx + 1, tag, f.name.chars().take(11).collect::<String>(), f.hp, f.max_hp, f.status.tag());
                        let col = if f.hp <= 0 { (140, 80, 80) } else if idx == my_act { gold } else { green };
                        (s, col, f.hp > 0)
                    } else { (String::new(), dim, false) }
                };
                let (l, lc, lb) = fmt(row_i * 2);
                let (r, rc, rb) = fmt(row_i * 2 + 1);
                rows.push(two_col_row(&l, lc, lb, &r, rc, rb, cw));
            }
            let foot = if force_switch { "FAINTED! Press [1-6] to send your next Pokemon!" } else { "[1-6] Switch Fighter (uses turn) | [0/ESC] Back" };
            let fc = if force_switch { red } else { dim };
            rows.push(pad_right(foot, cw).truecolor(fc.0, fc.1, fc.2).bold().to_string());
            [rows[0].clone(), rows[1].clone(), rows[2].clone(), rows[3].clone()]
        }
        MenuPage::Taunt => {
            let r0 = pad_right("LIVE PVP TAUNTS — Sends instantly without ending turn! ([0/ESC] Back)", cw).truecolor(green.0, green.1, green.2).bold().to_string();
            let r1 = two_col_row(&format!("[1] {}", TAUNTS[0]), cyan, true, &format!("[2] {}", TAUNTS[1]), gold, true, cw);
            let r2 = two_col_row(&format!("[3] {}", TAUNTS[2]), green, true, &format!("[4] {}", TAUNTS[3]), pink, true, cw);
            let r3 = two_col_row(&format!("[5] {}", TAUNTS[4]), red, true, &format!("[6] {}", TAUNTS[5]), cyan, true, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::Music => {
            let all = BgmTrack::all();
            let fmt = |idx: usize| -> (String, Rgb, bool) {
                let tr = all[idx];
                let on = !muted && tr == track;
                (format!("[{}] {}{}", idx + 1, tr.name(), if on { " ♪" } else { "" }), if on { gold } else { tr.color() }, on)
            };
            let (a0, c0, b0) = fmt(0); let (a1, c1, b1) = fmt(1);
            let (a2, c2, b2) = fmt(2); let (a3, c3, b3) = fmt(3);
            let (a4, c4, b4) = fmt(4); let (a5, c5, b5) = fmt(5);
            let (a6, c6, b6) = fmt(6); let (a7, c7, b7) = fmt(7);
            [
                two_col_row(&a0, c0, b0, &a1, c1, b1, cw),
                two_col_row(&a2, c2, b2, &a3, c3, b3, cw),
                two_col_row(&a4, c4, b4, &a5, c5, b5, cw),
                two_col_row(&format!("{} | {}", a6, a7), if b7 { c7 } else { c6 }, b6 || b7, if muted { "[M] Unmute | [0] Back" } else { "[M] Mute | [0] Back" }, dim, false, cw),
            ]
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_pvp_telemetry(
    my_team: &[PvpFighter], my_act: usize, op_team: &[PvpFighter], op_act: usize,
    my_side: SideField, op_side: SideField, field: FieldState, metrics: &NetMetrics,
    chats: &[String], tel_w: usize, total_rows: usize,
) -> Vec<String> {
    let (p1, p2) = (&my_team[my_act], &op_team[op_act]);
    let mut rows = Vec::new();
    let sep = "─".repeat(tel_w).truecolor(65, 95, 120).to_string();
    let (sp1, sp2) = (eff_speed(p1, my_side, field), eff_speed(p2, op_side, field));
    let p1_first = if field.trick_room > 0 { sp1 < sp2 } else { sp1 >= sp2 };
    let wp = pvp_win_prob(my_team, my_act, op_team, op_act, my_side, op_side, field);
    let wp_bw = tel_w.saturating_sub(13).clamp(6, 18);
    let wp_fill = ((wp as usize * wp_bw + 50) / 100).clamp(1, wp_bw);
    let wp_bar = format!("{}{}", "█".repeat(wp_fill).truecolor(90, 240, 130), "█".repeat(wp_bw - wp_fill).truecolor(240, 85, 95));

    let (sig_bars, sig_c) = metrics.quality_badge();
    let mode_s = if metrics.is_global { "GLOBAL" } else { "LAN" };
    let ping_line = format!("{} {}  PING {} (±{}ms)", sig_bars, mode_s, metrics.ping_text(), metrics.jitter_ms);
    let pkt_line = format!("ROOM:{} | TX:{} RX:{}", metrics.room_label.chars().take(11).collect::<String>(), metrics.tx_pkts, metrics.rx_pkts);
    let opp_st = if metrics.opp_ready { "RIVAL: LOCKED IN ✓" } else { "RIVAL: THINKING..." };

    rows.push(center_str("NET & TACTICAL HUD", tel_w).truecolor(255, 145, 235).bold().to_string());
    rows.push(sep.clone());
    rows.push(pad_right(&ping_line, tel_w).truecolor(sig_c.0, sig_c.1, sig_c.2).bold().to_string());
    rows.push(pad_right(&pkt_line, tel_w).truecolor(175, 200, 225).to_string());
    rows.push(pad_right(opp_st, tel_w).truecolor(if metrics.opp_ready { 90 } else { 255 }, if metrics.opp_ready { 245 } else { 215 }, if metrics.opp_ready { 135 } else { 95 }).bold().to_string());
    rows.push(sep.clone());

    rows.push(format!("WIN {} {:>2}%{}", wp_bar, wp, " ".repeat(tel_w.saturating_sub(8 + wp_bw))));
    rows.push(pad_right(&format!("WTH: {}  TRN: {}", field.weather.tag(), field.terrain.tag()), tel_w).truecolor(130, 225, 255).to_string());
    rows.push(pad_right(&format!("YOU: {}", my_side.summary()), tel_w).truecolor(140, 235, 165).to_string());
    rows.push(pad_right(&format!("OPP: {}", op_side.summary()), tel_w).truecolor(255, 140, 140).to_string());
    let ord = if p1_first { format!("SPE {:>3}v{:<3} ▸ YOU 1ST", sp1, sp2) } else { format!("SPE {:>3}v{:<3} ▸ OPP 1ST", sp1, sp2) };
    rows.push(pad_right(&ord, tel_w).truecolor(if p1_first { 90 } else { 255 }, if p1_first { 240 } else { 110 }, if p1_first { 130 } else { 110 }).bold().to_string());
    rows.push(sep.clone());

    rows.push(pad_right("LIVE CALCS", tel_w).truecolor(255, 215, 70).bold().to_string());
    for mv in &p1.moves {
        let mc = type_rgb(&mv.mtype);
        let sn: String = mv.name.chars().take(11).collect();
        let line = if mv.is_status || mv.power <= 0 { format!("{:<11} STATUS ({}PP)", sn, mv.pp) }
        else {
            let (dmin, eff, ab) = calc_dmg(mv, p1, p2, op_side, field, false, 0.85);
            let (dmax, _, _) = calc_dmg(mv, p1, p2, op_side, field, false, 1.00);
            if ab.is_some() || eff == 0.0 { format!("{:<11} IMMUNE (0%)", sn) }
            else {
                let p_lo = (dmin as f32 / p2.max_hp.max(1) as f32 * 100.0).round() as i32;
                let p_hi = (dmax as f32 / p2.max_hp.max(1) as f32 * 100.0).round() as i32;
                let ko = if dmin >= p2.hp { "OHKO" } else if dmin * 2 >= p2.hp { "2HKO" } else { "" };
                format!("{:<11} {:>2}-{:>3}% {}", sn, p_lo.min(999), p_hi.min(999), ko)
            }
        };
        rows.push(pad_right(&line, tel_w).truecolor(mc.0, mc.1, mc.2).to_string());
    }
    rows.push(sep.clone());
    rows.push(pad_right("LIVE CHAT ([4] Taunt)", tel_w).truecolor(120, 240, 255).bold().to_string());
    let start_c = chats.len().saturating_sub(2);
    for c in chats.iter().skip(start_c) {
        rows.push(pad_right(c, tel_w).truecolor(235, 225, 165).to_string());
    }

    rows.truncate(total_rows);
    while rows.len() < total_rows { rows.push(" ".repeat(tel_w)); }
    rows
}

#[allow(clippy::too_many_arguments)]
fn draw_pvp_frame(
    out: &mut io::Stdout, gfx: &mut PvpGfx, my_team: &[PvpFighter], my_act: usize,
    op_team: &[PvpFighter], op_act: usize, my_side: SideField, op_side: SideField,
    title: &str, field: FieldState, metrics: &NetMetrics, logs: &[(String, Rgb)], chats: &[String],
    fx_override: Option<(&str, Rgb)>, menu_rows: &[String; 4],
    pose1: Pose, pose2: Pose, shake_dx: i32, force_ui: bool,
) {
    let (p1, p2) = (&my_team[my_act], &op_team[op_act]);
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
    let base_col0 = (tw.saturating_sub(total_w) / 2 + 1) as i32;
    let max_col0 = (tw.saturating_sub(total_w) + 1).max(1) as i32;
    let col0 = (base_col0 + shake_dx).clamp(1, max_col0) as usize;
    let show_hud3 = th >= 26 && cw >= 56;
    let log_h: usize = if th >= 29 { 2 } else { 1 };
    let menu_h: usize = 4;
    let overhead = (if show_hud3 { 8 } else { 7 }) + log_h + menu_h;
    let arena_h = th.saturating_sub(overhead).clamp(5, 22);
    let arena_start_row = if show_hud3 { 7 } else { 6 };

    let (slot1_w, slot2_w) = split_arena_slots(cw, &p1.raw_frames, &p2.raw_frames);
    let use_gfx = gfx.proto.is_some() && !is_micro && slot1_w.min(slot2_w) >= 12 && arena_h >= 5;
    let t1 = if pose1.flash { SpriteTint::HitFlash } else { p1.visual_tint() };
    let t2 = if pose2.flash { SpriteTint::HitFlash } else { p2.visual_tint() };
    let key = (tw, th, p1.raw_slug.clone(), p2.raw_slug.clone(), t1, t2);

    let mut ui_dirty = force_ui || shake_dx != 0;
    let mut p1_dirty = false;
    let mut p2_dirty = false;

    if gfx.cache_key != key {
        gfx.cache_key = key;
        gfx.use_gfx = use_gfx;
        gfx.slot1_w = slot1_w;
        gfx.slot2_w = slot2_w;
        if use_gfx {
            let (is_kitty, is_sixel) = gfx.proto.unwrap();
            let ((c1, rw1, g1), (c2, rw2, g2)) = thread::scope(|s| {
                let j1 = s.spawn(|| bake_pvp_gfx(&p1.raw_frames, slot1_w, arena_h, p1.height_m, t1, is_kitty, is_sixel, 84));
                let j2 = s.spawn(|| bake_pvp_gfx(&p2.raw_frames, slot2_w, arena_h, p2.height_m, t2, is_kitty, is_sixel, 85));
                (j1.join().unwrap(), j2.join().unwrap())
            });
            gfx.uc1 = c1; gfx.ur1 = rw1; gfx.gfx1 = g1;
            gfx.uc2 = c2; gfx.ur2 = rw2; gfx.gfx2 = g2;
            gfx.q1.clear(); gfx.q2.clear();
        } else {
            gfx.q1 = bake_pvp_quad(&p1.raw_frames, slot1_w, arena_h, p1.height_m, t1);
            gfx.q2 = bake_pvp_quad(&p2.raw_frames, slot2_w, arena_h, p2.height_m, t2);
            gfx.gfx1.clear(); gfx.gfx2.clear();
        }
        gfx.f1_idx = 0; gfx.f2_idx = 0; gfx.next_f1 = now; gfx.next_f2 = now;
        gfx.full_clear = true; ui_dirty = true; p1_dirty = true; p2_dirty = true;
    }

    let p1_pose_chg = pose1 != gfx.prev_p1;
    let p2_pose_chg = pose2 != gfx.prev_p2;
    if p1_pose_chg { gfx.prev_p1 = pose1; p1_dirty = true; if !gfx.use_gfx { ui_dirty = true; } }
    if p2_pose_chg { gfx.prev_p2 = pose2; p2_dirty = true; if !gfx.use_gfx { ui_dirty = true; } }

    if now >= gfx.next_f1 {
        let len = if gfx.use_gfx { gfx.gfx1.len() } else { gfx.q1.len() };
        if len > 1 && !pose1.hide {
            gfx.f1_idx = (gfx.f1_idx + 1) % len;
            let d = if gfx.use_gfx { gfx.gfx1[gfx.f1_idx].1 } else { gfx.q1[gfx.f1_idx].2 };
            gfx.next_f1 = now + Duration::from_millis(d.clamp(40, 220));
            p1_dirty = true; if !gfx.use_gfx { ui_dirty = true; }
        } else { gfx.next_f1 = now + Duration::from_millis(120); }
    }
    if now >= gfx.next_f2 {
        let len = if gfx.use_gfx { gfx.gfx2.len() } else { gfx.q2.len() };
        if len > 1 && !pose2.hide {
            gfx.f2_idx = (gfx.f2_idx + 1) % len;
            let d = if gfx.use_gfx { gfx.gfx2[gfx.f2_idx].1 } else { gfx.q2[gfx.f2_idx].2 };
            gfx.next_f2 = now + Duration::from_millis(d.clamp(40, 220));
            p2_dirty = true; if !gfx.use_gfx { ui_dirty = true; }
        } else { gfx.next_f2 = now + Duration::from_millis(120); }
    }

    if !ui_dirty && !p1_dirty && !p2_dirty && !gfx.full_clear { return; }

    let body_rows = (if show_hud3 { 5 } else { 4 }) + arena_h + log_h + 1 + menu_h;
    let tel_rows = if show_tel {
        build_pvp_telemetry(my_team, my_act, op_team, op_act, my_side, op_side, field, metrics, chats, tel_w, body_rows)
    } else { vec![] };

    let accent = if p1.terastallized { (255, 130, 235) } else { (195, 120, 255) };
    let bv = "│".truecolor(accent.0, accent.1, accent.2).to_string();
    let mid_col = col0 + 1 + left_in;

    let mut buf = String::with_capacity(28672);
    buf.push_str("\x1b[?2026h");
    if gfx.full_clear || shake_dx != 0 {
        buf.push_str("\x1b_Ga=d,d=A\x1b\\\x1b[2J\x1b[H");
        ui_dirty = true; p1_dirty = true; p2_dirty = true;
    }

    if ui_dirty {
        let top = if show_tel { format!("╭{}┬{}╮", "─".repeat(left_in), "─".repeat(tel_in)) } else { format!("╭{}╮", "─".repeat(left_in)) }.truecolor(accent.0, accent.1, accent.2);
        let sep_l = format!("├{}┤", "─".repeat(left_in)).truecolor(accent.0, accent.1, accent.2);
        let bot = if show_tel { format!("╰{}┴{}╯", "─".repeat(left_in), "─".repeat(tel_in)) } else { format!("╰{}╯", "─".repeat(left_in)) }.truecolor(accent.0, accent.1, accent.2);

        let mut left_lines: Vec<Option<String>> = Vec::with_capacity(body_rows);
        let (sig_bars, _) = metrics.quality_badge();
        let hdr_s = if field.weather == Weather::None {
            format!("{} | {} {}", title, sig_bars, metrics.ping_text())
        } else {
            format!("{} | {} | {}", title, field.weather.tag(), metrics.ping_text())
        };
        left_lines.push(Some(center_str(&hdr_s, cw).truecolor(255, 215, 70).bold().to_string()));
        left_lines.push(None);

        let side_w = cw.saturating_sub(2) / 2;
        let mid_sp = cw.saturating_sub(side_w * 2);
        let dots_for = |ts: &[PvpFighter]| -> String {
            if ts.len() <= 1 { return String::new(); }
            let mut s = String::from(" ");
            for f in ts { s.push(if f.hp > 0 { '●' } else { '○' }); }
            s
        };
        let n1 = pad_right(&format!("YOU: {}{}{}{}", if p1.terastallized { "★" } else { "" }, p1.name, p1.status.tag(), dots_for(my_team)), side_w);
        let n2 = pad_right(&format!("OPP: {}{}{}{}", if p2.terastallized { "★" } else { "" }, p2.name, p2.status.tag(), dots_for(op_team)), side_w);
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
            let (w1, l1, _) = &gfx.q1[gfx.f1_idx % gfx.q1.len().max(1)];
            let (w2, l2, _) = &gfx.q2[gfx.f2_idx % gfx.q2.len().max(1)];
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
                } else { left_lines.push(Some(" ".repeat(cw))); }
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
                if show_tel { buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, mid_col, bv, &tel_rows[i], bv)); }
                else { buf.push_str(&format!("\x1b[{};{}H{}", r1, mid_col, bv)); }
            } else if let Some(l) = lopt {
                if show_tel { buf.push_str(&format!("\x1b[{};{}H{} {} {} {} {}", r1, col0, bv, l, bv, &tel_rows[i], bv)); }
                else { buf.push_str(&format!("\x1b[{};{}H{} {} {}", r1, col0, bv, l, bv)); }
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
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=84,q=2\x1b\\"); }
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
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=85,q=2\x1b\\"); }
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

#[allow(clippy::too_many_arguments)]
fn pvp_pause(
    out: &mut io::Stdout, gfx: &mut PvpGfx, link: &mut NetLink,
    my_team: &[PvpFighter], my_act: usize, op_team: &[PvpFighter], op_act: usize,
    my_side: SideField, op_side: SideField, title: &str, field: FieldState,
    logs: &mut Vec<(String, Rgb)>, chats: &mut Vec<String>,
    fx_text: &str, fx_col: Rgb, bgm_lbl: &str, muted: bool,
    pose1: Pose, pose2: Pose, shake_dx: i32, dur_ms: u64,
) {
    let start = Instant::now();
    let mut first = true;
    while start.elapsed() < Duration::from_millis(dur_ms) {
        link.pump_background(logs, chats, muted);
        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(Event::Resize(_, _)) = event::read() { gfx.invalidate(); first = true; }
        }
        let cw = current_left_cw();
        let busy = [
            center_str("⚔  SYNCHRONIZED ONLINE PvP TURN  ⚔", cw).truecolor(255, 215, 70).bold().to_string(),
            " ".repeat(cw),
            center_str(&format!("PING: {}  |  BGM: {}", link.metrics.ping_text(), bgm_lbl), cw).truecolor(175, 200, 225).to_string(),
            " ".repeat(cw),
        ];
        draw_pvp_frame(out, gfx, my_team, my_act, op_team, op_act, my_side, op_side, title, field, &link.metrics, logs, chats, Some((fx_text, fx_col)), &busy, pose1, pose2, shake_dx, first);
        first = false;
    }
}

fn push_log(logs: &mut Vec<(String, Rgb)>, msg: String, col: Rgb) {
    logs.push((msg, col));
    if logs.len() > 30 { logs.remove(0); }
}

fn apply_entry_abilities(f_in: &mut PvpFighter, foe: &mut PvpFighter, field: &mut FieldState) -> Option<String> {
    let ab = f_in.ability.clone();
    let low = ab.to_lowercase();
    if low.contains("drought") || low.contains("desolate land") { field.weather = Weather::Sun(5); return Some(format!("{}'s {} intensified the sun!", f_in.name, ab)); }
    if low.contains("drizzle") || low.contains("primordial sea") { field.weather = Weather::Rain(5); return Some(format!("{}'s {} summoned rain!", f_in.name, ab)); }
    if low.contains("sand stream") { field.weather = Weather::Sand(5); return Some(format!("{}'s {} whipped up sand!", f_in.name, ab)); }
    if low.contains("snow warning") { field.weather = Weather::Snow(5); return Some(format!("{}'s {} summoned snow!", f_in.name, ab)); }
    if low.contains("electric surge") || low.contains("hadron engine") { field.terrain = Terrain::Electric(5); return Some(format!("{}'s {} electrified the field!", f_in.name, ab)); }
    if low.contains("grassy surge") { field.terrain = Terrain::Grassy(5); return Some(format!("{}'s {} grew Grassy Terrain!", f_in.name, ab)); }
    if low.contains("psychic surge") { field.terrain = Terrain::Psychic(5); return Some(format!("{}'s {} warped Psychic Terrain!", f_in.name, ab)); }
    if low.contains("misty surge") { field.terrain = Terrain::Misty(5); return Some(format!("{}'s {} shrouded Mist!", f_in.name, ab)); }
    if low.contains("intimidate") { foe.stages[0] = (foe.stages[0] - 1).clamp(-6, 6); return Some(format!("{}'s Intimidate cut {}'s Atk (-1)!", f_in.name, foe.name)); }
    None
}

fn apply_entry_hazards(f: &mut PvpFighter, side: &mut SideField) -> Option<String> {
    if f.item == CompItem::HeavyDutyBoots { return None; }
    let mut notes = Vec::new();
    if side.stealth_rock {
        let rk = defensive_multipliers(&f.active_types()).get("Rock").copied().unwrap_or(1.0);
        let dmg = ((f.max_hp as f32 * 0.125 * rk).round() as i32).max(1);
        f.hp = (f.hp - dmg).max(0);
        notes.push(format!("Stealth Rock -{}", dmg));
    }
    if f.is_grounded() {
        if side.spikes > 0 {
            let frac = match side.spikes { 1 => 0.125, 2 => 0.166, _ => 0.25 };
            let dmg = ((f.max_hp as f32 * frac).round() as i32).max(1);
            f.hp = (f.hp - dmg).max(0);
            notes.push(format!("Spikes -{}", dmg));
        }
        if side.toxic_spikes > 0 {
            if f.active_types().iter().any(|t| t.eq_ignore_ascii_case("Poison")) { side.toxic_spikes = 0; notes.push("cleared Toxic Spikes".into()); }
            else if f.status == Status::None && !f.active_types().iter().any(|t| t.eq_ignore_ascii_case("Steel")) {
                f.status = Status::Poison(if side.toxic_spikes >= 2 { 2 } else { 1 });
                notes.push("poisoned".into());
            }
        }
        if side.sticky_web { f.stages[4] = (f.stages[4] - 1).clamp(-6, 6); notes.push("Sticky Web -1 Spe".into()); }
    }
    if notes.is_empty() { None } else { Some(format!("{} hit hazards: {}!", f.name, notes.join(", "))) }
}

fn parse_action_pkt(v: &Value) -> Option<NetAction> {
    if v["type"].as_str()? != "action" { return None; }
    match v["kind"].as_str()? {
        "move" => Some(NetAction::Move { slot: v["idx"].as_u64()? as usize, tera: v["tera"].as_bool().unwrap_or(false) }),
        "switch" => Some(NetAction::Switch(v["idx"].as_u64()? as usize)),
        "forfeit" => Some(NetAction::Forfeit),
        _ => None,
    }
}

fn send_action_pkt(link: &mut NetLink, turn: u32, act: NetAction) -> bool {
    let val = match act {
        NetAction::Move { slot, tera } => json!({"type": "action", "turn": turn, "kind": "move", "idx": slot, "tera": tera}),
        NetAction::Switch(idx) => json!({"type": "action", "turn": turn, "kind": "switch", "idx": idx}),
        NetAction::Forfeit => json!({"type": "action", "turn": turn, "kind": "forfeit", "idx": 0}),
    };
    link.send(val)
}

#[allow(clippy::too_many_arguments)]
fn choose_and_sync_actions(
    out: &mut io::Stdout, gfx: &mut PvpGfx, link: &mut NetLink,
    my_team: &[PvpFighter], my_act: usize, op_team: &[PvpFighter], op_act: usize,
    my_side: SideField, op_side: SideField, title: &str, field: FieldState, turn: u32,
    logs: &mut Vec<(String, Rgb)>, chats: &mut Vec<String>,
    bgm: &mut BgmPlayer, track: &mut BgmTrack,
) -> Option<(NetAction, NetAction)> {
    let mut page = MenuPage::Main;
    let mut tera_armed = false;
    let mut local_act: Option<NetAction> = None;
    let mut remote_act: Option<NetAction> = link.queued_actions.remove(&turn);
    let mut force_ui = true;
    let mut last_rtt_seen = link.metrics.rtt_ms;
    link.metrics.opp_ready = remote_act.is_some();
    if remote_act.is_some() {
        push_log(logs, "Rival already locked in! Make your move!".into(), (120, 240, 255));
    }

    let p1_pose = Pose { hide: my_team[my_act].hp == 0, ..Pose::default() };
    let p2_pose = Pose { hide: op_team[op_act].hp == 0, ..Pose::default() };

    loop {
        if link.disconnected { return None; }
        link.maybe_heartbeat();
        while let Some(pkt) = link.poll_packet() {
            match pkt["type"].as_str().unwrap_or("") {
                "disconnect" => {
                    push_log(logs, "Opponent disconnected from match.".into(), (255, 100, 100));
                    return None;
                }
                "chat" => {
                    if let Some(txt) = pkt["text"].as_str() {
                        let line = format!("OPP: {}", txt);
                        chats.push(line.clone());
                        if chats.len() > 16 { chats.remove(0); }
                        push_log(logs, format!("💬 {}", line), (255, 225, 115));
                        play_sfx(SfxKind::Cursor, bgm.is_muted());
                        force_ui = true;
                    }
                }
                "action" => {
                    if let Some(a) = parse_action_pkt(&pkt) {
                        let pkt_turn = pkt["turn"].as_u64().map(|t| t as u32).unwrap_or(turn);
                        if pkt_turn == turn {
                            remote_act = Some(a);
                            link.metrics.opp_ready = true;
                            if local_act.is_none() {
                                push_log(logs, "Rival locked in! Make your move!".into(), (120, 240, 255));
                                force_ui = true;
                            }
                        } else if pkt_turn > turn {
                            link.queued_actions.insert(pkt_turn, a);
                        }
                    }
                }
                "fswitch" => {
                    if let (Some(t), Some(idx)) = (pkt["turn"].as_u64(), pkt["idx"].as_u64()) {
                        link.queued_fswitches.insert(t as u32, idx as usize);
                    }
                }
                _ => {}
            }
        }
        if link.metrics.rtt_ms != last_rtt_seen {
            last_rtt_seen = link.metrics.rtt_ms;
            force_ui = true;
        }

        if let (Some(la), Some(ra)) = (local_act, remote_act) {
            return Some((la, ra));
        }

        let cw = current_left_cw();
        let menu = if local_act.is_some() {
            [
                center_str("★  MOVE LOCKED IN — WAITING FOR RIVAL...  ★", cw).truecolor(95, 245, 145).bold().to_string(),
                " ".repeat(cw),
                center_str(&format!("PING: {} (±{}ms)  |  [P] Ping  [M] Mute  [Q] Forfeit", link.metrics.ping_text(), link.metrics.jitter_ms), cw).truecolor(175, 200, 225).to_string(),
                " ".repeat(cw),
            ]
        } else {
            build_pvp_menu(page, my_team, my_act, &op_team[op_act], op_side, field, tera_armed, false, &link.metrics, *track, bgm.is_muted(), cw)
        };
        let hint = if local_act.is_none() && page == MenuPage::Fight && cw < 74 {
            Some(("FIGHT: [1-4] Move | [T] Tera | [0/ESC] Back", (255, 130, 120)))
        } else { None };
        draw_pvp_frame(out, gfx, my_team, my_act, op_team, op_act, my_side, op_side, title, field, &link.metrics, logs, chats, hint, &menu, p1_pose, p2_pose, 0, force_ui);
        force_ui = false;

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                let code = match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                            let _ = send_action_pkt(link, turn, NetAction::Forfeit);
                            return Some((NetAction::Forfeit, remote_act.unwrap_or(NetAction::Forfeit)));
                        }
                        k.code
                    }
                    Event::Resize(_, _) => { gfx.invalidate(); force_ui = true; continue; }
                    _ => continue,
                };
                let muted = bgm.is_muted();
                if matches!(code, KeyCode::Char('m') | KeyCode::Char('M')) { bgm.toggle_mute(); force_ui = true; continue; }
                if matches!(code, KeyCode::Char('p') | KeyCode::Char('P')) {
                    link.send_ping();
                    play_sfx(SfxKind::Cursor, muted);
                    force_ui = true;
                    continue;
                }
                if matches!(code, KeyCode::Char('q') | KeyCode::Char('Q')) {
                    let _ = send_action_pkt(link, turn, NetAction::Forfeit);
                    return Some((NetAction::Forfeit, remote_act.unwrap_or(NetAction::Forfeit)));
                }
                if local_act.is_some() { continue; }
                if matches!(code, KeyCode::Char('c') | KeyCode::Char('C')) {
                    let me = &my_team[my_act];
                    let _ = spawn_play_cry(me.id, me.raw_slug.clone(), me.cry_url.clone());
                    continue;
                }
                if matches!(code, KeyCode::Char('t') | KeyCode::Char('T')) && !my_team[my_act].terastallized && matches!(page, MenuPage::Main | MenuPage::Fight) {
                    tera_armed = !tera_armed;
                    play_sfx(if tera_armed { SfxKind::Tera } else { SfxKind::Cursor }, muted);
                    force_ui = true;
                    continue;
                }

                match page {
                    MenuPage::Main => match code {
                        KeyCode::Char('1') | KeyCode::Char('f') | KeyCode::Char('F') => { play_sfx(SfxKind::Confirm, muted); page = MenuPage::Fight; force_ui = true; }
                        KeyCode::Char('2') | KeyCode::Char('s') | KeyCode::Char('S') => { play_sfx(SfxKind::Confirm, muted); page = MenuPage::Team; force_ui = true; }
                        KeyCode::Char('3') => { play_sfx(SfxKind::Confirm, muted); page = MenuPage::Music; force_ui = true; }
                        KeyCode::Char('4') => { play_sfx(SfxKind::Confirm, muted); page = MenuPage::Taunt; force_ui = true; }
                        KeyCode::Char('5') | KeyCode::Esc => {
                            let _ = send_action_pkt(link, turn, NetAction::Forfeit);
                            local_act = Some(NetAction::Forfeit);
                            force_ui = true;
                        }
                        _ => {}
                    },
                    MenuPage::Fight => match code {
                        KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { play_sfx(SfxKind::Back, muted); page = MenuPage::Main; force_ui = true; }
                        KeyCode::Char(c) if ('1'..='4').contains(&c) => {
                            let slot = (c as usize) - ('1' as usize);
                            let me = &my_team[my_act];
                            let any_usable = (0..me.moves.len()).any(|i| is_move_selectable(me, i));
                            if is_move_selectable(me, slot) || (!any_usable && slot < me.moves.len()) {
                                play_sfx(SfxKind::Confirm, muted);
                                let a = NetAction::Move { slot, tera: tera_armed };
                                if !send_action_pkt(link, turn, a) { return None; }
                                local_act = Some(a);
                                force_ui = true;
                            }
                        }
                        _ => {}
                    },
                    MenuPage::Team => match code {
                        KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { play_sfx(SfxKind::Back, muted); page = MenuPage::Main; force_ui = true; }
                        KeyCode::Char(c) if ('1'..='6').contains(&c) => {
                            let idx = (c as usize) - ('1' as usize);
                            if idx != my_act && my_team.get(idx).map(|f| f.hp > 0).unwrap_or(false) {
                                play_sfx(SfxKind::Confirm, muted);
                                let a = NetAction::Switch(idx);
                                if !send_action_pkt(link, turn, a) { return None; }
                                local_act = Some(a);
                                force_ui = true;
                            }
                        }
                        _ => {}
                    },
                    MenuPage::Taunt => match code {
                        KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { play_sfx(SfxKind::Back, muted); page = MenuPage::Main; force_ui = true; }
                        KeyCode::Char(c) if ('1'..='6').contains(&c) => {
                            let msg = TAUNTS[(c as usize) - ('1' as usize)];
                            let _ = link.send(json!({"type": "chat", "text": msg}));
                            chats.push(format!("YOU: {}", msg));
                            if chats.len() > 16 { chats.remove(0); }
                            push_log(logs, format!("💬 YOU: {}", msg), (120, 240, 255));
                            play_sfx(SfxKind::Confirm, muted);
                            page = MenuPage::Main;
                            force_ui = true;
                        }
                        _ => {}
                    },
                    MenuPage::Music => match code {
                        KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { play_sfx(SfxKind::Back, muted); page = MenuPage::Main; force_ui = true; }
                        KeyCode::Char(c) if ('1'..='8').contains(&c) => {
                            let idx = (c as usize) - ('1' as usize);
                            bgm.stop(); *track = BgmTrack::from_index(idx); *bgm = BgmPlayer::start(*track, false);
                            play_sfx(SfxKind::Confirm, false); force_ui = true;
                        }
                        _ => {}
                    },
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_forced_switch(
    out: &mut io::Stdout, gfx: &mut PvpGfx, link: &mut NetLink,
    my_team: &[PvpFighter], my_act: usize, op_team: &[PvpFighter], op_act: usize,
    my_side: SideField, op_side: SideField, title: &str, field: FieldState, turn: u32,
    logs: &mut Vec<(String, Rgb)>, chats: &mut Vec<String>,
    need_local: bool, need_remote: bool, track: BgmTrack, muted: bool,
) -> Option<(Option<usize>, Option<usize>)> {
    let mut local_pick: Option<usize> = if need_local {
        let alive: Vec<usize> = my_team.iter().enumerate().filter(|(_, f)| f.hp > 0).map(|(i, _)| i).collect();
        if alive.len() == 1 {
            let i = alive[0];
            let _ = link.send(json!({"type": "fswitch", "turn": turn, "idx": i}));
            Some(i)
        } else { None }
    } else { Some(my_act) };
    let mut remote_pick: Option<usize> = if need_remote {
        link.queued_fswitches.remove(&turn)
    } else { Some(op_act) };
    let mut force_ui = true;
    let p1_pose = Pose { hide: my_team[my_act].hp == 0, ..Pose::default() };
    let p2_pose = Pose { hide: op_team[op_act].hp == 0, ..Pose::default() };

    loop {
        if link.disconnected { return None; }
        link.maybe_heartbeat();
        while let Some(pkt) = link.poll_packet() {
            match pkt["type"].as_str().unwrap_or("") {
                "disconnect" => return None,
                "fswitch" => {
                    if let Some(i) = pkt["idx"].as_u64() {
                        let pkt_t = pkt["turn"].as_u64().map(|t| t as u32).unwrap_or(turn);
                        if pkt_t == turn { remote_pick = Some(i as usize); force_ui = true; }
                        else if pkt_t > turn { link.queued_fswitches.insert(pkt_t, i as usize); }
                    }
                }
                "action" => {
                    if let (Some(t), Some(a)) = (pkt["turn"].as_u64(), parse_action_pkt(&pkt)) {
                        link.queued_actions.insert(t as u32, a);
                    }
                }
                "chat" => if let Some(t) = pkt["text"].as_str() { chats.push(format!("OPP: {}", t)); force_ui = true; },
                _ => {}
            }
        }
        if local_pick.is_some() && remote_pick.is_some() {
            return Some((if need_local { local_pick } else { None }, if need_remote { remote_pick } else { None }));
        }

        let cw = current_left_cw();
        let menu = if local_pick.is_none() {
            build_pvp_menu(MenuPage::Team, my_team, my_act, &op_team[op_act], op_side, field, false, true, &link.metrics, track, muted, cw)
        } else {
            [
                center_str("WAITING FOR RIVAL TO SEND NEXT POKEMON...", cw).truecolor(255, 215, 70).bold().to_string(),
                " ".repeat(cw), " ".repeat(cw), " ".repeat(cw),
            ]
        };
        draw_pvp_frame(out, gfx, my_team, my_act, op_team, op_act, my_side, op_side, title, field, &link.metrics, logs, chats, None, &menu, p1_pose, p2_pose, 0, force_ui);
        force_ui = false;

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                if local_pick.is_some() { continue; }
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                            return None;
                        }
                        if let KeyCode::Char(c) = k.code {
                            if ('1'..='6').contains(&c) {
                                let idx = (c as usize) - ('1' as usize);
                                if my_team.get(idx).map(|f| f.hp > 0).unwrap_or(false) {
                                    play_sfx(SfxKind::Confirm, muted);
                                    let _ = link.send(json!({"type": "fswitch", "turn": turn, "idx": idx}));
                                    local_pick = Some(idx);
                                    force_ui = true;
                                }
                            }
                        }
                    }
                    Event::Resize(_, _) => { gfx.invalidate(); force_ui = true; }
                    _ => {}
                }
            }
        }
    }
}

fn show_pvp_celebration(out: &mut io::Stdout, won: bool, my_name: &str, opp_name: &str, stats: &PvpStats, metrics: &NetMetrics, reason: &str) {
    let start = Instant::now();
    let spark = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    loop {
        let (tw, th) = term_dims();
        let w = tw.saturating_sub(4).clamp(48, 86).min(tw);
        let cw = w.saturating_sub(4);
        let col0 = tw.saturating_sub(w) / 2 + 1;
        let row0 = th.saturating_sub(20) / 2 + 1;
        let pulse = ((start.elapsed().as_millis() / 320) % 2) == 0;
        let bcol: Rgb = if won { if pulse { (90, 245, 130) } else { (255, 215, 70) } }
            else if pulse { (255, 85, 95) } else { (195, 70, 115) };
        let bv = "│".truecolor(bcol.0, bcol.1, bcol.2).to_string();

        let mut buf = String::with_capacity(6144);
        buf.push_str("\x1b[?2026h\x1b_Ga=d,d=A\x1b\\\x1b[2J");
        let mut r = row0;
        let mut push_r = |line: String| { if r <= th { buf.push_str(&format!("\x1b[{};{}H{}", r, col0, line)); } r += 1; };

        push_r(format!("╭{}╮", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        let hdr = if won { "★   O N L I N E   P v P   V I C T O R Y !   ★" } else { "✖   O N L I N E   P v P   D E F E A T   ✖" };
        push_r(format!("{} {} {}", bv, center_str(hdr, cw).truecolor(bcol.0, bcol.1, bcol.2).bold(), bv));
        push_r(format!("{} {} {}", bv, center_str(reason, cw).bright_white().bold(), bv));
        push_r(format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        push_r(format!("{} {} {}", bv, center_str(&format!("FINAL ACTIVE: {} vs {} ({} Turns)", my_name, opp_name, stats.turns.max(1)), cw).truecolor(130, 225, 255), bv));
        push_r(format!("{} {} {}", bv, center_str(&format!("Damage Dealt: {} HP  |  Taken: {} HP  |  KOs: {}", stats.dmg_dealt, stats.dmg_taken, stats.kos), cw).truecolor(255, 215, 110), bv));
        push_r(format!("{} {} {}", bv, center_str(&format!("Biggest Hit: {} HP  |  Crits: {}  |  SE: {}  |  Tera: {}", stats.biggest_hit, stats.crits, stats.super_eff, if stats.tera_used { "YES" } else { "NO" }), cw).truecolor(255, 145, 235), bv));
        let net_s = format!(
            "LINK: {} | PING {} (Min {}ms / Max {}ms) | TX:{} RX:{}",
            if metrics.is_global { "GLOBAL RELAY" } else { "DIRECT LAN" },
            metrics.ping_text(),
            metrics.min_rtt.unwrap_or(0),
            metrics.max_rtt.unwrap_or(0),
            metrics.tx_pkts,
            metrics.rx_pkts
        );
        push_r(format!("{} {} {}", bv, center_str(&net_s, cw).truecolor(150, 215, 245), bv));

        if !stats.hp_timeline.is_empty() {
            push_r(format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
            let max_p = cw.saturating_sub(15).clamp(8, 34);
            let step = (stats.hp_timeline.len() / max_p).max(1);
            let pts: Vec<(u8, u8)> = stats.hp_timeline.iter().step_by(step).copied().take(max_p).collect();
            let (mut s1, mut s2) = (String::new(), String::new());
            for (a, b) in &pts {
                s1.push(spark[((*a as usize) * 7 / 100).min(7)]);
                s2.push(spark[((*b as usize) * 7 / 100).min(7)]);
            }
            let (l1, l2) = pts.last().copied().unwrap_or((0, 0));
            let vis = 14 + pts.len();
            let lp = cw.saturating_sub(vis) / 2;
            let rp = cw.saturating_sub(vis + lp);
            push_r(format!("{} {}YOU: {} ({:>3}%){} {}", bv, " ".repeat(lp), s1.truecolor(90, 240, 130).bold(), l1, " ".repeat(rp), bv));
            push_r(format!("{} {}OPP: {} ({:>3}%){} {}", bv, " ".repeat(lp), s2.truecolor(255, 105, 105).bold(), l2, " ".repeat(rp), bv));
        }

        push_r(format!("├{}┤", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        push_r(format!("{} {} {}", bv, center_str("Press [ENTER / SPACE / Q] to Return", cw).truecolor(185, 210, 235).bold(), bv));
        push_r(format!("╰{}╯", "─".repeat(w - 2)).truecolor(bcol.0, bcol.1, bcol.2).to_string());
        buf.push_str("\x1b[?2026l");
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

fn sync_ready_barrier(link: &mut NetLink, is_host: bool, seed: u32, wire_team: &[Value]) -> bool {
    let start = Instant::now();
    let mut last_send = Instant::now() - Duration::from_secs(5);
    while start.elapsed() < Duration::from_secs(30) {
        if last_send.elapsed() >= Duration::from_millis(1200) {
            last_send = Instant::now();
            let _ = link.send(json!({"type": "ready"}));
        }
        while let Some(pkt) = link.poll_packet() {
            match pkt["type"].as_str().unwrap_or("") {
                "ready" => {
                    let _ = link.send(json!({"type": "ready"}));
                    return true;
                }
                "join" if is_host => {
                    let _ = link.send(json!({"type": "hello", "seed": seed, "team": wire_team}));
                }
                "action" => {
                    if let (Some(t), Some(a)) = (pkt["turn"].as_u64(), parse_action_pkt(&pkt)) {
                        link.queued_actions.insert(t as u32, a);
                        return true;
                    }
                }
                "disconnect" => return false,
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(35));
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn run_pvp_session(
    mut link: NetLink, is_host: bool, seed: u32,
    mut host_team: Vec<PvpFighter>, mut guest_team: Vec<PvpFighter>,
    muted: bool, bgm_override: Option<BgmTrack>,
) {
    let mut rng = seed;
    let next_r = |st: &mut u32| -> u32 { *st = st.wrapping_mul(1664525).wrapping_add(1013904223); *st >> 16 };
    let mut field = FieldState::default();
    let (mut h_act, mut g_act) = (0usize, 0usize);
    let mut logs: Vec<(String, Rgb)> = Vec::new();
    let mut chats: Vec<String> = Vec::new();
    let mut stats = PvpStats::default();

    if let Some(m) = apply_entry_abilities(&mut host_team[0], &mut guest_team[0], &mut field) { push_log(&mut logs, m, (110, 235, 255)); }
    if let Some(m) = apply_entry_abilities(&mut guest_team[0], &mut host_team[0], &mut field) { push_log(&mut logs, m, (255, 165, 110)); }
    let mode_tag = if link.metrics.is_global { "GLOBAL" } else { "LAN" };
    push_log(&mut logs, format!("{} PvP LINK LIVE! Secret simultaneous turns active!", mode_tag), (95, 245, 145));
    link.send_ping();

    let mut track = bgm_override.unwrap_or(BgmTrack::Rival);
    let mut bgm = BgmPlayer::start(track, muted);
    let _guard = NetGuard::enter();
    let mut out = io::stdout();
    let mut gfx = PvpGfx::new();
    let title = format!("{} PvP [{}] {}v{}", mode_tag, if is_host { "HOST" } else { "GUEST" }, host_team.len(), guest_team.len());

    let mut won = false;
    let mut end_reason = String::from("Match ended.");

    for turn in 1..=200u32 {
        {
            let (my_t, my_i, op_t, op_i) = if is_host { (&host_team, h_act, &guest_team, g_act) } else { (&guest_team, g_act, &host_team, h_act) };
            let p1p = ((my_t[my_i].hp.max(0) as f32 / my_t[my_i].max_hp.max(1) as f32) * 100.0).round() as u8;
            let p2p = ((op_t[op_i].hp.max(0) as f32 / op_t[op_i].max_hp.max(1) as f32) * 100.0).round() as u8;
            stats.hp_timeline.push((p1p, p2p));
        }

        let Some((local_a, remote_a)) = (if is_host {
            choose_and_sync_actions(&mut out, &mut gfx, &mut link, &host_team, h_act, &guest_team, g_act, field.host, field.guest, &title, field, turn, &mut logs, &mut chats, &mut bgm, &mut track)
        } else {
            choose_and_sync_actions(&mut out, &mut gfx, &mut link, &guest_team, g_act, &host_team, h_act, field.guest, field.host, &title, field, turn, &mut logs, &mut chats, &mut bgm, &mut track)
        }) else {
            won = true;
            end_reason = "Opponent disconnected — Victory by default!".into();
            break;
        };

        let (host_a, guest_a) = if is_host { (local_a, remote_a) } else { (remote_a, local_a) };
        if host_a == NetAction::Forfeit || guest_a == NetAction::Forfeit {
            won = local_a != NetAction::Forfeit;
            end_reason = if won { "Opponent forfeited the match!".into() } else { "You forfeited the match.".into() };
            break;
        }

        stats.turns = turn;
        let cur_muted = bgm.is_muted();
        let bgm_lbl = if cur_muted { "OFF" } else { track.name() };

        if let NetAction::Move { tera: true, .. } = host_a {
            if !host_team[h_act].terastallized {
                host_team[h_act].terastallized = true;
                if is_host { stats.tera_used = true; }
                play_sfx(SfxKind::Tera, cur_muted);
                let msg = format!("★ {} TERASTALLIZED into {}! ★", host_team[h_act].name, host_team[h_act].tera_type);
                push_log(&mut logs, msg.clone(), (255, 130, 235));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (255, 130, 235), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 540);
            }
        }
        if let NetAction::Move { tera: true, .. } = guest_a {
            if !guest_team[g_act].terastallized {
                guest_team[g_act].terastallized = true;
                if !is_host { stats.tera_used = true; }
                play_sfx(SfxKind::Tera, cur_muted);
                let msg = format!("★ {} TERASTALLIZED into {}! ★", guest_team[g_act].name, guest_team[g_act].tera_type);
                push_log(&mut logs, msg.clone(), (255, 130, 235));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (255, 130, 235), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 540);
            }
        }

        if let NetAction::Switch(ni) = host_a {
            if host_team[h_act].ability_is("regenerator") && host_team[h_act].hp > 0 {
                let h = host_team[h_act].max_hp / 3;
                host_team[h_act].hp = (host_team[h_act].hp + h).min(host_team[h_act].max_hp);
            }
            host_team[h_act].choice_lock = None; host_team[h_act].stages = [0; 5];
            h_act = ni.min(host_team.len() - 1); gfx.invalidate();
            let msg = format!("Host sent out {}!", host_team[h_act].name);
            push_log(&mut logs, msg.clone(), host_team[h_act].color);
            if let Some(hm) = apply_entry_hazards(&mut host_team[h_act], &mut field.host) { push_log(&mut logs, hm, (255, 120, 100)); }
            if let Some(am) = apply_entry_abilities(&mut host_team[h_act], &mut guest_team[g_act], &mut field) { push_log(&mut logs, am, (110, 235, 255)); }
            let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
            pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, host_team[h_act].color, bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 500);
        }
        if let NetAction::Switch(ni) = guest_a {
            if guest_team[g_act].ability_is("regenerator") && guest_team[g_act].hp > 0 {
                let h = guest_team[g_act].max_hp / 3;
                guest_team[g_act].hp = (guest_team[g_act].hp + h).min(guest_team[g_act].max_hp);
            }
            guest_team[g_act].choice_lock = None; guest_team[g_act].stages = [0; 5];
            g_act = ni.min(guest_team.len() - 1); gfx.invalidate();
            let msg = format!("Guest sent out {}!", guest_team[g_act].name);
            push_log(&mut logs, msg.clone(), guest_team[g_act].color);
            if let Some(hm) = apply_entry_hazards(&mut guest_team[g_act], &mut field.guest) { push_log(&mut logs, hm, (255, 120, 100)); }
            if let Some(am) = apply_entry_abilities(&mut guest_team[g_act], &mut host_team[h_act], &mut field) { push_log(&mut logs, am, (110, 235, 255)); }
            let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
            pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, guest_team[g_act].color, bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 500);
        }

        let mut order: Vec<(bool, usize)> = Vec::new();
        match (host_a, guest_a) {
            (NetAction::Move { slot: hs, .. }, NetAction::Move { slot: gs, .. }) => {
                let hm = &host_team[h_act].moves[hs.min(host_team[h_act].moves.len() - 1)];
                let gm = &guest_team[g_act].moves[gs.min(guest_team[g_act].moves.len() - 1)];
                let hp_pr = hm.priority + if hm.is_status && host_team[h_act].ability_is("prankster") { 1 } else { 0 };
                let gp_pr = gm.priority + if gm.is_status && guest_team[g_act].ability_is("prankster") { 1 } else { 0 };
                let (hsp, gsp) = (eff_speed(&host_team[h_act], field.host, field), eff_speed(&guest_team[g_act], field.guest, field));
                let host_first = if hp_pr != gp_pr { hp_pr > gp_pr }
                    else if hsp != gsp { if field.trick_room > 0 { hsp < gsp } else { hsp > gsp } }
                    else { next_r(&mut rng) % 2 == 0 };
                if host_first { order.push((true, hs)); order.push((false, gs)); }
                else { order.push((false, gs)); order.push((true, hs)); }
            }
            (NetAction::Move { slot: hs, .. }, _) => order.push((true, hs)),
            (_, NetAction::Move { slot: gs, .. }) => order.push((false, gs)),
            _ => {}
        }

        for (host_attacks, slot) in order {
            if host_team[h_act].hp <= 0 || guest_team[g_act].hp <= 0 { break; }
            let r = next_r(&mut rng);
            let local_attacks = host_attacks == is_host;

            let blocked = {
                let atk = if host_attacks { &mut host_team[h_act] } else { &mut guest_team[g_act] };
                match atk.status {
                    Status::Sleep(rem) if rem > 1 => { atk.status = Status::Sleep(rem - 1); Some(format!("{} is fast asleep!", atk.name)) }
                    Status::Sleep(_) => { atk.status = Status::None; None }
                    Status::Paralyze if r % 4 == 0 => Some(format!("{} is paralyzed!", atk.name)),
                    _ => None,
                }
            };
            if let Some(msg) = blocked {
                play_sfx(SfxKind::Status, cur_muted);
                push_log(&mut logs, msg.clone(), (255, 215, 70));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (255, 215, 70), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 520);
                continue;
            }

            let (mv, atk_name, atk_col) = {
                let atk = if host_attacks { &mut host_team[h_act] } else { &mut guest_team[g_act] };
                let s = slot.min(atk.moves.len() - 1);
                if atk.moves[s].pp > 0 { atk.moves[s].pp -= 1; }
                if matches!(atk.item, CompItem::ChoiceBand | CompItem::ChoiceSpecs | CompItem::ChoiceScarf) && atk.choice_lock.is_none() {
                    atk.choice_lock = Some(atk.moves[s].name.clone());
                }
                (atk.moves[s].clone(), atk.name.clone(), atk.color)
            };

            {
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                let (p1, p2) = if local_attacks { (Pose { shift: 3, ..Pose::default() }, Pose::default()) } else { (Pose::default(), Pose { shift: 3, ..Pose::default() }) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &format!("✦ {} used {}! ✦", atk_name, mv.name), type_rgb(&mv.mtype), bgm_lbl, cur_muted, p1, p2, 0, 300);
            }

            let nl = mv.name.to_lowercase();
            if nl == "protect" || nl == "detect" {
                if host_attacks { host_team[h_act].protected = true; } else { guest_team[g_act].protected = true; }
                play_sfx(SfxKind::StatUp, cur_muted);
                let msg = format!("{} protected itself!", atk_name);
                push_log(&mut logs, msg.clone(), (110, 235, 255));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (110, 235, 255), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 460);
                continue;
            }
            if !mv.target_self && (if host_attacks { guest_team[g_act].protected } else { host_team[h_act].protected }) {
                play_sfx(SfxKind::HitResist, cur_muted);
                let dn = if host_attacks { &guest_team[g_act].name } else { &host_team[h_act].name };
                let msg = format!("{} blocked {} with Protect!", dn, mv.name);
                push_log(&mut logs, msg.clone(), (110, 235, 255));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (110, 235, 255), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 480);
                continue;
            }
            if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
                play_sfx(SfxKind::Back, cur_muted);
                let msg = format!("{} used {} — MISSED!", atk_name, mv.name);
                push_log(&mut logs, msg.clone(), (200, 200, 215));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (200, 200, 215), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 480);
                continue;
            }

            if mv.is_status {
                let mut msg = format!("{} used {}!", atk_name, mv.name);
                let mut sfx = SfxKind::Status;
                if nl == "stealth rock" { if host_attacks { field.guest.stealth_rock = true; } else { field.host.stealth_rock = true; } msg = format!("{} set Stealth Rock!", atk_name); }
                else if nl == "spikes" { let s = if host_attacks { &mut field.guest.spikes } else { &mut field.host.spikes }; *s = (*s + 1).min(3); msg = format!("{} scattered Spikes (L{})!", atk_name, *s); }
                else if nl == "toxic spikes" { let s = if host_attacks { &mut field.guest.toxic_spikes } else { &mut field.host.toxic_spikes }; *s = (*s + 1).min(2); msg = format!("{} set Toxic Spikes (L{})!", atk_name, *s); }
                else if nl == "sticky web" { if host_attacks { field.guest.sticky_web = true; } else { field.host.sticky_web = true; } msg = format!("{} spun Sticky Web!", atk_name); }
                else if nl == "defog" { field.host.clear_hazards(); field.guest.clear_hazards(); msg = format!("{} cleared hazards with Defog!", atk_name); }
                else if nl == "reflect" { if host_attacks { field.host.reflect = 5; } else { field.guest.reflect = 5; } sfx = SfxKind::StatUp; msg = format!("{} raised Reflect!", atk_name); }
                else if nl == "light screen" { if host_attacks { field.host.light_screen = 5; } else { field.guest.light_screen = 5; } sfx = SfxKind::StatUp; msg = format!("{} raised Light Screen!", atk_name); }
                else if nl == "aurora veil" { if host_attacks { field.host.aurora_veil = 5; } else { field.guest.aurora_veil = 5; } sfx = SfxKind::StatUp; msg = format!("{} raised Aurora Veil!", atk_name); }
                else if nl == "tailwind" { if host_attacks { field.host.tailwind = 4; } else { field.guest.tailwind = 4; } sfx = SfxKind::StatUp; msg = format!("{} set Tailwind!", atk_name); }
                else if nl == "trick room" { field.trick_room = if field.trick_room > 0 { 0 } else { 5 }; msg = format!("{} warped Trick Room!", atk_name); }
                else if nl == "leech seed" {
                    let def = if host_attacks { &mut guest_team[g_act] } else { &mut host_team[h_act] };
                    if !def.active_types().iter().any(|t| t.eq_ignore_ascii_case("Grass")) { def.leech_seeded = true; msg = format!("{} seeded {}!", atk_name, def.name); }
                } else if mv.healing > 0 {
                    sfx = SfxKind::Heal;
                    let atk = if host_attacks { &mut host_team[h_act] } else { &mut guest_team[g_act] };
                    let hl = (atk.max_hp * mv.healing / 100).max(25);
                    atk.hp = (atk.hp + hl).min(atk.max_hp);
                    msg = format!("{} healed +{} HP!", atk_name, hl);
                } else if !mv.stat_changes.is_empty() {
                    let tgt = if mv.target_self == host_attacks { &mut host_team[h_act] } else { &mut guest_team[g_act] };
                    let mut net = 0;
                    for (sn, d) in &mv.stat_changes {
                        let idx = match sn.as_str() { "attack" => Some(0), "defense" => Some(1), "special-attack" => Some(2), "special-defense" => Some(3), "speed" => Some(4), _ => None };
                        if let Some(i) = idx { tgt.stages[i] = (tgt.stages[i] + d).clamp(-6, 6); net += d; }
                    }
                    sfx = if net >= 0 { SfxKind::StatUp } else { SfxKind::StatDown };
                    msg = format!("{} used {}!", atk_name, mv.name);
                } else {
                    let def = if host_attacks { &mut guest_team[g_act] } else { &mut host_team[h_act] };
                    if def.status == Status::None && !(matches!(field.terrain, Terrain::Misty(_)) && def.is_grounded()) {
                        match mv.ailment.as_str() {
                            "burn" => { def.status = Status::Burn; msg = format!("{} burned {}!", atk_name, def.name); }
                            "paralysis" => { def.status = Status::Paralyze; msg = format!("{} paralyzed {}!", atk_name, def.name); }
                            "sleep" => { def.status = Status::Sleep(((r % 3) + 1) as u8); msg = format!("{} put {} to sleep!", atk_name, def.name); }
                            "poison" => { def.status = Status::Poison(1); msg = format!("{} poisoned {}!", atk_name, def.name); }
                            "freeze" => { def.status = Status::Frostbite; msg = format!("{} frostbit {}!", atk_name, def.name); }
                            _ => {}
                        }
                    }
                }
                play_sfx(sfx, cur_muted);
                push_log(&mut logs, msg.clone(), atk_col);
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, atk_col, bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 520);
                continue;
            }

            let crit = r % 16 == 0;
            let roll = 0.85 + ((r % 16) as f32 * 0.01);
            let (mut dmg, eff, ab) = if host_attacks {
                calc_dmg(&mv, &host_team[h_act], &guest_team[g_act], field.guest, field, crit, roll)
            } else {
                calc_dmg(&mv, &guest_team[g_act], &host_team[h_act], field.host, field, crit, roll)
            };

            if let Some(abn) = ab {
                play_sfx(SfxKind::HitResist, cur_muted);
                let def = if host_attacks { &mut guest_team[g_act] } else { &mut host_team[h_act] };
                if abn == "Flash Fire" { def.flash_fire = true; }
                else if abn == "Water Absorb" || abn == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
                let msg = format!("{}'s {} negated {}!", def.name, abn, mv.name);
                push_log(&mut logs, msg.clone(), (110, 235, 255));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (110, 235, 255), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 520);
                continue;
            }
            if eff == 0.0 {
                play_sfx(SfxKind::HitResist, cur_muted);
                let msg = format!("{} used {} — Immune!", atk_name, mv.name);
                push_log(&mut logs, msg.clone(), (180, 185, 200));
                let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, (180, 185, 200), bgm_lbl, cur_muted, Pose::default(), Pose::default(), 0, 500);
                continue;
            }

            let mut extra = String::new();
            let def_helmet = if host_attacks { guest_team[g_act].item == CompItem::RockyHelmet } else { host_team[h_act].item == CompItem::RockyHelmet };
            {
                let def = if host_attacks { &mut guest_team[g_act] } else { &mut host_team[h_act] };
                if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 {
                    if def.ability_is("sturdy") { dmg = def.hp - 1; extra.push_str(" [Sturdy!]"); }
                    else if def.item == CompItem::FocusSash { def.item = CompItem::None; dmg = def.hp - 1; extra.push_str(" [Focus Sash!]"); }
                }
                def.hp = (def.hp - dmg).max(0);
                if def.item == CompItem::AirBalloon && dmg > 0 { def.item = CompItem::None; extra.push_str(" [Balloon!]"); }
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
                    extra.push_str(" [WP +2!]");
                }
            }
            {
                let atk = if host_attacks { &mut host_team[h_act] } else { &mut guest_team[g_act] };
                if mv.drain > 0 && dmg > 0 { let h = (dmg * mv.drain / 100).max(1); atk.hp = (atk.hp + h).min(atk.max_hp); extra.push_str(&format!(" (+{})", h)); }
                else if mv.drain < 0 && dmg > 0 { let rec = (dmg * (-mv.drain) / 100).max(1); atk.hp = (atk.hp - rec).max(0); extra.push_str(&format!(" (-{} rec)", rec)); }
                if atk.item == CompItem::LifeOrb && dmg > 0 && atk.hp > 0 { let lo = (atk.max_hp / 10).max(1); atk.hp = (atk.hp - lo).max(0); }
                if def_helmet && mv.is_physical && dmg > 0 && atk.hp > 0 { let rh = (atk.max_hp / 6).max(1); atk.hp = (atk.hp - rh).max(0); extra.push_str(" [Helmet]"); }
                if nl == "rapid spin" && dmg > 0 {
                    if host_attacks { field.host.clear_hazards(); } else { field.guest.clear_hazards(); }
                    atk.stages[4] = (atk.stages[4] + 1).clamp(-6, 6);
                }
                if nl == "close combat" || nl == "headlong rush" { atk.stages[1] = (atk.stages[1] - 1).clamp(-6, 6); atk.stages[3] = (atk.stages[3] - 1).clamp(-6, 6); }
                else if nl == "draco meteor" || nl == "overheat" || nl == "leaf storm" || nl == "fleur cannon" { atk.stages[2] = (atk.stages[2] - 2).clamp(-6, 6); }
            }

            if local_attacks {
                stats.dmg_dealt += dmg; stats.biggest_hit = stats.biggest_hit.max(dmg);
                if crit { stats.crits += 1; }
                if eff >= 1.9 { stats.super_eff += 1; }
                let opp_hp = if is_host { guest_team[g_act].hp } else { host_team[h_act].hp };
                if opp_hp == 0 { stats.kos += 1; }
            } else {
                stats.dmg_taken += dmg;
            }

            let hit_sfx = if crit { SfxKind::Crit } else if eff >= 1.9 { SfxKind::HitSuper } else if eff <= 0.51 { SfxKind::HitResist } else { SfxKind::HitNormal };
            play_sfx(hit_sfx, cur_muted);

            let eff_s = if eff >= 3.9 { " 4x!" } else if eff >= 1.9 { " 2x!" } else if eff <= 0.51 { " Resisted" } else { "" };
            let msg = format!("{} -> {} -{} HP!{}{}{}", atk_name, mv.name, dmg, if crit { " CRIT!" } else { "" }, eff_s, extra);
            let col = if eff >= 1.9 || crit { (255, 110, 90) } else { type_rgb(&mv.mtype) };
            push_log(&mut logs, msg.clone(), col);

            let shakes: [i32; 3] = if crit || eff >= 3.9 { [-2, 2, 0] } else { [0, 0, 0] };
            let (mt, mi, ot, oi, ms, os) = if is_host { (&host_team, h_act, &guest_team, g_act, field.host, field.guest) } else { (&guest_team, g_act, &host_team, h_act, field.guest, field.host) };
            for (bi, &sdx) in shakes.iter().enumerate() {
                let (p1, p2) = if local_attacks {
                    (Pose::default(), Pose { hide: bi == 0, flash: bi == 1, ..Pose::default() })
                } else {
                    (Pose { hide: bi == 0, flash: bi == 1, ..Pose::default() }, Pose::default())
                };
                pvp_pause(&mut out, &mut gfx, &mut link, mt, mi, ot, oi, ms, os, &title, field, &mut logs, &mut chats, &msg, col, bgm_lbl, cur_muted, p1, p2, sdx, 115);
            }
            if !local_attacks && mt[mi].hp > 0 && mt[mi].hp * 4 <= mt[mi].max_hp {
                play_sfx(SfxKind::LowHp, cur_muted);
            }
        }

        host_team[h_act].protected = false;
        guest_team[g_act].protected = false;
        for h_side in [true, false] {
            let (f, foe) = if h_side { (&mut host_team[h_act], &mut guest_team[g_act]) } else { (&mut guest_team[g_act], &mut host_team[h_act]) };
            if f.hp <= 0 { continue; }
            if f.item == CompItem::Leftovers && f.hp < f.max_hp { f.hp = (f.hp + (f.max_hp / 16).max(1)).min(f.max_hp); }
            if matches!(field.terrain, Terrain::Grassy(_)) && f.is_grounded() && f.hp < f.max_hp { f.hp = (f.hp + (f.max_hp / 16).max(1)).min(f.max_hp); }
            if f.ability_is("speed boost") && f.stages[4] < 6 { f.stages[4] += 1; }
            if f.leech_seeded && foe.hp > 0 { let d = (f.max_hp / 8).max(1); f.hp = (f.hp - d).max(0); foe.hp = (foe.hp + d).min(foe.max_hp); }
            if matches!(field.weather, Weather::Sand(_)) && !f.active_types().iter().any(|t| matches!(t.to_lowercase().as_str(), "rock" | "ground" | "steel")) {
                f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0);
            }
            match f.status {
                Status::Burn | Status::Frostbite => { f.hp = (f.hp - (f.max_hp / 16).max(1)).max(0); }
                Status::Poison(n) => { f.hp = (f.hp - (f.max_hp * n as i32 / 16).max(1)).max(0); f.status = Status::Poison(n.saturating_add(1).min(6)); }
                _ => {}
            }
        }
        field.tick();

        let h_alive = host_team.iter().any(|f| f.hp > 0);
        let g_alive = guest_team.iter().any(|f| f.hp > 0);
        if !h_alive || !g_alive {
            play_sfx(SfxKind::Faint, cur_muted);
            won = if is_host { h_alive && !g_alive } else { g_alive && !h_alive };
            end_reason = if !h_alive && !g_alive { "Double KO — Tiebreaker Loss!".into() }
                else if won { "You knocked out every Pokemon on your rival's squad!".into() }
                else { "Your entire squad fainted!".into() };
            break;
        }

        let need_h = host_team[h_act].hp <= 0;
        let need_g = guest_team[g_act].hp <= 0;
        if need_h || need_g {
            play_sfx(SfxKind::Faint, cur_muted);
            let (need_l, need_r) = if is_host { (need_h, need_g) } else { (need_g, need_h) };
            let Some((l_sw, r_sw)) = (if is_host {
                sync_forced_switch(&mut out, &mut gfx, &mut link, &host_team, h_act, &guest_team, g_act, field.host, field.guest, &title, field, turn, &mut logs, &mut chats, need_l, need_r, track, cur_muted)
            } else {
                sync_forced_switch(&mut out, &mut gfx, &mut link, &guest_team, g_act, &host_team, h_act, field.guest, field.host, &title, field, turn, &mut logs, &mut chats, need_l, need_r, track, cur_muted)
            }) else {
                won = true;
                end_reason = "Opponent disconnected!".into();
                break;
            };
            let (h_sw, g_sw) = if is_host { (l_sw, r_sw) } else { (r_sw, l_sw) };
            if let Some(i) = h_sw {
                h_act = i.min(host_team.len() - 1); gfx.invalidate();
                if let Some(hm) = apply_entry_hazards(&mut host_team[h_act], &mut field.host) { push_log(&mut logs, hm, (255, 120, 100)); }
                if let Some(am) = apply_entry_abilities(&mut host_team[h_act], &mut guest_team[g_act], &mut field) { push_log(&mut logs, am, (110, 235, 255)); }
            }
            if let Some(i) = g_sw {
                g_act = i.min(guest_team.len() - 1); gfx.invalidate();
                if let Some(hm) = apply_entry_hazards(&mut guest_team[g_act], &mut field.guest) { push_log(&mut logs, hm, (255, 120, 100)); }
                if let Some(am) = apply_entry_abilities(&mut guest_team[g_act], &mut host_team[h_act], &mut field) { push_log(&mut logs, am, (110, 235, 255)); }
            }
        }
    }

    let final_muted = bgm.is_muted();
    bgm.stop();
    if won { play_victory_fanfare(final_muted); } else { play_defeat_dirge(final_muted); }
    let (my_n, op_n) = if is_host { (&host_team[h_act].name, &guest_team[g_act].name) } else { (&guest_team[g_act].name, &host_team[h_act].name) };
    show_pvp_celebration(&mut out, won, my_n, op_n, &stats, &link.metrics, &end_reason);
    link.close();
    drop(_guard);
}

fn print_species_warning(skipped: &[String]) {
    if !skipped.is_empty() {
        println!(
            "  {}",
            format!("⚠ Species Clause: removed duplicate Pokemon ({}) — only 1 per species allowed.", skipped.join(", "))
                .bright_yellow()
                .bold()
        );
    }
}

pub fn run_host_mode(team_spec: Option<&str>, lan_only: bool, port_opt: Option<u16>, muted: bool, shiny: bool, bgm_override: Option<BgmTrack>) {
    let (specs, mut skipped) = load_local_specs(team_spec, shiny);
    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.magenta} Preparing your PvP squad...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));
    let (host_team, post_skip) = build_squad_from_specs(&specs, true, shiny);
    pb.finish_and_clear();
    skipped.extend(post_skip);
    print_species_warning(&skipped);
    if host_team.is_empty() { eprintln!("  {}", "Could not load your PvP squad.".red().bold()); return; }

    let roster: Vec<String> = host_team.iter().map(|f| f.name.clone()).collect();
    let seed = rand_seed();
    let wire_team: Vec<Value> = host_team.iter().map(|f| f.to_wire_spec()).collect();

    if lan_only {
        let port = port_opt.unwrap_or(DEFAULT_PORT);
        let Ok(listener) = TcpListener::bind(format!("0.0.0.0:{}", port)) else {
            eprintln!("  {}", format!("Could not bind port {}.", port).red().bold());
            return;
        };
        let _ = listener.set_nonblocking(true);
        let local_ip = detect_local_ip();
        println!("\n  {}", "★  POKEFACT DIRECT LAN PvP LOBBY (HOST)  ★".bright_magenta().bold());
        println!("  {}", "────────────────────────────────────────────────────────────".dimmed());
        println!("  Your Squad  : {}", roster.join(" | ").bright_cyan().bold());
        println!("  Join Command: {}", format!("pokefact --join {}:{}", local_ip, port).bright_yellow().bold());
        if port == DEFAULT_PORT {
            println!("  Short Form  : {}", format!("pokefact --join {}", local_ip).bright_green().bold());
        }
        println!("  Waiting for challenger on local Wi-Fi... (Ctrl+C to cancel)\n");

        let stream = loop {
            match listener.accept() {
                Ok((s, addr)) => {
                    println!("  {}", format!("✦ Challenger connected from {}! Syncing squads...", addr).bright_green().bold());
                    break s;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(80)),
                Err(e) => { eprintln!("  Accept error: {}", e); return; }
            }
        };
        let Some(mut link) = NetLink::from_lan(stream, format!("{}:{}", local_ip, port)) else { return; };
        if !link.send(json!({"type": "hello", "seed": seed, "team": wire_team})) {
            eprintln!("  {}", "Failed to send handshake.".red());
            return;
        }
        let start = Instant::now();
        let opp_specs = loop {
            if start.elapsed() > Duration::from_secs(20) {
                eprintln!("  {}", "Timed out waiting for challenger's squad.".red());
                return;
            }
            if let Some(pkt) = link.poll_packet() {
                if let Some(arr) = pkt["team"].as_array() {
                    break wire_specs_to_custom(arr);
                }
            }
            thread::sleep(Duration::from_millis(30));
        };
        let pb2 = ProgressBar::new_spinner();
        pb2.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Loading challenger's squad & syncing...").unwrap());
        pb2.enable_steady_tick(Duration::from_millis(80));
        let (guest_team, _) = build_squad_from_specs(&opp_specs, false, false);
        let synced = !guest_team.is_empty() && sync_ready_barrier(&mut link, true, seed, &wire_team);
        pb2.finish_and_clear();
        if !synced { eprintln!("  {}", "Could not sync with challenger.".red()); return; }
        run_pvp_session(link, true, seed, host_team, guest_team, muted, bgm_override);
        return;
    }

    let room_code = generate_room_code();
    let mut link = NetLink::from_relay(&room_code, "host");
    println!("\n  {}", "★  POKEFACT WORLDWIDE PvP LOBBY (GLOBAL RELAY)  ★".bright_magenta().bold());
    println!("  {}", "────────────────────────────────────────────────────────────".dimmed());
    println!("  Your Squad  : {}", roster.join(" | ").bright_cyan().bold());
    println!("  Room Code   : {}", room_code.bright_yellow().bold());
    println!("  Join From ANY Network (5G / Wi-Fi / Worldwide):");
    println!("    {}", format!("pokefact --join {}", room_code).bright_green().bold());
    println!("  (Tip: use `pokefact --host --lan` for direct same-Wi-Fi TCP)");
    println!("  Waiting for challenger anywhere on Earth... (Ctrl+C to cancel)\n");

    let opp_specs = loop {
        if let Some(pkt) = link.poll_packet() {
            match pkt["type"].as_str().unwrap_or("") {
                "join" | "hello" => {
                    if let Some(arr) = pkt["team"].as_array() {
                        println!("  {}", "✦ Worldwide challenger joined! Exchanging squads & measuring ping...".bright_green().bold());
                        let _ = link.send(json!({"type": "hello", "seed": seed, "team": wire_team}));
                        break wire_specs_to_custom(arr);
                    }
                }
                "disconnect" => {
                    eprintln!("  {}", "Relay connection lost. Check internet connectivity.".red());
                    return;
                }
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(40));
    };

    let pb2 = ProgressBar::new_spinner();
    pb2.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Loading rival's squad & syncing battle start...").unwrap());
    pb2.enable_steady_tick(Duration::from_millis(80));
    let (guest_team, _) = build_squad_from_specs(&opp_specs, false, false);
    let synced = !guest_team.is_empty() && sync_ready_barrier(&mut link, true, seed, &wire_team);
    pb2.finish_and_clear();
    if !synced { eprintln!("  {}", "Could not sync with rival.".red()); return; }

    run_pvp_session(link, true, seed, host_team, guest_team, muted, bgm_override);
}

pub fn run_join_mode(target: &str, team_spec: Option<&str>, muted: bool, shiny: bool, bgm_override: Option<BgmTrack>) {
    let (specs, mut skipped) = load_local_specs(team_spec, shiny);
    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().template("{spinner:.cyan} Preparing squad & connecting to rival...").unwrap());
    pb.enable_steady_tick(Duration::from_millis(80));
    let (guest_team, post_skip) = build_squad_from_specs(&specs, true, shiny);
    skipped.extend(post_skip);
    if guest_team.is_empty() {
        pb.finish_and_clear();
        eprintln!("  {}", "Could not load your squad.".red().bold());
        return;
    }
    let wire_team: Vec<Value> = guest_team.iter().map(|f| f.to_wire_spec()).collect();

    if looks_like_lan_addr(target) {
        let addr = if target.contains(':') { target.trim().to_string() } else { format!("{}:{}", target.trim(), DEFAULT_PORT) };
        let Ok(stream) = TcpStream::connect(&addr) else {
            pb.finish_and_clear();
            eprintln!("  {}", format!("Could not connect to {}. Check IP/Wi-Fi or use a Global Room Code!", addr).red().bold());
            return;
        };
        let Some(mut link) = NetLink::from_lan(stream, addr) else { pb.finish_and_clear(); return; };
        if !link.send(json!({"type": "hello", "team": wire_team})) {
            pb.finish_and_clear();
            eprintln!("  {}", "Failed to send squad to host.".red());
            return;
        }
        let start = Instant::now();
        let (seed, opp_specs) = loop {
            if start.elapsed() > Duration::from_secs(20) {
                pb.finish_and_clear();
                eprintln!("  {}", "Timed out waiting for host handshake.".red());
                return;
            }
            if let Some(pkt) = link.poll_packet() {
                if let Some(arr) = pkt["team"].as_array() {
                    break (pkt["seed"].as_u64().unwrap_or(1337) as u32, wire_specs_to_custom(arr));
                }
            }
            thread::sleep(Duration::from_millis(30));
        };
        let (host_team, _) = build_squad_from_specs(&opp_specs, false, false);
        let synced = !host_team.is_empty() && sync_ready_barrier(&mut link, false, seed, &wire_team);
        pb.finish_and_clear();
        print_species_warning(&skipped);
        if !synced { eprintln!("  {}", "Could not sync with host.".red()); return; }
        run_pvp_session(link, false, seed, host_team, guest_team, muted, bgm_override);
        return;
    }

    let room_code = target.trim().to_uppercase();
    let mut link = NetLink::from_relay(&room_code, "guest");
    let start = Instant::now();
    let mut last_join = Instant::now() - Duration::from_secs(10);

    let (seed, opp_specs) = loop {
        if start.elapsed() > Duration::from_secs(35) {
            pb.finish_and_clear();
            eprintln!("  {}", format!("Timed out joining Room '{}'. Verify the host is open!", room_code).red().bold());
            return;
        }
        if last_join.elapsed() >= Duration::from_millis(2500) {
            last_join = Instant::now();
            let _ = link.send(json!({"type": "join", "team": wire_team}));
        }
        if let Some(pkt) = link.poll_packet() {
            if pkt["type"].as_str() == Some("hello") {
                if let Some(arr) = pkt["team"].as_array() {
                    break (pkt["seed"].as_u64().unwrap_or(1337) as u32, wire_specs_to_custom(arr));
                }
            } else if pkt["type"].as_str() == Some("disconnect") {
                pb.finish_and_clear();
                eprintln!("  {}", "Global relay connection failed.".red());
                return;
            }
        }
        thread::sleep(Duration::from_millis(40));
    };

    let (host_team, _) = build_squad_from_specs(&opp_specs, false, false);
    let synced = !host_team.is_empty() && sync_ready_barrier(&mut link, false, seed, &wire_team);
    pb.finish_and_clear();
    print_species_warning(&skipped);
    if !synced { eprintln!("  {}", "Could not sync with host.".red()); return; }

    run_pvp_session(link, false, seed, host_team, guest_team, muted, bgm_override);
}
