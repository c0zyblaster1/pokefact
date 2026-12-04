#![recursion_limit = "256"]

mod audio;
mod battle;
mod graphics;
mod modes;
mod showcase;
mod vs;

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use colored::*;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use image::GenericImageView;
use indicatif::{ProgressBar, ProgressStyle};
use regex::Regex;
#[cfg(not(target_os = "android"))]
use rodio::{Decoder, OutputStream, Sink};
use serde_json::Value;

pub type Rgb = (u8, u8, u8);

#[derive(Clone, Copy)]
pub struct Theme { pub primary: Rgb, pub secondary: Rgb }

static USE_PAGER: AtomicBool = AtomicBool::new(true);
static EXPLICIT_SHINY: AtomicBool = AtomicBool::new(false);

pub fn type_rgb(t: &str) -> Rgb {
    match t.to_lowercase().as_str() {
        "normal" => (180,180,155), "fire" => (255,105,50), "water" => (70,155,255),
        "electric" => (255,215,45), "grass" => (95,210,95), "ice" => (120,230,245),
        "fighting" => (220,70,60), "poison" => (185,80,225), "ground" => (225,185,105),
        "flying" => (155,170,255), "psychic" => (255,95,155), "bug" => (165,195,45),
        "rock" => (195,170,90), "ghost" => (145,105,235), "dragon" => (125,90,255),
        "dark" => (135,110,95), "steel" => (180,195,215), "fairy" => (255,150,205),
        _ => (110,220,255),
    }
}

pub fn theme_for_types(types: &[String]) -> Theme {
    let p = types.first().map(|t| type_rgb(t)).unwrap_or((110, 220, 255));
    let s = types.get(1).map(|t| type_rgb(t)).unwrap_or((p.0.saturating_add(45), p.1.saturating_add(45), p.2.saturating_add(45)));
    Theme { primary: p, secondary: s }
}

pub fn term_dims() -> (usize, usize) {
    crossterm::terminal::size()
        .map(|(w, h)| ((w as usize).max(36), (h as usize).max(14)))
        .or_else(|_| {
            terminal_size::terminal_size()
                .map(|(terminal_size::Width(w), terminal_size::Height(h))| ((w as usize).max(36), (h as usize).max(14)))
                .ok_or(())
        })
        .unwrap_or((112, 32))
}

pub fn term_width() -> usize { term_dims().0 }

pub fn pad_right(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width { s.chars().take(width).collect() } else { format!("{}{}", s, " ".repeat(width - len)) }
}

pub fn pad_left(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width { s.chars().take(width).collect() } else { format!("{}{}", " ".repeat(width - len), s) }
}

pub fn center_str(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width { return s.chars().take(width).collect(); }
    let left = (width - len) / 2;
    format!("{}{}{}", " ".repeat(left), s, " ".repeat(width - len - left))
}

pub fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(12);
    let (mut lines, mut current) = (Vec::new(), String::new());
    for word in text.split_whitespace() {
        if current.is_empty() { current.push_str(word); }
        else if current.chars().count() + 1 + word.chars().count() <= max_width { current.push(' '); current.push_str(word); }
        else { lines.push(current); current = word.to_string(); }
    }
    if !current.is_empty() { lines.push(current); }
    if lines.is_empty() { lines.push(String::new()); }
    lines
}

fn title_case_slug(s: &str) -> String {
    s.split(['-', ' ', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| w.capitalize())
        .collect::<Vec<_>>()
        .join(" ")
}

fn version_group_rank(vg: &str) -> u32 {
    match vg {
        "red-blue" => 1, "yellow" => 2, "gold-silver" => 3, "crystal" => 4,
        "ruby-sapphire" => 5, "emerald" => 6, "firered-leafgreen" => 7,
        "diamond-pearl" => 8, "platinum" => 9, "heartgold-soulsilver" => 10,
        "black-white" => 11, "black-2-white-2" => 12, "x-y" => 13,
        "omega-ruby-alpha-sapphire" => 14, "sun-moon" => 15, "ultra-sun-ultra-moon" => 16,
        "lets-go-pikachu-lets-go-eevee" => 17, "sword-shield" => 18,
        "the-isle-of-armor" => 19, "the-crown-tundra" => 20,
        "brilliant-diamond-and-shining-pearl" => 21, "legends-arceus" => 22,
        "scarlet-violet" => 23, "the-teal-mask" => 24, "the-indigo-disk" => 25,
        "legends-za" => 26, _ => 5,
    }
}

fn version_group_label(vg: &str) -> String {
    match vg {
        "red-blue" => "Red / Blue".into(),
        "yellow" => "Yellow".into(),
        "gold-silver" => "Gold / Silver".into(),
        "crystal" => "Crystal".into(),
        "ruby-sapphire" => "Ruby / Sapphire".into(),
        "emerald" => "Emerald".into(),
        "firered-leafgreen" => "FireRed / LeafGreen".into(),
        "diamond-pearl" => "Diamond / Pearl".into(),
        "platinum" => "Platinum".into(),
        "heartgold-soulsilver" => "HeartGold / SoulSilver".into(),
        "black-white" => "Black / White".into(),
        "black-2-white-2" => "Black 2 / White 2".into(),
        "x-y" => "X / Y".into(),
        "omega-ruby-alpha-sapphire" => "OR / AS".into(),
        "sun-moon" => "Sun / Moon".into(),
        "ultra-sun-ultra-moon" => "Ultra Sun / Ultra Moon".into(),
        "lets-go-pikachu-lets-go-eevee" => "Let's Go".into(),
        "sword-shield" => "Sword / Shield".into(),
        "the-isle-of-armor" => "Isle of Armor".into(),
        "the-crown-tundra" => "Crown Tundra".into(),
        "brilliant-diamond-and-shining-pearl" => "BD / SP".into(),
        "legends-arceus" => "Legends: Arceus".into(),
        "scarlet-violet" => "Scarlet / Violet".into(),
        "the-teal-mask" => "The Teal Mask".into(),
        "the-indigo-disk" => "The Indigo Disk".into(),
        "legends-za" => "Legends: Z-A".into(),
        other => title_case_slug(other),
    }
}

struct PagerGuard { used_stty: bool, alt_screen: bool }

impl PagerGuard {
    fn enter(alt_screen: bool) -> Self {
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
        if alt_screen {
            let _ = write!(out, "\x1b[?1049h\x1b[?25l\x1b[2J");
            let _ = execute!(out, EnableMouseCapture);
        } else {
            let _ = write!(out, "\x1b[?25l");
        }
        let _ = out.flush();
        Self { used_stty, alt_screen }
    }
}

impl Drop for PagerGuard {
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
        if self.alt_screen {
            let _ = execute!(out, DisableMouseCapture);
            let _ = write!(out, "\x1b[?25h\x1b[?1049l");
        } else {
            let _ = write!(out, "\x1b[?25h");
        }
        let _ = out.flush();
    }
}

pub fn run_top_pager(lines: &[String], title: &str, accent: Rgb) {
    let (_, init_th) = term_dims();
    if !USE_PAGER.load(Ordering::Relaxed) || !io::stdout().is_terminal() || lines.len() + 2 <= init_th {
        for l in lines { println!("{}", l); }
        return;
    }

    let mut dump_on_exit = false;
    {
        let _guard = PagerGuard::enter(true);
        let mut out = io::stdout();
        let mut scroll: usize = 0;
        let mut need_draw = true;

        loop {
            let (tw, th) = term_dims();
            let view_h = th.saturating_sub(1).max(1);
            let max_scroll = lines.len().saturating_sub(view_h);
            if scroll > max_scroll { scroll = max_scroll; }

            if need_draw {
                let mut buf = String::with_capacity(16384);
                buf.push_str("\x1b[?2026h\x1b[H");
                for row in 0..view_h {
                    if let Some(line) = lines.get(scroll + row) { buf.push_str(line); }
                    buf.push_str("\x1b[0m\x1b[K\r\n");
                }
                let end_line = (scroll + view_h).min(lines.len());
                let status = if tw >= 92 {
                    format!(
                        " {} | Lines {}-{} / {} | [↑/↓/Scroll] Move  [PgUp/PgDn/Space] Page  [Home/End]  [D] Dump  [Q] Quit ",
                        title, scroll + 1, end_line, lines.len()
                    )
                } else if tw >= 52 {
                    format!(" {}-{} / {} | [W/S] Scroll [SPC] Page [D] Dump [Q] Quit ", scroll + 1, end_line, lines.len())
                } else {
                    format!(" {}-{}/{} [W/S][D][Q] ", scroll + 1, end_line, lines.len())
                };
                let bar = pad_right(&status, tw)
                    .truecolor(14, 18, 26)
                    .on_truecolor(accent.0, accent.1, accent.2)
                    .bold()
                    .to_string();
                buf.push_str(&bar);
                buf.push_str("\x1b[0m\x1b[K\x1b[?2026l");
                let _ = out.write_all(buf.as_bytes());
                let _ = out.flush();
                need_draw = false;
            }

            if event::poll(Duration::from_millis(50)).unwrap_or(false) {
                if let Ok(ev) = event::read() {
                    match ev {
                        Event::Key(k) if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                            if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                                || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                            { break; }
                            match k.code {
                                KeyCode::Char('d') | KeyCode::Char('D') => { dump_on_exit = true; break; }
                                KeyCode::Down | KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Char('j') | KeyCode::Char('J') => {
                                    scroll = (scroll + 1).min(max_scroll); need_draw = true;
                                }
                                KeyCode::Up | KeyCode::Char('w') | KeyCode::Char('W') | KeyCode::Char('k') | KeyCode::Char('K') => {
                                    scroll = scroll.saturating_sub(1); need_draw = true;
                                }
                                KeyCode::PageDown | KeyCode::Char(' ') => {
                                    scroll = (scroll + view_h.saturating_sub(2).max(1)).min(max_scroll); need_draw = true;
                                }
                                KeyCode::PageUp | KeyCode::Char('b') | KeyCode::Char('B') => {
                                    scroll = scroll.saturating_sub(view_h.saturating_sub(2).max(1)); need_draw = true;
                                }
                                KeyCode::Home | KeyCode::Char('g') => { scroll = 0; need_draw = true; }
                                KeyCode::End | KeyCode::Char('G') => { scroll = max_scroll; need_draw = true; }
                                _ => {}
                            }
                        }
                        Event::Mouse(m) => match m.kind {
                            MouseEventKind::ScrollDown => { scroll = (scroll + 3).min(max_scroll); need_draw = true; }
                            MouseEventKind::ScrollUp => { scroll = scroll.saturating_sub(3); need_draw = true; }
                            _ => {}
                        },
                        Event::Resize(_, _) => { need_draw = true; }
                        _ => {}
                    }
                }
            }
        }
    }

    if dump_on_exit {
        for l in lines { println!("{}", l); }
    }
}

fn wait_details_prompt(margin: &str, accent: Rgb) -> bool {
    if !USE_PAGER.load(Ordering::Relaxed) || !io::stdout().is_terminal() { return true; }
    let mut out = io::stdout();
    let prompt = format!(
        "{}{}",
        margin,
        "Press [SPACE/ENTER] to browse Attacks & Official Lore, or [Q] to stay here... "
            .truecolor(accent.0, accent.1, accent.2)
            .bold()
    );
    let _ = write!(out, "{}", prompt);
    let _ = out.flush();

    let open_more = {
        let _guard = PagerGuard::enter(false);
        loop {
            if event::poll(Duration::from_millis(50)).unwrap_or(false) {
                if let Ok(Event::Key(k)) = event::read() {
                    if k.kind == KeyEventKind::Press {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        { break false; }
                        if matches!(k.code, KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Down | KeyCode::Char('s') | KeyCode::Char('S')) {
                            break true;
                        }
                    }
                }
            }
        }
    };
    let _ = write!(out, "\r\x1b[K");
    let _ = out.flush();
    open_more
}

pub fn normalize_form_query(raw: &str) -> String {
    let cleaned = raw.trim().to_lowercase().replace(['_', ' '], "-");
    let parts: Vec<&str> = cleaned.split('-').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() { return String::new(); }
    if parts.len() == 1 { return parts[0].to_string(); }

    let joined = parts.join("-");
    match joined.as_str() {
        "ash-greninja" | "greninja-ash" => return "greninja-battle-bond".into(),
        "dusk-mane-necrozma" | "necrozma-dusk-mane" | "necrozma-duskmane" => return "necrozma-dusk".into(),
        "dawn-wings-necrozma" | "necrozma-dawn-wings" | "necrozma-dawnwings" => return "necrozma-dawn".into(),
        "ultra-necrozma" => return "necrozma-ultra".into(),
        "ice-rider-calyrex" | "calyrex-ice-rider" => return "calyrex-ice".into(),
        "shadow-rider-calyrex" | "calyrex-shadow-rider" => return "calyrex-shadow".into(),
        "black-kyurem" => return "kyurem-black".into(),
        "white-kyurem" => return "kyurem-white".into(),
        "eternamax-eternatus" => return "eternatus-eternamax".into(),
        "rapid-strike-urshifu" => return "urshifu-rapid-strike".into(),
        "single-strike-urshifu" => return "urshifu-single-strike".into(),
        "gmax-rapid-strike-urshifu" | "urshifu-gmax-rapid" => return "urshifu-rapid-strike-gmax".into(),
        "gmax-single-strike-urshifu" | "urshifu-gmax" => return "urshifu-single-strike-gmax".into(),
        _ => {}
    }

    match parts[0] {
        "mega" => {
            if parts.len() >= 3 && matches!(*parts.last().unwrap(), "x" | "y") {
                let xy = *parts.last().unwrap();
                let base = parts[1..parts.len() - 1].join("-");
                return format!("{}-mega-{}", base, xy);
            }
            return format!("{}-mega", parts[1..].join("-"));
        }
        "gmax" | "gigantamax" => return format!("{}-gmax", parts[1..].join("-")),
        "alola" | "alolan" => return format!("{}-alola", parts[1..].join("-")),
        "galar" | "galarian" => return format!("{}-galar", parts[1..].join("-")),
        "hisui" | "hisuian" => return format!("{}-hisui", parts[1..].join("-")),
        "paldea" | "paldean" => return format!("{}-paldea", parts[1..].join("-")),
        "primal" => return format!("{}-primal", parts[1..].join("-")),
        "origin" => return format!("{}-origin", parts[1..].join("-")),
        "crowned" => return format!("{}-crowned", parts[1..].join("-")),
        "therian" => return format!("{}-therian", parts[1..].join("-")),
        _ => {}
    }

    if let Some(rest) = joined.strip_suffix("-megax") { return format!("{}-mega-x", rest); }
    if let Some(rest) = joined.strip_suffix("-megay") { return format!("{}-mega-y", rest); }
    if let Some(rest) = joined.strip_suffix("-gigantamax") { return format!("{}-gmax", rest); }
    if let Some(rest) = joined.strip_suffix("-alolan") { return format!("{}-alola", rest); }
    if let Some(rest) = joined.strip_suffix("-galarian") { return format!("{}-galar", rest); }
    if let Some(rest) = joined.strip_suffix("-hisuian") { return format!("{}-hisui", rest); }
    if let Some(rest) = joined.strip_suffix("-paldean") { return format!("{}-paldea", rest); }

    joined
}

pub fn showdown_slug(raw_slug: &str) -> String {
    let s = raw_slug.trim().to_lowercase();
    match s.as_str() {
        "necrozma-dusk" => return "necrozma-duskmane".into(),
        "necrozma-dawn" => return "necrozma-dawnwings".into(),
        "greninja-battle-bond" => return "greninja-ash".into(),
        "urshifu-rapid-strike-gmax" => return "urshifu-rapidstrikegmax".into(),
        "urshifu-single-strike-gmax" => return "urshifu-gmax".into(),
        "urshifu-rapid-strike" => return "urshifu-rapidstrike".into(),
        "urshifu-single-strike" => return "urshifu".into(),
        "ho-oh" => return "hooh".into(),
        "porygon-z" => return "porygonz".into(),
        "jangmo-o" => return "jangmoo".into(),
        "hakamo-o" => return "hakamoo".into(),
        "kommo-o" => return "kommoo".into(),
        "mr-mime" => return "mrmime".into(),
        "mr-mime-galar" => return "mrmime-galar".into(),
        "mr-rime" => return "mrrime".into(),
        "mime-jr" => return "mimejr".into(),
        "type-null" => return "typenull".into(),
        "giratina-altered" => return "giratina".into(),
        "deoxys-normal" => return "deoxys".into(),
        "aegislash-shield" => return "aegislash".into(),
        "mimikyu-disguised" => return "mimikyu".into(),
        _ => {}
    }
    if let Some(base) = s.strip_suffix("-mega-x") {
        let b: String = base.chars().filter(|c| c.is_alphanumeric()).collect();
        return format!("{}-megax", b);
    }
    if let Some(base) = s.strip_suffix("-mega-y") {
        let b: String = base.chars().filter(|c| c.is_alphanumeric()).collect();
        return format!("{}-megay", b);
    }
    for suf in [
        "-gmax", "-mega", "-alola", "-galar", "-hisui", "-paldea", "-primal", "-origin",
        "-crowned", "-therian", "-black", "-white", "-ultra", "-ice", "-shadow", "-eternamax",
        "-attack", "-defense", "-speed", "-blade", "-stellar", "-heat", "-wash", "-frost",
        "-fan", "-mow", "-sky", "-midnight", "-dusk", "-school", "-hero", "-unbound",
        "-complete", "-10", "-resolute", "-pirouette",
    ] {
        if let Some(base) = s.strip_suffix(suf) {
            let b: String = base.chars().filter(|c| c.is_alphanumeric()).collect();
            return format!("{}{}", b, suf);
        }
    }
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

pub fn gmax_signature_move(raw_slug: &str, primary_type: &str) -> Option<(&'static str, &'static str, i32)> {
    if !raw_slug.ends_with("-gmax") { return None; }
    let res = match raw_slug {
        "charizard-gmax" => ("G-Max Wildfire", "Fire", 160),
        "venusaur-gmax" => ("G-Max Vine Lash", "Grass", 150),
        "blastoise-gmax" => ("G-Max Cannonade", "Water", 150),
        "gengar-gmax" => ("G-Max Terror", "Ghost", 150),
        "pikachu-gmax" => ("G-Max Volt Crash", "Electric", 150),
        "eevee-gmax" => ("G-Max Cuddle", "Normal", 150),
        "meowth-gmax" => ("G-Max Gold Rush", "Normal", 150),
        "machamp-gmax" => ("G-Max Chi Strike", "Fighting", 150),
        "snorlax-gmax" => ("G-Max Replenish", "Normal", 150),
        "lapras-gmax" => ("G-Max Resonance", "Ice", 145),
        "corviknight-gmax" => ("G-Max Wind Rage", "Flying", 150),
        "duraludon-gmax" => ("G-Max Depletion", "Dragon", 150),
        "cinderace-gmax" => ("G-Max Fireball", "Fire", 160),
        "intellion-gmax" | "inteleon-gmax" => ("G-Max Hydrosnipe", "Water", 160),
        "rillaboom-gmax" => ("G-Max Drum Solo", "Grass", 160),
        "urshifu-single-strike-gmax" => ("G-Max One Blow", "Dark", 160),
        "urshifu-rapid-strike-gmax" => ("G-Max Rapid Flow", "Water", 160),
        "melmetal-gmax" => ("G-Max Meltdown", "Steel", 155),
        "grimmsnarl-gmax" => ("G-Max Snooze", "Dark", 150),
        "hatterene-gmax" => ("G-Max Smite", "Fairy", 150),
        "toxtricity-amped-gmax" | "toxtricity-low-key-gmax" => ("G-Max Stun Shock", "Electric", 150),
        "centiskorch-gmax" => ("G-Max Centiferno", "Fire", 150),
        "copperajah-gmax" => ("G-Max Steelsurge", "Steel", 150),
        _ => match primary_type.to_lowercase().as_str() {
            "fire" => ("Max Flare", "Fire", 140), "water" => ("Max Geyser", "Water", 140),
            "grass" => ("Max Overgrowth", "Grass", 140), "electric" => ("Max Lightning", "Electric", 140),
            "dragon" => ("Max Wyrmwind", "Dragon", 140), "ghost" => ("Max Phantasm", "Ghost", 140),
            "dark" => ("Max Darkness", "Dark", 140), "steel" => ("Max Steelspike", "Steel", 140),
            "fairy" => ("Max Starfall", "Fairy", 140), "fighting" => ("Max Knuckle", "Fighting", 130),
            "psychic" => ("Max Mindstorm", "Psychic", 140), "ground" => ("Max Quake", "Ground", 140),
            "rock" => ("Max Rockfall", "Rock", 140), "ice" => ("Max Hailstorm", "Ice", 140),
            "flying" => ("Max Airstream", "Flying", 140), "poison" => ("Max Ooze", "Poison", 130),
            "bug" => ("Max Flutterby", "Bug", 140), _ => ("Max Strike", "Normal", 140),
        },
    };
    Some(res)
}

fn cache_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_cache.json"); d }
fn names_cache_path() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_names.json"); d }
fn cries_dir() -> PathBuf { let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")); d.push(".pokefact_cries"); let _ = fs::create_dir_all(&d); d }

fn load_cache(query: &str) -> Option<Value> {
    serde_json::from_str::<Value>(&fs::read_to_string(cache_path()).ok()?).ok()?.get(query).cloned()
}

fn save_cache(query: &str, data: &Value) {
    let path = cache_path();
    let mut cache = fs::read_to_string(&path).ok().and_then(|c| serde_json::from_str::<Value>(&c).ok()).unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = cache.as_object_mut() { obj.insert(query.to_string(), data.clone()); }
    let _ = fs::write(path, serde_json::to_string(&cache).unwrap_or_default());
}

fn http_get_json(url: &str) -> Option<Value> {
    for _ in 0..2 {
        if let Ok(r) = ureq::get(url).set("User-Agent", "pokefact/1.0").call() {
            if let Ok(j) = r.into_json::<Value>() { return Some(j); }
        }
    }
    None
}

pub fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    if url.is_empty() { return None; }
    for _ in 0..2 {
        if let Ok(resp) = ureq::get(url).set("User-Agent", "pokefact/1.0").call() {
            let mut bytes = Vec::new();
            if resp.into_reader().read_to_end(&mut bytes).is_ok() && !bytes.is_empty() { return Some(bytes); }
        }
    }
    None
}

pub fn spawn_play_cry(id: i64, name: String, cry_url: String) -> Option<thread::JoinHandle<()>> {
    Some(thread::spawn(move || {
        let slug = showdown_slug(&name);
        let (mp3, ogg) = (cries_dir().join(format!("{}.mp3", id)), cries_dir().join(format!("{}.ogg", id)));
        let audio_file = if mp3.exists() { Some(mp3) }
            else if let Some(b) = fetch_bytes(&format!("https://play.pokemonshowdown.com/audio/cries/{}.mp3", slug)) { let _ = fs::write(&mp3, &b); Some(mp3) }
            else if !cry_url.is_empty() && ogg.exists() { Some(ogg) }
            else if !cry_url.is_empty() { fetch_bytes(&cry_url).map(|b| { let _ = fs::write(&ogg, &b); ogg }) }
            else { None };
        let Some(path) = audio_file else { return; };

        #[cfg(target_os = "android")]
        {
            use std::process::{Command, Stdio};
            let p = path.to_string_lossy().to_string();
            let players: &[(&str, &[&str])] = &[
                ("play-audio", &[&p]),
                ("mpv", &["--no-video", "--really-quiet", &p]),
                ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet", &p]),
                ("termux-media-player", &["play", &p]),
            ];
            for (bin, args) in players {
                if let Ok(st) = Command::new(bin).args(*args).stdout(Stdio::null()).stderr(Stdio::null()).status() { if st.success() { return; } }
            }
        }
        #[cfg(not(target_os = "android"))]
        if let Ok(bytes) = fs::read(&path) {
            let Ok((_stream, handle)) = OutputStream::try_default() else { return; };
            let Ok(sink) = Sink::try_new(&handle) else { return; };
            let Ok(source) = Decoder::new(std::io::Cursor::new(bytes)) else { return; };
            sink.set_volume(1.0);
            sink.append(source);
            sink.sleep_until_end();
        }
    }))
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (m, n) = (ac.len(), bc.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in 0..=m { dp[i][0] = i; }
    for j in 0..=n { dp[0][j] = j; }
    for i in 1..=m {
        for j in 1..=n {
            dp[i][j] = (dp[i - 1][j] + 1).min(dp[i][j - 1] + 1).min(dp[i - 1][j - 1] + usize::from(ac[i - 1] != bc[j - 1]));
        }
    }
    dp[m][n]
}

pub fn fuzzy_match(guess: &str, target: &str) -> (usize, f32) {
    let norm = |s: &str| -> String { s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect() };
    let (g, t) = (norm(guess), norm(target));
    if g.is_empty() || t.is_empty() { return (t.len(), 0.0); }
    let dist = levenshtein(&g, &t);
    (dist, (1.0 - (dist as f32 / g.len().max(t.len()) as f32)).max(0.0))
}

fn autocorrect_name(query: &str) -> Option<String> {
    if query.chars().all(|c| c.is_ascii_digit()) { return None; }
    let path = names_cache_path();
    let names: Vec<String> = if let Ok(c) = fs::read_to_string(&path) {
        serde_json::from_str(&c).unwrap_or_default()
    } else {
        let json = http_get_json("https://pokeapi.co/api/v2/pokemon?limit=1400")?;
        let list: Vec<String> = json["results"].as_array()?.iter().filter_map(|r| r["name"].as_str().map(String::from)).collect();
        let _ = fs::write(path, serde_json::to_string(&list).unwrap_or_default());
        list
    };
    let mut best: Option<(String, f32)> = None;
    for candidate in names {
        let (dist, sim) = fuzzy_match(query, &candidate);
        if sim >= 0.68 && dist <= 3 && best.as_ref().map(|(_, s)| sim > *s).unwrap_or(true) { best = Some((candidate, sim)); }
    }
    best.map(|(n, _)| n)
}

pub fn defensive_multipliers(types: &[String]) -> HashMap<&'static str, f32> {
    let all = ["Normal","Fire","Water","Electric","Grass","Ice","Fighting","Poison","Ground","Flying","Psychic","Bug","Rock","Ghost","Dragon","Dark","Steel","Fairy"];
    let mut mults: HashMap<&str, f32> = all.iter().map(|&t| (t, 1.0)).collect();
    for def_t in types {
        let (weak, resist, immune): (&[&str], &[&str], &[&str]) = match def_t.to_lowercase().as_str() {
            "normal" => (&["Fighting"], &[], &["Ghost"]),
            "fire" => (&["Water","Ground","Rock"], &["Fire","Grass","Ice","Bug","Steel","Fairy"], &[]),
            "water" => (&["Electric","Grass"], &["Fire","Water","Ice","Steel"], &[]),
            "electric" => (&["Ground"], &["Electric","Flying","Steel"], &[]),
            "grass" => (&["Fire","Ice","Poison","Flying","Bug"], &["Water","Electric","Grass","Ground"], &[]),
            "ice" => (&["Fire","Fighting","Rock","Steel"], &["Ice"], &[]),
            "fighting" => (&["Flying","Psychic","Fairy"], &["Bug","Rock","Dark"], &[]),
            "poison" => (&["Ground","Psychic"], &["Grass","Fighting","Poison","Bug","Fairy"], &[]),
            "ground" => (&["Water","Grass","Ice"], &["Poison","Rock"], &["Electric"]),
            "flying" => (&["Electric","Ice","Rock"], &["Grass","Fighting","Bug"], &["Ground"]),
            "psychic" => (&["Bug","Ghost","Dark"], &["Fighting","Psychic"], &[]),
            "bug" => (&["Fire","Flying","Rock"], &["Grass","Fighting","Ground"], &[]),
            "rock" => (&["Water","Grass","Fighting","Ground","Steel"], &["Normal","Fire","Poison","Flying"], &[]),
            "ghost" => (&["Ghost","Dark"], &["Poison","Bug"], &["Normal","Fighting"]),
            "dragon" => (&["Ice","Dragon","Fairy"], &["Fire","Water","Electric","Grass"], &[]),
            "dark" => (&["Fighting","Bug","Fairy"], &["Ghost","Dark"], &["Psychic"]),
            "steel" => (&["Fire","Fighting","Ground"], &["Normal","Grass","Ice","Flying","Psychic","Bug","Rock","Dragon","Steel","Fairy"], &["Poison"]),
            "fairy" => (&["Poison","Steel"], &["Fighting","Bug","Dark"], &["Dragon"]),
            _ => (&[], &[], &[]),
        };
        for &w in weak { *mults.entry(w).or_insert(1.0) *= 2.0; }
        for &r in resist { *mults.entry(r).or_insert(1.0) *= 0.5; }
        for &i in immune { *mults.entry(i).or_insert(1.0) *= 0.0; }
    }
    mults
}

pub fn type_matchups(types: &[String]) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let all = ["Normal","Fire","Water","Electric","Grass","Ice","Fighting","Poison","Ground","Flying","Psychic","Bug","Rock","Ghost","Dragon","Dark","Steel","Fairy"];
    let mults = defensive_multipliers(types);
    let (mut x4, mut x2, mut h, mut q, mut imm) = (vec![], vec![], vec![], vec![], vec![]);
    for &t in &all {
        let m = mults[t];
        if m >= 3.9 { x4.push(t.into()); } else if m >= 1.9 { x2.push(t.into()); }
        else if m == 0.0 { imm.push(t.into()); } else if m <= 0.26 { q.push(t.into()); } else if m <= 0.51 { h.push(t.into()); }
    }
    (x4, x2, h, q, imm)
}

fn ability_adjusted_matchups(types: &[String], abilities: &[String]) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let all = ["Normal","Fire","Water","Electric","Grass","Ice","Fighting","Poison","Ground","Flying","Psychic","Bug","Rock","Ghost","Dragon","Dark","Steel","Fairy"];
    let mut mults = defensive_multipliers(types);
    let mut imm_notes: HashMap<&'static str, &'static str> = HashMap::new();
    let mut cond_notes: Vec<String> = Vec::new();
    let sole_ability = abilities.len() == 1;

    for raw_ab in abilities {
        let clean = raw_ab.replace(" (Hidden)", "").trim().to_lowercase();
        match clean.as_str() {
            "levitate" => {
                if sole_ability { mults.insert("Ground", 0.0); imm_notes.insert("Ground", "Levitate"); }
                else { cond_notes.push("Levitate: Ground 0x".into()); }
            }
            "earth eater" => {
                if sole_ability { mults.insert("Ground", 0.0); imm_notes.insert("Ground", "Earth Eater"); }
                else { cond_notes.push("Earth Eater: Ground 0x".into()); }
            }
            "wonder guard" => {
                if sole_ability {
                    for &t in &all { if mults[t] < 1.9 { mults.insert(t, 0.0); } }
                    cond_notes.push("Wonder Guard: Immune to all non-Super-Effective hits".into());
                } else { cond_notes.push("Wonder Guard: Only Super-Effective hits land".into()); }
            }
            "flash fire" => {
                if sole_ability { mults.insert("Fire", 0.0); imm_notes.insert("Fire", "Flash Fire"); }
                else { cond_notes.push("Flash Fire: Fire 0x".into()); }
            }
            "well-baked body" => {
                if sole_ability { mults.insert("Fire", 0.0); imm_notes.insert("Fire", "Well-Baked Body"); }
                else { cond_notes.push("Well-Baked Body: Fire 0x".into()); }
            }
            "water absorb" | "storm drain" => {
                if sole_ability { mults.insert("Water", 0.0); imm_notes.insert("Water", if clean == "storm drain" { "Storm Drain" } else { "Water Absorb" }); }
                else { cond_notes.push(format!("{}: Water 0x", title_case_slug(&clean))); }
            }
            "volt absorb" | "lightning rod" | "motor drive" => {
                if sole_ability { mults.insert("Electric", 0.0); imm_notes.insert("Electric", "Electric Immunity"); }
                else { cond_notes.push(format!("{}: Electric 0x", title_case_slug(&clean))); }
            }
            "sap sipper" => {
                if sole_ability { mults.insert("Grass", 0.0); imm_notes.insert("Grass", "Sap Sipper"); }
                else { cond_notes.push("Sap Sipper: Grass 0x".into()); }
            }
            "dry skin" => {
                if sole_ability {
                    mults.insert("Water", 0.0); imm_notes.insert("Water", "Dry Skin");
                    *mults.entry("Fire").or_insert(1.0) *= 1.25;
                    cond_notes.push("Dry Skin: Water 0x, Fire 1.25x".into());
                } else { cond_notes.push("Dry Skin: Water 0x, Fire 1.25x".into()); }
            }
            "thick fat" => {
                if sole_ability { *mults.entry("Fire").or_insert(1.0) *= 0.5; *mults.entry("Ice").or_insert(1.0) *= 0.5; }
                cond_notes.push("Thick Fat: Fire/Ice 0.5x".into());
            }
            "heatproof" | "water bubble" => {
                if sole_ability { *mults.entry("Fire").or_insert(1.0) *= 0.5; }
                cond_notes.push(format!("{}: Fire 0.5x", title_case_slug(&clean)));
            }
            "purifying salt" => {
                if sole_ability { *mults.entry("Ghost").or_insert(1.0) *= 0.5; }
                cond_notes.push("Purifying Salt: Ghost 0.5x + Status Immune".into());
            }
            "fluffy" => {
                if sole_ability { *mults.entry("Fire").or_insert(1.0) *= 2.0; }
                cond_notes.push("Fluffy: Contact 0.5x, Fire 2x".into());
            }
            "filter" | "solid rock" | "prism armor" => {
                cond_notes.push(format!("{}: Super-Effective 0.75x", title_case_slug(&clean)));
            }
            "multiscale" | "shadow shield" => {
                cond_notes.push(format!("{}: 0.5x dmg at Full HP", title_case_slug(&clean)));
            }
            "desolate land" => {
                if sole_ability { mults.insert("Water", 0.0); imm_notes.insert("Water", "Desolate Land"); }
                else { cond_notes.push("Desolate Land: Water 0x".into()); }
            }
            "primordial sea" => {
                if sole_ability { mults.insert("Fire", 0.0); imm_notes.insert("Fire", "Primordial Sea"); }
                else { cond_notes.push("Primordial Sea: Fire 0x".into()); }
            }
            "delta stream" => {
                cond_notes.push("Delta Stream: Removes Flying Weaknesses".into());
            }
            _ => {}
        }
    }

    let (mut x4, mut x2, mut h, mut q, mut imm) = (vec![], vec![], vec![], vec![], vec![]);
    let is_wg = sole_ability && abilities.iter().any(|a| a.to_lowercase().contains("wonder guard"));
    for &t in &all {
        let m = mults[t];
        if m >= 3.9 { x4.push(t.into()); }
        else if m >= 1.9 { x2.push(t.into()); }
        else if m == 0.0 {
            if !is_wg {
                if let Some(ab) = imm_notes.get(t) { imm.push(format!("{} ({})", t, ab)); }
                else { imm.push(t.into()); }
            }
        } else if m <= 0.26 { q.push(t.into()); }
        else if m <= 0.51 { h.push(t.into()); }
    }
    if is_wg { imm.push("All non-Super-Effective types (Wonder Guard)".into()); }
    (x4, x2, h, q, imm, cond_notes)
}

pub fn signature_move_for_type(t: &str, physical: bool) -> &'static str {
    match (t.to_lowercase().as_str(), physical) {
        ("fire", true) => "Flare Blitz", ("fire", false) => "Flamethrower",
        ("water", true) => "Liquidation", ("water", false) => "Surf",
        ("electric", true) => "Wild Charge", ("electric", false) => "Thunderbolt",
        ("grass", true) => "Leaf Blade", ("grass", false) => "Energy Ball",
        ("ice", true) => "Icicle Crash", ("ice", false) => "Ice Beam",
        ("fighting", true) => "Close Combat", ("fighting", false) => "Aura Sphere",
        ("poison", true) => "Gunk Shot", ("poison", false) => "Sludge Bomb",
        ("ground", true) => "Earthquake", ("ground", false) => "Earth Power",
        ("flying", true) => "Brave Bird", ("flying", false) => "Air Slash",
        ("psychic", true) => "Psycho Cut", ("psychic", false) => "Psychic",
        ("bug", true) => "X-Scissor", ("bug", false) => "Bug Buzz",
        ("rock", true) => "Stone Edge", ("rock", false) => "Power Gem",
        ("ghost", true) => "Poltergeist", ("ghost", false) => "Shadow Ball",
        ("dragon", true) => "Dragon Claw", ("dragon", false) => "Dragon Pulse",
        ("dark", true) => "Crunch", ("dark", false) => "Dark Pulse",
        ("steel", true) => "Iron Head", ("steel", false) => "Flash Cannon",
        ("fairy", true) => "Play Rough", ("fairy", false) => "Moonblast",
        (_, true) => "Body Slam", (_, false) => "Hyper Voice",
    }
}

pub fn get_stat(stats: &[(String, i32)], key: &str) -> i32 {
    stats.iter().find(|(n, _)| n.eq_ignore_ascii_case(key)).map(|(_, v)| *v).unwrap_or(0)
}

pub fn detect_archetype(stats: &[(String, i32)]) -> &'static str {
    let (hp, atk, def, spa, spd, spe) = (get_stat(stats, "HP"), get_stat(stats, "Attack"), get_stat(stats, "Defense"), get_stat(stats, "Sp. Atk"), get_stat(stats, "Sp. Def"), get_stat(stats, "Speed"));
    if hp == 1 { return "Wonder Guard Anomaly"; }
    if spe >= 100 && spa >= 105 && spa > atk { return "Special Sweeper"; }
    if spe >= 100 && atk >= 105 && atk >= spa { return "Physical Sweeper"; }
    if atk >= 105 && spa >= 105 { return "Mixed Wallbreaker"; }
    if def >= 110 && hp >= 85 { return "Physical Wall"; }
    if spd >= 110 && hp >= 85 { return "Special Wall"; }
    if atk >= 115 { return "Physical Heavyweight"; }
    if spa >= 115 { return "Special Heavyweight"; }
    if hp + def + spd >= 280 { return "Bulky Bruiser"; }
    "Balanced All-Rounder"
}

pub fn hp_bar(curr: i32, max_hp: i32, width: usize) -> String {
    let pct = (curr.max(0) as f32 / max_hp.max(1) as f32).clamp(0.0, 1.0);
    let filled = (pct * width as f32).round() as usize;
    let (r, g, b) = if pct > 0.5 { (85, 235, 115) } else if pct > 0.25 { (255, 210, 65) } else { (255, 75, 75) };
    format!("[{}{}]", "█".repeat(filled).truecolor(r, g, b), "░".repeat(width - filled).truecolor(55, 55, 65))
}

fn stat_bar_colored(val: i32, bar_len: usize) -> String {
    let filled = ((val as f32 / 255.0) * bar_len as f32).round().min(bar_len as f32) as usize;
    let (r, g, b) = if val >= 120 { (80, 240, 255) } else if val >= 95 { (90, 235, 115) } else if val >= 65 { (255, 210, 75) } else { (255, 95, 95) };
    format!("{}{}", "█".repeat(filled).truecolor(r, g, b), "░".repeat(bar_len - filled).truecolor(65, 65, 75))
}

fn stat_tier_tag(val: i32) -> (&'static str, Rgb) {
    if val >= 130 { ("[MYTHIC]", (80, 240, 255)) } else if val >= 100 { ("[ELITE]", (90, 235, 115)) }
    else if val >= 75 { ("[SOLID]", (255, 210, 75)) } else if val >= 50 { ("[AVG]", (220, 155, 90)) } else { ("[LOW]", (255, 95, 95)) }
}

fn format_evo_single(d: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(lvl) = d["min_level"].as_i64() { parts.push(format!("Lv. {}", lvl)); }
    if let Some(item) = d["item"]["name"].as_str() { parts.push(title_case_slug(item)); }
    if let Some(held) = d["held_item"]["name"].as_str() { parts.push(format!("Hold {}", title_case_slug(held))); }
    if let Some(hap) = d["min_happiness"].as_i64() { parts.push(format!("Friendship {}", hap)); }
    if let Some(aff) = d["min_affection"].as_i64() { parts.push(format!("Affection {}", aff)); }
    if let Some(beau) = d["min_beauty"].as_i64() { parts.push(format!("Beauty {}", beau)); }
    if let Some(mv) = d["known_move"]["name"].as_str() { parts.push(format!("Know {}", title_case_slug(mv))); }
    if let Some(mt) = d["known_move_type"]["name"].as_str() { parts.push(format!("{} Move", title_case_slug(mt))); }
    if let Some(loc) = d["location"]["name"].as_str() { parts.push(format!("At {}", title_case_slug(loc))); }
    if let Some(tod) = d["time_of_day"].as_str().filter(|s| !s.is_empty()) { parts.push(title_case_slug(tod)); }
    if let Some(g) = d["gender"].as_i64() {
        if g == 1 { parts.push("Female".into()); } else if g == 2 { parts.push("Male".into()); }
    }
    if d["needs_overworld_rain"].as_bool().unwrap_or(false) { parts.push("In Rain".into()); }
    if d["turn_upside_down"].as_bool().unwrap_or(false) { parts.push("Upside Down".into()); }
    if let Some(ps) = d["party_species"]["name"].as_str() { parts.push(format!("{} in Party", title_case_slug(ps))); }
    if let Some(pt) = d["party_type"]["name"].as_str() { parts.push(format!("{} in Party", title_case_slug(pt))); }
    if let Some(ts) = d["trade_species"]["name"].as_str() { parts.push(format!("Trade for {}", title_case_slug(ts))); }
    if let Some(rel) = d["relative_physical_stats"].as_i64() {
        match rel {
            1 => parts.push("Atk > Def".into()),
            -1 => parts.push("Def > Atk".into()),
            0 => parts.push("Atk = Def".into()),
            _ => {}
        }
    }
    match d["trigger"]["name"].as_str() {
        Some("trade") => { if !parts.iter().any(|p| p.starts_with("Trade")) { parts.insert(0, "Trade".into()); } }
        Some("shed") => parts.push("Empty Slot + Poke Ball".into()),
        Some("spin") => parts.push("Spin".into()),
        Some("tower-of-darkness") => parts.push("Tower of Darkness".into()),
        Some("tower-of-waters") => parts.push("Tower of Waters".into()),
        Some("three-critical-hits") => parts.push("3 Crits in 1 Battle".into()),
        Some("take-damage") => parts.push("Take 49+ Dmg".into()),
        Some("agile-style-move") => parts.push("Agile Style".into()),
        Some("strong-style-move") => parts.push("Strong Style".into()),
        Some("recoil-damage") => parts.push("294 Recoil Dmg".into()),
        Some("other") => { if parts.is_empty() { parts.push("Special Method".into()); } }
        _ => {}
    }
    if parts.is_empty() { "Special".into() } else { parts.join(" + ") }
}

fn format_evo_trigger(details: &Value) -> String {
    let Some(arr) = details.as_array() else { return String::new(); };
    let mut methods: Vec<String> = Vec::new();
    for d in arr {
        let m = format_evo_single(d);
        if !m.is_empty() && !methods.contains(&m) { methods.push(m); }
    }
    methods.join(" / ")
}

fn is_branching_chain(node: &Value) -> bool {
    node["evolves_to"].as_array().map(|c| c.len() > 1 || c.iter().any(is_branching_chain)).unwrap_or(false)
}

fn collect_evo_tree(node: &Value, prefix: &str, is_last: bool, is_root: bool, lines: &mut Vec<String>, names: &mut Vec<String>) {
    let name = title_case_slug(node["species"]["name"].as_str().unwrap_or("Unknown"));
    names.push(name.clone());
    if is_root { lines.push(name); }
    else {
        let trig = format_evo_trigger(&node["evolution_details"]);
        let ts = if trig.is_empty() { String::new() } else { format!(" [{}]", trig) };
        lines.push(format!("{}{}{}{}", prefix, if is_last { "└── " } else { "├── " }, name, ts));
    }
    if let Some(children) = node["evolves_to"].as_array() {
        let next = if is_root { String::new() } else { format!("{}{}", prefix, if is_last { "    " } else { "│   " }) };
        for (idx, child) in children.iter().enumerate() { collect_evo_tree(child, &next, idx + 1 == children.len(), false, lines, names); }
    }
}

fn build_evolution_data(chain: &Value, fallback: &str) -> (String, Vec<String>) {
    if is_branching_chain(chain) {
        let (mut lines, mut names) = (Vec::new(), Vec::new());
        collect_evo_tree(chain, "", true, true, &mut lines, &mut names);
        return (names.join(" -> "), lines);
    }
    let (mut parts, mut curr, mut first) = (Vec::new(), Some(chain), true);
    while let Some(c) = curr {
        if let Some(sn) = c["species"]["name"].as_str() {
            let nm = title_case_slug(sn);
            if first { parts.push(nm); } else {
                let trig = format_evo_trigger(&c["evolution_details"]);
                parts.push(if trig.is_empty() { nm } else { format!("{} [{}]", nm, trig) });
            }
            first = false;
        }
        curr = c["evolves_to"].as_array().and_then(|a| a.first());
    }
    let flat = if parts.is_empty() { fallback.to_string() } else { parts.join(" -> ") };
    (flat.clone(), vec![flat])
}

fn strip_file_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &s[i..];
        let is_file = rest.get(..7).map(|p| p.eq_ignore_ascii_case("[[file:")).unwrap_or(false)
            || rest.get(..8).map(|p| p.eq_ignore_ascii_case("[[image:")).unwrap_or(false);
        if is_file {
            let mut depth = 0i32;
            while i < bytes.len() {
                if s[i..].starts_with("[[") {
                    depth += 1;
                    i += 2;
                } else if s[i..].starts_with("]]") {
                    depth -= 1;
                    i += 2;
                    if depth <= 0 { break; }
                } else if let Some(ch) = s[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn expand_template(inner: &str) -> String {
    let parts: Vec<&str> = inner.split('|').map(|p| p.trim()).collect();
    if parts.is_empty() { return String::new(); }
    let name_raw = parts[0];
    let name = name_raw.to_lowercase();
    let pos: Vec<&str> = parts[1..].iter().copied().filter(|p| !p.contains('=') && !p.is_empty()).collect();
    let disp_or_first = || -> String {
        if pos.len() >= 2 && pos[1].len() > 1 { pos[1].to_string() }
        else { pos.first().copied().unwrap_or("").to_string() }
    };

    match name.as_str() {
        "gen" => pos.first().map(|g| format!("Generation {}", g)).unwrap_or_default(),
        "type" => pos.first().map(|t| format!("{}-type", t)).unwrap_or_default(),
        "2t" => if pos.len() >= 2 { format!("{}/{}", pos[0], pos[1]) } else { pos.first().copied().unwrap_or("").to_string() },
        "game" => {
            if pos.get(1).map(|s| s.eq_ignore_ascii_case("s")).unwrap_or(false) {
                format!("{} games", pos[0])
            } else {
                disp_or_first()
            }
        }
        "v" => if pos.len() >= 2 { format!("{} and {}", pos[0], pos[1]) } else { pos.first().copied().unwrap_or("").to_string() },
        "p" | "m" | "a" | "t" | "type2" | "egg" | "status" | "cat" | "stat" | "move" | "ability"
        | "i" | "item" | "rf" | "form" | "so" | "series" | "wp" | "an" | "obp" | "adv" | "tcg" | "v2" | "g" | "pkmn2" => disp_or_first(),
        "tt" => pos.first().copied().unwrap_or("").to_string(),
        "dl" => pos.get(2).or(pos.get(1)).or(pos.first()).copied().unwrap_or("").to_string(),
        "pkmn" => pos.first().map(|w| format!("Pokémon {}", w)).unwrap_or_else(|| "Pokémon".to_string()),
        "ap" => pos.first().map(|p| format!("Ash's {}", p)).unwrap_or_default(),
        "tp" => if pos.len() >= 2 { format!("{}'s {}", pos[0], pos[1]) } else { pos.first().copied().unwrap_or("").to_string() },
        "color2" | "color" => pos.get(2).or(pos.get(1)).copied().unwrap_or("").to_string(),
        "ja" | "j" => pos.get(1).or(pos.first()).copied().unwrap_or("").to_string(),
        "ndash" => "-".to_string(),
        "mdash" => "—".to_string(),
        "ash" | "goh" | "misty" | "brock" | "may" | "max" | "dawn" | "iris" | "cilan" | "serena"
        | "clemont" | "bonnie" | "lillie" | "kiawe" | "lana" | "mallow" | "sophocles" | "chloe"
        | "liko" | "roy" | "dot" | "friede" | "gary" | "paul" | "alain" | "leon" | "cynthia"
        | "lance" | "steven" | "red" | "blue" | "green" | "yellow" | "gold" | "silver" | "crystal"
        | "ruby" | "sapphire" | "emerald" | "diamond" | "pearl" | "platinum" | "jessie" | "james"
        | "giovanni" | "oak" => name_raw.to_string(),
        _ => String::new(),
    }
}

fn is_clean_fact(text: &str) -> bool {
    if text.len() < 38 { return false; }
    let low = text.to_lowercase();
    for bad in [
        "|", "{", "}", "[", "]", "<", ">",
        ".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp",
        "http://", "https://", "file:", "image:", "category:",
        "refer to game data", "pokédex entries", "pokedex entries",
        "main article", "see below", "see above", "pictured",
        " 's", " ,", " .", " ;", " :", "()", "( )",
        "to ,", "of ,", "in ,", "from ,", "the ,", "prior to ,",
    ] {
        if low.contains(bad) { return false; }
    }
    let first_ok = text.chars().next().map(|c| c.is_uppercase() || c == '"' || c == '\'').unwrap_or(false);
    let last_ok = text.chars().last().map(|c| matches!(c, '.' | '!' | '?' | '"' | ')' | '\'')).unwrap_or(false);
    first_ok && last_ok
}

fn clean_wikitext(raw: &str) -> String {
    let re_ref_pair = Regex::new(r"(?s)<ref[^>]*>.*?</ref>").unwrap();
    let re_ref_single = Regex::new(r"<ref[^>]*/>").unwrap();
    let re_comment = Regex::new(r"(?s)<!--.*?-->").unwrap();
    let re_tpl = Regex::new(r"\{\{([^{}]*)\}\}").unwrap();
    let re_pipe = Regex::new(r"\[\[[^|\]]+\|([^\]]+)\]\]").unwrap();
    let re_plain = Regex::new(r"\[\[([^\]]+)\]\]").unwrap();
    let re_html = Regex::new(r"<[^>]+>").unwrap();

    let s = re_comment.replace_all(raw, "");
    let s = re_ref_pair.replace_all(&s, "");
    let s = re_ref_single.replace_all(&s, "");
    let mut s = strip_file_links(&s);
    for _ in 0..5 {
        let next = re_tpl.replace_all(&s, |caps: &regex::Captures| expand_template(&caps[1])).to_string();
        if next == s { break; }
        s = next;
    }
    s = re_pipe.replace_all(&s, "$1").to_string();
    s = re_plain.replace_all(&s, "$1").to_string();
    s = re_html.replace_all(&s, "").to_string();
    s.replace("'''", "")
        .replace("''", "")
        .replace("&rarr;", "->")
        .replace("&mdash;", "—")
        .replace("&ndash;", "-")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

struct BulbapediaData { anime_moves: Vec<String>, manga_moves: Vec<String>, trivia_and_lore: Vec<String>, anime_manga_lore: Vec<String> }

fn fetch_bulbapedia(pokemon_name: &str) -> BulbapediaData {
    let (mut anime_moves, mut manga_moves) = (BTreeSet::new(), BTreeSet::new());
    let (mut trivia_and_lore, mut anime_manga_lore) = (Vec::new(), Vec::new());
    let page = pokemon_name.split('-').map(|p| p.capitalize()).collect::<Vec<_>>().join("_");
    let url = format!("https://bulbapedia.bulbagarden.net/w/api.php?action=parse&page={}_(Pok%C3%A9mon)&prop=wikitext&format=json&redirects=1", page);
    let Some(json) = http_get_json(&url) else { return BulbapediaData { anime_moves: vec![], manga_moves: vec![], trivia_and_lore: vec![], anime_manga_lore: vec![] }; };

    let re_move = Regex::new(r"\{\{m\|([^|\}]+)").unwrap();
    let (mut sec, mut in_table, mut in_gallery, mut tpl_depth) = (String::new(), false, false, 0i32);
    for raw_line in json["parse"]["wikitext"]["*"].as_str().unwrap_or("").lines() {
        let t = raw_line.trim();
        let tl = t.to_lowercase();
        if tl.contains("<gallery") { in_gallery = true; }
        if in_gallery {
            if tl.contains("</gallery>") { in_gallery = false; }
            continue;
        }
        if t.starts_with("{|") { in_table = true; continue; }
        if t.starts_with("|}") { in_table = false; continue; }
        if in_table { continue; }
        if t.starts_with("==") && t.ends_with("==") {
            sec = t.trim_matches('=').trim().to_lowercase();
            tpl_depth = 0;
            continue;
        }
        let (is_a, is_m, is_l) = (
            sec.contains("animation") || sec.contains("anime"),
            sec.contains("manga"),
            matches!(sec.as_str(), "biology" | "trivia" | "origin" | "name origin"),
        );
        if is_a { for cap in re_move.captures_iter(t) { if cap[1].trim().len() > 1 { anime_moves.insert(cap[1].trim().into()); } } }
        else if is_m { for cap in re_move.captures_iter(t) { if cap[1].trim().len() > 1 { manga_moves.insert(cap[1].trim().into()); } } }

        let opens = t.matches("{{").count() as i32;
        let closes = t.matches("}}").count() as i32;
        if tpl_depth > 0 {
            tpl_depth = (tpl_depth + opens - closes).max(0);
            continue;
        }
        if t.starts_with("{{") && opens > closes {
            tpl_depth = opens - closes;
            continue;
        }
        if t.is_empty()
            || t.starts_with('|')
            || t.starts_with('!')
            || t.starts_with(';')
            || t.starts_with(':')
            || t.starts_with("----")
            || ((tl.starts_with("[[file:") || tl.starts_with("[[image:")) && t.ends_with("]]"))
            || (t.starts_with("{{") && t.ends_with("}}"))
            || tl.contains(".png|")
            || tl.contains(".jpg|")
            || tl.contains(".jpeg|")
            || tl.contains(".gif|")
            || tl.contains("style=")
            || tl.contains("px|")
            || tl.contains("thumb|")
        { continue; }

        if is_l && (t.starts_with('*') || t.len() > 45) {
            let cleaned = clean_wikitext(t.trim_start_matches('*').trim());
            if is_clean_fact(&cleaned) {
                let tag = match sec.as_str() { "biology" => "Biology", "trivia" => "Trivia", "origin" | "name origin" => "Origin", _ => "Lore" };
                trivia_and_lore.push(format!("[{}] {}", tag, cleaned));
            }
        } else if (is_a || is_m) && t.len() > 50 && anime_manga_lore.len() < 8 {
            let cleaned = clean_wikitext(t.trim_start_matches('*').trim());
            if is_clean_fact(&cleaned) {
                anime_manga_lore.push(format!("[{}] {}", if is_a { "Anime" } else { "Manga" }, cleaned));
            }
        }
    }
    BulbapediaData { anime_moves: anime_moves.into_iter().collect(), manga_moves: manga_moves.into_iter().collect(), trivia_and_lore, anime_manga_lore }
}

fn fan_theories(name_lower: &str) -> Vec<&'static str> {
    match name_lower {
        "gengar" => vec!["SHADOW OF CLEFABLE: Gengar mirrors Clefable's silhouette, ears, and spikes, leading to the popular community theory that it is Clefable's shadow."],
        "cubone" | "marowak" => vec!["ORPHANED KANGASKHAN: Cubone's shape and skull closely resemble a baby Kangaskhan wearing its mother's skull."],
        "ditto" => vec!["FAILED MEW CLONE: Ditto shares Mew's 4.0kg weight, normal/shiny color palettes, and exclusive natural access to Transform."],
        "parasect" => vec!["CORDYCEPS HOST: Official entries note the mushroom controls the bug host, inspired by real-world Ophiocordyceps fungi."],
        "mimikyu" => vec!["DISGUISED SPIRIT: Multiple Pokédex entries state a scholar who looked beneath its Pikachu rag died of shock."],
        "arceus" => vec!["AVATAR THEORY: Legends: Arceus confirms the Arceus traveling with a trainer is only one piece of its true self."],
        _ => vec![],
    }
}

pub fn fetch_pokemon(query: &str, force_refresh: bool) -> Option<Value> {
    let mut key = normalize_form_query(query);
    if key.is_empty() { return None; }
    if !force_refresh {
        if let Some(cached) = load_cache(&key) {
            if cached.get("art_v").and_then(|v| v.as_i64()) == Some(6) { return Some(cached); }
        }
    }

    let (pokemon_resp, species_json) = if let Some(p_json) = http_get_json(&format!("https://pokeapi.co/api/v2/pokemon/{}", key)) {
        let sp_url = p_json["species"]["url"].as_str()?.to_string();
        let sp_json = http_get_json(&sp_url)?;
        (p_json, sp_json)
    } else if let Some(sp_json) = http_get_json(&format!("https://pokeapi.co/api/v2/pokemon-species/{}", key)) {
        let vars = sp_json["varieties"].as_array()?;
        let def_url = vars.iter().find(|v| v["is_default"].as_bool().unwrap_or(false))
            .and_then(|v| v["pokemon"]["url"].as_str())
            .unwrap_or_else(|| vars[0]["pokemon"]["url"].as_str().unwrap());
        let p_json = http_get_json(def_url)?;
        (p_json, sp_json)
    } else if let Some(fixed) = autocorrect_name(&key) {
        println!("  {}", format!("Did you mean '{}'? Loading it...", fixed).yellow().bold());
        key = fixed;
        if !force_refresh {
            if let Some(cached) = load_cache(&key) {
                if cached.get("art_v").and_then(|v| v.as_i64()) == Some(6) { return Some(cached); }
            }
        }
        let p_json = http_get_json(&format!("https://pokeapi.co/api/v2/pokemon/{}", key))?;
        let sp_url = p_json["species"]["url"].as_str()?.to_string();
        let sp_json = http_get_json(&sp_url)?;
        (p_json, sp_json)
    } else {
        return None;
    };

    let raw_slug = pokemon_resp["name"].as_str()?.to_string();
    let species_name = species_json["name"].as_str().unwrap_or(&raw_slug).to_string();
    let is_alt_form = raw_slug != species_name;
    let is_gmax = raw_slug.ends_with("-gmax");
    let display_name = if is_alt_form { raw_slug.replace('-', " ").to_uppercase() } else { species_name.to_uppercase() };
    let id = pokemon_resp["id"].as_i64().unwrap_or(species_json["id"].as_i64().unwrap_or(0));
    let dex_id = species_json["id"].as_i64().unwrap_or(id);
    let genus = species_json["genera"].as_array().and_then(|a| a.iter().find(|g| g["language"]["name"].as_str() == Some("en"))).and_then(|g| g["genus"].as_str()).unwrap_or("Unknown Pokemon").to_string();
    let generation = species_json["generation"]["name"].as_str().unwrap_or("unknown").replace("generation-", "Gen ").to_uppercase();
    let capture_rate = species_json["capture_rate"].as_i64().unwrap_or(0);
    let gender_rate = species_json["gender_rate"].as_i64().unwrap_or(-1);
    let gender_str = if gender_rate < 0 { "Genderless".into() }
        else if gender_rate == 0 { "100% Male".into() }
        else if gender_rate >= 8 { "100% Female".into() }
        else {
            let f_pct = gender_rate as f32 * 12.5;
            format!("{:.1}% M / {:.1}% F", 100.0 - f_pct, f_pct)
        };
    let egg_groups: Vec<String> = species_json["egg_groups"].as_array().unwrap_or(&vec![])
        .iter().filter_map(|e| e["name"].as_str().map(title_case_slug)).collect();
    let category_tag = if species_json["is_mythical"].as_bool().unwrap_or(false) { "MYTHICAL" }
        else if species_json["is_legendary"].as_bool().unwrap_or(false) { "LEGENDARY" }
        else if species_json["is_baby"].as_bool().unwrap_or(false) { "BABY" }
        else { "" };

    let varieties = species_json["varieties"].as_array()?;
    let default_var_url = varieties.iter().find(|v| v["is_default"].as_bool().unwrap_or(false))
        .and_then(|v| v["pokemon"]["url"].as_str())
        .unwrap_or_else(|| varieties[0]["pokemon"]["url"].as_str().unwrap()).to_string();
    let evo_url = species_json["evolution_chain"]["url"].as_str().map(String::from);
    let need_base_moves = pokemon_resp["moves"].as_array().map(|a| a.is_empty()).unwrap_or(true);

    let (base_moves_resp, bulba, (evo_chain_str, evo_lines)) = thread::scope(|s| {
        let h_bm = s.spawn(|| if need_base_moves { http_get_json(&default_var_url) } else { None });
        let h_bulba = s.spawn(|| fetch_bulbapedia(&species_name));
        let h_evo = s.spawn(|| {
            if let Some(u) = evo_url {
                if let Some(evo_resp) = http_get_json(&u) { return build_evolution_data(&evo_resp["chain"], &title_case_slug(&species_name)); }
            }
            let fb = title_case_slug(&species_name);
            (fb.clone(), vec![fb])
        });
        (
            h_bm.join().ok().flatten(),
            h_bulba.join().unwrap_or(BulbapediaData { anime_moves: vec![], manga_moves: vec![], trivia_and_lore: vec![], anime_manga_lore: vec![] }),
            h_evo.join().unwrap_or_else(|_| { let fb = title_case_slug(&species_name); (fb.clone(), vec![fb]) }),
        )
    });

    let (height, weight) = (pokemon_resp["height"].as_f64().unwrap_or(0.0) / 10.0, pokemon_resp["weight"].as_f64().unwrap_or(0.0) / 10.0);
    let cry_url = pokemon_resp["cries"]["latest"].as_str().or_else(|| pokemon_resp["cries"]["legacy"].as_str()).unwrap_or("").to_string();
    let types: Vec<String> = pokemon_resp["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|t| t["type"]["name"].as_str().map(|s| s.capitalize())).collect();
    let abilities: Vec<String> = pokemon_resp["abilities"].as_array().unwrap_or(&vec![]).iter().filter_map(|a| {
        let n = title_case_slug(a["ability"]["name"].as_str()?);
        Some(if a["is_hidden"].as_bool().unwrap_or(false) { format!("{} (Hidden)", n) } else { n })
    }).collect();

    let mut stats: Vec<(String, i32)> = Vec::new();
    let mut ev_parts: Vec<String> = Vec::new();
    for s in pokemon_resp["stats"].as_array().unwrap_or(&vec![]) {
        let Some(raw_sn) = s["stat"]["name"].as_str() else { continue; };
        let sn = match raw_sn {
            "hp" => "HP".into(), "attack" => "Attack".into(), "defense" => "Defense".into(),
            "special-attack" => "Sp. Atk".into(), "special-defense" => "Sp. Def".into(), "speed" => "Speed".into(),
            other => title_case_slug(other),
        };
        if let Some(val) = s["base_stat"].as_i64() { stats.push((sn.clone(), val as i32)); }
        let eff = s["effort"].as_i64().unwrap_or(0);
        if eff > 0 { ev_parts.push(format!("+{} {}", eff, sn)); }
    }
    let ev_yield = if ev_parts.is_empty() { "None".into() } else { ev_parts.join(", ") };

    let moves_src = base_moves_resp.as_ref().unwrap_or(&pokemon_resp);
    let mut latest_vg_name = String::new();
    let mut latest_vg_rank = 0u32;
    if let Some(moves_arr) = moves_src["moves"].as_array() {
        for m in moves_arr {
            if let Some(details) = m["version_group_details"].as_array() {
                for d in details {
                    if d["move_learn_method"]["name"].as_str() == Some("level-up") {
                        if let Some(vg) = d["version_group"]["name"].as_str() {
                            let rk = version_group_rank(vg);
                            if rk > latest_vg_rank { latest_vg_rank = rk; latest_vg_name = vg.to_string(); }
                        }
                    }
                }
            }
        }
    }

    let (mut level_moves, mut tm_moves, mut tutor_moves, mut egg_moves, mut all_learnset) = (Vec::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    if let Some(moves_arr) = moves_src["moves"].as_array() {
        for m in moves_arr {
            if let Some(m_slug) = m["move"]["name"].as_str() {
                all_learnset.insert(m_slug.to_string());
                let clean = title_case_slug(m_slug);
                if let Some(details) = m["version_group_details"].as_array() {
                    for d in details {
                        match d["move_learn_method"]["name"].as_str() {
                            Some("level-up") => {
                                let vg = d["version_group"]["name"].as_str().unwrap_or("");
                                if latest_vg_name.is_empty() || vg == latest_vg_name {
                                    let lvl = d["level_learned_at"].as_i64().unwrap_or(0);
                                    if !level_moves.iter().any(|(l, n)| *l == lvl && n == &clean) {
                                        level_moves.push((lvl, clean.clone()));
                                    }
                                }
                            }
                            Some("machine") => { tm_moves.insert(clean.clone()); }
                            Some("tutor") => { tutor_moves.insert(clean.clone()); }
                            Some("egg") => { egg_moves.insert(clean.clone()); }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    level_moves.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let level_moves_vg = if latest_vg_name.is_empty() { String::new() } else { version_group_label(&latest_vg_name) };

    let sprites = &pokemon_resp["sprites"];
    let normal_sprite = sprites["front_default"].as_str().unwrap_or("").to_string();
    let shiny_sprite = sprites["front_shiny"].as_str().unwrap_or("").to_string();
    let hd_artwork = sprites["other"]["official-artwork"]["front_default"].as_str().or_else(|| sprites["other"]["home"]["front_default"].as_str()).unwrap_or(&normal_sprite).to_string();
    let hd_artwork_shiny = sprites["other"]["official-artwork"]["front_shiny"].as_str().or_else(|| sprites["other"]["home"]["front_shiny"].as_str()).unwrap_or(&shiny_sprite).to_string();
    let animated_sprite = sprites["versions"]["generation-v"]["black-white"]["animated"]["front_default"].as_str().unwrap_or("").to_string();

    let (mut pokedex_entries, mut raw_dex_short, mut seen_norm) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(entries) = species_json["flavor_text_entries"].as_array() {
        for entry in entries.iter().rev() {
            if entry["language"]["name"].as_str() == Some("en") {
                let text = entry["flavor_text"].as_str().unwrap_or("").replace(['\n', '\r', '\x0c', '\u{00ad}'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
                let norm: String = text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
                if !text.is_empty() && !seen_norm.contains(&norm) {
                    seen_norm.push(norm);
                    let ver = title_case_slug(entry["version"]["name"].as_str().unwrap_or(""));
                    pokedex_entries.push(format!("[{}] {}", ver, text));
                    if raw_dex_short.len() < 3 { raw_dex_short.push(text); }
                }
            }
        }
    }

    let mut combined_lore = Vec::new();
    for e in &pokedex_entries { combined_lore.push(e.clone()); }
    for b in &bulba.trivia_and_lore { combined_lore.push(b.clone()); }

    let mut form_slugs: Vec<String> = varieties.iter().filter_map(|v| v["pokemon"]["name"].as_str().map(String::from)).collect();
    let mut forms_gallery: Vec<Value> = Vec::new();
    let mut seen_forms: BTreeSet<String> = BTreeSet::new();
    seen_forms.insert(raw_slug.clone());

    if !is_alt_form {
        let var_urls: Vec<(String, String)> = varieties.iter()
            .filter(|v| !v["is_default"].as_bool().unwrap_or(false))
            .filter_map(|v| {
                let vn = v["pokemon"]["name"].as_str()?.to_string();
                let vu = v["pokemon"]["url"].as_str()?.to_string();
                if seen_forms.insert(vn.clone()) { Some((vn, vu)) } else { None }
            })
            .collect();

        for chunk in var_urls.chunks(8) {
            let batch: Vec<Value> = thread::scope(|s| {
                let hs: Vec<_> = chunk.iter().map(|(vn, vu)| {
                    let (vn, vu) = (vn.clone(), vu.clone());
                    s.spawn(move || {
                        let vj = http_get_json(&vu)?;
                        let sp = &vj["sprites"];
                        let pixel = sp["front_default"].as_str()
                            .or_else(|| sp["other"]["official-artwork"]["front_default"].as_str())
                            .or_else(|| sp["other"]["home"]["front_default"].as_str())
                            .unwrap_or("").to_string();
                        let hd = sp["other"]["official-artwork"]["front_default"].as_str()
                            .or_else(|| sp["other"]["home"]["front_default"].as_str())
                            .or_else(|| sp["front_default"].as_str())
                            .unwrap_or("").to_string();
                        if pixel.is_empty() && hd.is_empty() { return None; }
                        let pixel_shiny = sp["front_shiny"].as_str()
                            .or_else(|| sp["other"]["official-artwork"]["front_shiny"].as_str())
                            .unwrap_or(&pixel).to_string();
                        let hd_shiny = sp["other"]["official-artwork"]["front_shiny"].as_str()
                            .or_else(|| sp["other"]["home"]["front_shiny"].as_str())
                            .or_else(|| sp["front_shiny"].as_str())
                            .unwrap_or(&hd).to_string();
                        Some(serde_json::json!({
                            "label": vn.replace('-', " ").to_uppercase(),
                            "slug": vn, "pixel": pixel, "pixel_shiny": pixel_shiny,
                            "hd": hd, "hd_shiny": hd_shiny
                        }))
                    })
                }).collect();
                hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
            });
            forms_gallery.extend(batch);
        }

        if let Some(pforms) = pokemon_resp["forms"].as_array() {
            if pforms.len() > 1 {
                let cf_urls: Vec<(String, String)> = pforms.iter().filter_map(|f| {
                    let fnm = f["name"].as_str()?.to_string();
                    let fu = f["url"].as_str()?.to_string();
                    if !form_slugs.contains(&fnm) { form_slugs.push(fnm.clone()); }
                    if seen_forms.insert(fnm.clone()) { Some((fnm, fu)) } else { None }
                }).collect();

                for chunk in cf_urls.chunks(8) {
                    let batch: Vec<Value> = thread::scope(|s| {
                        let hs: Vec<_> = chunk.iter().map(|(fnm, fu)| {
                            let (fnm, fu) = (fnm.clone(), fu.clone());
                            s.spawn(move || {
                                let fj = http_get_json(&fu)?;
                                let sp = &fj["sprites"];
                                let pixel = sp["front_default"].as_str().unwrap_or("").to_string();
                                let hd = sp["other"]["official-artwork"]["front_default"].as_str()
                                    .or_else(|| sp["other"]["home"]["front_default"].as_str())
                                    .or_else(|| sp["front_default"].as_str())
                                    .unwrap_or("").to_string();
                                if pixel.is_empty() && hd.is_empty() { return None; }
                                let pixel_shiny = sp["front_shiny"].as_str().unwrap_or(&pixel).to_string();
                                let hd_shiny = sp["other"]["official-artwork"]["front_shiny"].as_str()
                                    .or_else(|| sp["other"]["home"]["front_shiny"].as_str())
                                    .or_else(|| sp["front_shiny"].as_str())
                                    .unwrap_or(&hd).to_string();
                                Some(serde_json::json!({
                                    "label": fnm.replace('-', " ").to_uppercase(),
                                    "slug": fnm, "pixel": pixel, "pixel_shiny": pixel_shiny,
                                    "hd": hd, "hd_shiny": hd_shiny
                                }))
                            })
                        }).collect();
                        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
                    });
                    forms_gallery.extend(batch);
                }
            }
        }
    }

    let compiled = serde_json::json!({
        "art_v": 6, "id": dex_id, "form_id": id, "raw_slug": raw_slug, "species": species_name, "is_gmax": is_gmax,
        "name": display_name, "genus": genus, "generation": generation, "category_tag": category_tag,
        "capture_rate": capture_rate, "gender": gender_str, "egg_groups": egg_groups, "ev_yield": ev_yield,
        "height": height, "weight": weight, "cry_url": cry_url, "types": types, "abilities": abilities, "stats": stats,
        "level_moves": level_moves, "level_moves_vg": level_moves_vg,
        "tm_moves": tm_moves.into_iter().collect::<Vec<_>>(),
        "tutor_moves": tutor_moves.into_iter().collect::<Vec<_>>(), "egg_moves": egg_moves.into_iter().collect::<Vec<_>>(),
        "all_learnset": all_learnset.into_iter().collect::<Vec<_>>(),
        "anime_moves": bulba.anime_moves, "manga_moves": bulba.manga_moves, "anime_manga_lore": bulba.anime_manga_lore,
        "normal_sprite": normal_sprite, "shiny_sprite": shiny_sprite, "hd_artwork": hd_artwork, "hd_artwork_shiny": hd_artwork_shiny,
        "animated_sprite": animated_sprite, "pokedex_entries": pokedex_entries, "bulba_lore": bulba.trivia_and_lore,
        "lore": combined_lore, "quiz_clues": raw_dex_short,
        "evolution": evo_chain_str, "evo_lines": evo_lines, "forms_gallery": forms_gallery, "form_slugs": form_slugs
    });

    save_cache(&key, &compiled);
    save_cache(&raw_slug.to_lowercase(), &compiled);
    if !is_alt_form { save_cache(&dex_id.to_string(), &compiled); }
    Some(compiled)
}

fn push_box_line(out: &mut Vec<String>, margin: &str, content: &str, theme: Theme) {
    let b = "│".truecolor(theme.primary.0, theme.primary.1, theme.primary.2);
    out.push(format!("{}{} {} {}", margin, b, content, b));
}

fn push_wrapped_box_row(out: &mut Vec<String>, margin: &str, label: &str, value: &str, l_rgb: Rgb, v_rgb: Rgb, content_w: usize, theme: Theme) {
    let val_w = content_w.saturating_sub(11);
    for (idx, line) in wrap_text(value, val_w).iter().enumerate() {
        let l = pad_right(if idx == 0 { label } else { "" }, 11).truecolor(l_rgb.0, l_rgb.1, l_rgb.2).bold();
        let v = pad_right(line, val_w).truecolor(v_rgb.0, v_rgb.1, v_rgb.2);
        push_box_line(out, margin, &format!("{}{}", l, v), theme);
    }
}

fn push_move_block(out: &mut Vec<String>, margin: &str, title: &str, moves: &[String], box_w: usize, accent: Rgb) {
    if moves.is_empty() { return; }
    out.push(String::new());
    out.push(format!("{}{}", margin, format!("{} ({})", title, moves.len()).truecolor(accent.0, accent.1, accent.2).bold()));
    for line in wrap_text(&moves.join(", "), box_w) { out.push(format!("{}{}", margin, line.truecolor(215, 220, 230))); }
}

fn render_retro_halfblock_sprite(bytes: &[u8], max_w: u32, max_px_h: u32) -> (usize, Vec<String>) {
    let frames = graphics::decode_gif_hq(bytes, 1);
    let Some((img, _)) = frames.into_iter().next() else {
        return (14, vec!["[Sprite Error]".to_string()]);
    };
    let (cw, ch) = img.dimensions();
    let (tw, th) = if cw <= 128 && ch <= 128 {
        if cw <= max_w && ch <= max_px_h {
            let k = (max_w / cw.max(1)).min(max_px_h / ch.max(1)).clamp(1, 2);
            (cw * k, ch * k)
        } else {
            let sc = (max_w as f32 / cw.max(1) as f32).min(max_px_h as f32 / ch.max(1) as f32);
            (((cw as f32 * sc).round() as u32).clamp(4, max_w), ((ch as f32 * sc).round() as u32).clamp(4, max_px_h))
        }
    } else {
        let sc = (max_w as f32 / cw.max(1) as f32).min(max_px_h as f32 / ch.max(1) as f32).min(1.0);
        let rw = ((cw as f32 * sc).round() as u32).clamp(4, max_w);
        let rh = ((((ch as f32 * sc).round() as u32 + 1) / 2) * 2).clamp(4, max_px_h);
        (rw, rh)
    };
    let resized = graphics::resize_hq(&img, tw, th);
    graphics::render_image_halfblock(&resized, false)
}

fn build_sprite_grid_lines(sprites: &[(String, usize, Vec<String>)], theme: Theme, tw: usize, box_total: usize, cols: usize, gap: usize) -> Vec<String> {
    let mut out = Vec::new();
    if sprites.is_empty() { return out; }
    let eff_cols = cols.clamp(1, sprites.len());
    let max_sprite_w = sprites.iter().map(|(l, w, _)| (*w).max(l.chars().count())).max().unwrap_or(28);
    let cell_w = ((box_total.saturating_sub(gap * eff_cols.saturating_sub(1))) / eff_cols).max(max_sprite_w);

    if eff_cols == 1 {
        for (i, (label, sw, lines)) in sprites.iter().enumerate() {
            let c = if i % 2 == 0 { theme.primary } else { theme.secondary };
            out.push(center_str(label, tw).truecolor(c.0, c.1, c.2).bold().to_string());
            out.push(String::new());
            let left_p = " ".repeat(tw.saturating_sub(*sw) / 2);
            for line in lines { out.push(format!("{}{}", left_p, line)); }
            out.push(String::new());
        }
        return out;
    }

    for chunk in sprites.chunks(eff_cols) {
        let row_w = chunk.len() * cell_w + chunk.len().saturating_sub(1) * gap;
        let margin = " ".repeat(tw.saturating_sub(row_w) / 2);
        let mut lbl_row = margin.clone();
        for (i, (label, _, _)) in chunk.iter().enumerate() {
            let c = if i % 2 == 0 { theme.primary } else { theme.secondary };
            lbl_row.push_str(&center_str(label, cell_w).truecolor(c.0, c.1, c.2).bold().to_string());
            if i + 1 < chunk.len() { lbl_row.push_str(&" ".repeat(gap)); }
        }
        out.push(lbl_row);
        out.push(String::new());

        let max_h = chunk.iter().map(|(_, _, lines)| lines.len()).max().unwrap_or(0);
        for row_i in 0..max_h {
            let mut row = margin.clone();
            for (ci, (_, sw, lines)) in chunk.iter().enumerate() {
                let top_pad = max_h - lines.len();
                if row_i < top_pad {
                    row.push_str(&" ".repeat(cell_w));
                } else {
                    let lp = (cell_w.saturating_sub(*sw)) / 2;
                    row.push_str(&format!("{}{}{}", " ".repeat(lp), lines[row_i - top_pad], " ".repeat(cell_w.saturating_sub(*sw + lp))));
                }
                if ci + 1 < chunk.len() { row.push_str(&" ".repeat(gap)); }
            }
            out.push(row);
        }
        out.push(String::new());
    }
    out
}

pub fn display_pokemon(data: &Value, is_wild_shiny: bool, max_facts: usize, play_audio: bool, hd_mode: bool) {
    let explicit_shiny = EXPLICIT_SHINY.load(Ordering::Relaxed);
    let shiny_only = explicit_shiny;
    let gold_theme = explicit_shiny || is_wild_shiny;

    let name = data["name"].as_str().unwrap_or("UNKNOWN");
    let raw_slug = data["raw_slug"].as_str().unwrap_or(name);
    let id = data["id"].as_i64().unwrap_or(0);
    let audio_handle = if play_audio { spawn_play_cry(id, raw_slug.to_string(), data["cry_url"].as_str().unwrap_or("").to_string()) } else { None };
    let types: Vec<String> = data["types"].as_array().unwrap_or(&vec![]).iter().filter_map(|t| t.as_str().map(String::from)).collect();
    let abilities: Vec<String> = data["abilities"].as_array().unwrap_or(&vec![]).iter().filter_map(|a| a.as_str().map(String::from)).collect();
    let stats: Vec<(String, i32)> = data["stats"].as_array().unwrap_or(&vec![]).iter().filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32))).collect();
    let theme = if gold_theme { Theme { primary: (255, 215, 70), secondary: (255, 120, 220) } } else { theme_for_types(&types) };
    let (tw, th) = term_dims();
    let box_inner = if tw >= 86 { tw.saturating_sub(6).clamp(76, 196) } else { tw.saturating_sub(4).clamp(30, 82) };
    let box_total = box_inner + 2;
    let margin = " ".repeat(if tw > box_total + 2 { (tw - box_total) / 2 } else { 1 });

    let cat_tag = data["category_tag"].as_str().unwrap_or("");
    let cat_str = if cat_tag.is_empty() { String::new() } else { format!(" [{}]", cat_tag) };
    let audio_tag = if play_audio { " [AUDIO]" } else { "" };
    let hd_tag = if hd_mode { " [HD]" } else { "" };
    let shiny_tag = if is_wild_shiny && !explicit_shiny { " ★ WILD SHINY ★" } else if explicit_shiny { " [SHINY]" } else { "" };
    let full_title = format!(" #{:04} {} - {} [{}]{}{}{}{} ", id, name, data["genus"].as_str().unwrap_or(""), data["generation"].as_str().unwrap_or(""), cat_str, hd_tag, shiny_tag, audio_tag);
    let short_title = format!(" #{:04} {} [{}]{}{}{} ", id, name, data["generation"].as_str().unwrap_or(""), hd_tag, shiny_tag, audio_tag);
    let title_str = if full_title.chars().count() <= box_total { full_title } else if short_title.chars().count() <= box_total { short_title } else { short_title.chars().take(box_total).collect() };
    let rem = box_total.saturating_sub(title_str.chars().count());
    let banner = format!("{}{}", margin, format!("{}{}{}", "━".repeat(rem / 2), title_str, "━".repeat(rem - rem / 2)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold());

    let mut card_lines: Vec<String> = Vec::new();
    let content_w = box_inner - 2;
    card_lines.push(format!("{}{}", margin, format!("╭{}╮", "─".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)));
    push_wrapped_box_row(&mut card_lines, &margin, "TYPE", &types.join(" / "), theme.primary, theme.secondary, content_w, theme);
    push_wrapped_box_row(&mut card_lines, &margin, "ROLE", detect_archetype(&stats), theme.primary, theme.primary, content_w, theme);
    push_wrapped_box_row(&mut card_lines, &margin, "ABILITIES", &abilities.join(", "), theme.primary, (235, 235, 240), content_w, theme);

    let form_slugs: Vec<String> = data["form_slugs"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    if form_slugs.len() > 1 {
        push_wrapped_box_row(&mut card_lines, &margin, "FORMS", &form_slugs.join(", "), theme.primary, (255, 215, 110), content_w, theme);
    }

    let evo_lines: Vec<String> = data["evo_lines"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    if evo_lines.len() > 1 {
        let val_w = content_w.saturating_sub(11);
        for (idx, line) in evo_lines.iter().enumerate() {
            let l = pad_right(if idx == 0 { "EVOLUTION" } else { "" }, 11).truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold();
            let v = pad_right(line, val_w).truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2);
            push_box_line(&mut card_lines, &margin, &format!("{}{}", l, v), theme);
        }
    } else {
        push_wrapped_box_row(&mut card_lines, &margin, "EVOLUTION", data["evolution"].as_str().unwrap_or(""), theme.primary, theme.secondary, content_w, theme);
    }
    push_wrapped_box_row(&mut card_lines, &margin, "SIZE/CATCH", &format!("{}m / {}kg | Catch: {}/255 | EV: {}", data["height"].as_f64().unwrap_or(0.0), data["weight"].as_f64().unwrap_or(0.0), data["capture_rate"].as_i64().unwrap_or(0), data["ev_yield"].as_str().unwrap_or("None")), theme.primary, (210, 215, 225), content_w, theme);
    let egg_list: Vec<String> = data["egg_groups"].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let egg_str = if egg_list.is_empty() { "Undiscovered".into() } else { egg_list.join(", ") };
    push_wrapped_box_row(&mut card_lines, &margin, "BREEDING", &format!("Gender: {} | Egg Groups: {}", data["gender"].as_str().unwrap_or("Unknown"), egg_str), theme.primary, (195, 205, 220), content_w, theme);

    let (x4, x2, h, q, imm, ab_notes) = ability_adjusted_matchups(&types, &abilities);
    card_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)));
    if x4.is_empty() && x2.is_empty() {
        push_wrapped_box_row(&mut card_lines, &margin, "WEAKNESS", "None (0 weaknesses with sole ability)", (95, 230, 130), (145, 235, 170), content_w, theme);
    } else {
        if !x4.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "4x WEAK", &x4.join(", "), (255, 70, 70), (255, 110, 110), content_w, theme); }
        if !x2.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "2x WEAK", &x2.join(", "), (255, 145, 80), (255, 180, 120), content_w, theme); }
    }
    if !imm.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "0x IMMUNE", &imm.join(", "), (120, 235, 255), (160, 245, 255), content_w, theme); }
    let mut resists: Vec<String> = q.into_iter().map(|r| format!("{} (0.25x)", r)).collect();
    resists.extend(h);
    if !resists.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "RESIST", &resists.join(", "), (95, 230, 130), (145, 235, 170), content_w, theme); }
    if !ab_notes.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "ABILITY FX", &ab_notes.join(" | "), (255, 215, 70), (240, 225, 165), content_w, theme); }

    card_lines.push(format!("{}{}", margin, format!("├{}┤", "─".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)));
    let show_tag = content_w >= 34;
    let bar_w = if show_tag { content_w.saturating_sub(23) } else { content_w.saturating_sub(14) };
    let mut bst = 0;
    for (s_name, val) in &stats {
        bst += *val;
        let (tag_str, tag_rgb) = stat_tier_tag(*val);
        let row = if show_tag {
            format!("{} {} {} {}", pad_right(s_name, 9).truecolor(theme.primary.0, theme.primary.1, theme.primary.2), format!("{:>3}", val).truecolor(255, 230, 120).bold(), stat_bar_colored(*val, bar_w), pad_right(tag_str, 8).truecolor(tag_rgb.0, tag_rgb.1, tag_rgb.2))
        } else {
            format!("{} {} {}", pad_right(s_name, 9).truecolor(theme.primary.0, theme.primary.1, theme.primary.2), format!("{:>3}", val).truecolor(255, 230, 120).bold(), stat_bar_colored(*val, bar_w))
        };
        push_box_line(&mut card_lines, &margin, &row, theme);
    }
    push_box_line(&mut card_lines, &margin, &pad_right(&format!("BASE STAT TOTAL (BST): {}", bst), content_w).truecolor(255, 255, 255).bold().to_string(), theme);
    card_lines.push(format!("{}{}", margin, format!("╰{}╯", "─".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)));

    let mut details_lines: Vec<String> = Vec::new();
    if let Some(moves) = data["level_moves"].as_array() {
        if !moves.is_empty() {
            let vg_lbl = data["level_moves_vg"].as_str().unwrap_or("");
            let hdr = if vg_lbl.is_empty() {
                format!("NATURAL LEVEL-UP ATTACKS ({})", moves.len())
            } else {
                format!("NATURAL LEVEL-UP ATTACKS ({} — {})", moves.len(), vg_lbl)
            };
            details_lines.push(String::new());
            details_lines.push(format!("{}{}", margin, hdr.truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold()));
            let cols = (box_inner / 24).clamp(1, 6);
            for chunk in moves.chunks(cols) {
                let mut row_s = margin.clone();
                for (i, m) in chunk.iter().enumerate() {
                    let lvl = m[0].as_i64().unwrap_or(0);
                    let lvl_tag = if lvl == 0 { "EVO".to_string() } else { format!("L{:02}", lvl) };
                    row_s.push_str(&format!("{} {}", lvl_tag, pad_right(m[1].as_str().unwrap_or(""), 17)));
                    if i + 1 < chunk.len() { row_s.push_str(" │ "); }
                }
                details_lines.push(row_s.truecolor(220, 225, 235).to_string());
            }
        }
    }

    let extract = |k: &str| -> Vec<String> { data[k].as_array().unwrap_or(&vec![]).iter().filter_map(|v| v.as_str().map(String::from)).collect() };
    push_move_block(&mut details_lines, &margin, "TM / HM / TR ATTACKS (ALL GENS)", &extract("tm_moves"), box_inner, theme.secondary);
    push_move_block(&mut details_lines, &margin, "MOVE TUTOR ATTACKS (ALL GENS)", &extract("tutor_moves"), box_inner, (110, 220, 255));
    push_move_block(&mut details_lines, &margin, "EGG / BREEDING ATTACKS (ALL GENS)", &extract("egg_moves"), box_inner, (130, 235, 150));
    push_move_block(&mut details_lines, &margin, "ANIME & MOVIE ATTACKS", &extract("anime_moves"), box_inner, (255, 210, 80));
    push_move_block(&mut details_lines, &margin, "MANGA ATTACKS", &extract("manga_moves"), box_inner, (255, 130, 210));

    let dex_entries = extract("pokedex_entries");
    if !dex_entries.is_empty() {
        details_lines.push(String::new());
        details_lines.push(format!("{}{}", margin, "OFFICIAL POKEDEX ENTRIES (NEWEST FIRST)".truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold()));
        for (i, text) in dex_entries.iter().take(max_facts).enumerate() {
            for (wi, wl) in wrap_text(text, box_inner.saturating_sub(4)).iter().enumerate() {
                if wi == 0 { details_lines.push(format!("{}{:>2}. {}", margin, (i + 1).to_string().truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2).bold(), wl)); }
                else { details_lines.push(format!("{}    {}", margin, wl)); }
            }
        }
    }

    let bulba_lore = extract("bulba_lore");
    if !bulba_lore.is_empty() {
        details_lines.push(String::new());
        details_lines.push(format!("{}{}", margin, "BIOLOGY, ORIGIN & TRIVIA (BULBAPEDIA)".truecolor(110, 220, 255).bold()));
        for (i, text) in bulba_lore.iter().take(max_facts).enumerate() {
            for (wi, wl) in wrap_text(text, box_inner.saturating_sub(4)).iter().enumerate() {
                if wi == 0 { details_lines.push(format!("{}{:>2}. {}", margin, (i + 1).to_string().truecolor(110, 220, 255).bold(), wl)); }
                else { details_lines.push(format!("{}    {}", margin, wl)); }
            }
        }
    }

    let sp_low = data["species"].as_str().unwrap_or(name).to_lowercase();
    let theories = fan_theories(&sp_low);
    if !theories.is_empty() {
        details_lines.push(String::new());
        details_lines.push(format!("{}{}", margin, "COMMUNITY FAN THEORIES & MYTHS".truecolor(255, 110, 175).bold()));
        for (i, th) in theories.iter().enumerate() {
            for (wi, wl) in wrap_text(th, box_inner.saturating_sub(4)).iter().enumerate() {
                if wi == 0 { details_lines.push(format!("{}{}. {}", margin, (i + 1).to_string().truecolor(255, 110, 175).bold(), wl.italic())); }
                else { details_lines.push(format!("{}   {}", margin, wl.italic())); }
            }
        }
    }
    details_lines.push(String::new());

    if io::stdout().is_terminal() && USE_PAGER.load(Ordering::Relaxed) {
        let mut out = io::stdout();
        let _ = write!(out, "\x1b[2J\x1b[H");
        let _ = out.flush();
    }
    let gfx_ok = {
        let rendered = if hd_mode {
            println!("\n{}\n", banner);
            graphics::render_hd_artwork(data, shiny_only, box_total)
        } else {
            println!("\n{}\n", banner);
            graphics::render_pixel_gallery(data, shiny_only, gold_theme, box_total)
        };
        rendered
    };
    if gfx_ok {
        for l in &card_lines { println!("{}", l); }
        println!();
        if !details_lines.is_empty() && wait_details_prompt(&margin, theme.primary) {
            let mut paged = vec![String::new(), banner.clone()];
            paged.extend(details_lines);
            run_top_pager(&paged, &format!("{} — ATTACKS & LORE", name), theme.primary);
        }
        if let Some(h) = audio_handle { let _ = h.join(); }
        return;
    }

    let mut jobs: Vec<(String, String)> = Vec::new();
    let norm_u = if hd_mode {
        data["hd_artwork"].as_str().filter(|s| !s.is_empty()).or_else(|| data["normal_sprite"].as_str()).unwrap_or("")
    } else {
        data["normal_sprite"].as_str().filter(|s| !s.is_empty()).or_else(|| data["hd_artwork"].as_str()).unwrap_or("")
    };
    let shiny_u = if hd_mode {
        data["hd_artwork_shiny"].as_str().filter(|s| !s.is_empty()).or_else(|| data["shiny_sprite"].as_str()).unwrap_or("")
    } else {
        data["shiny_sprite"].as_str().filter(|s| !s.is_empty()).or_else(|| data["hd_artwork_shiny"].as_str()).unwrap_or("")
    };

    if shiny_only {
        let u = if !shiny_u.is_empty() { shiny_u } else { norm_u };
        if !u.is_empty() { jobs.push(("SHINY".to_string(), u.to_string())); }
    } else {
        if !norm_u.is_empty() { jobs.push(("NORMAL".to_string(), norm_u.to_string())); }
        if !shiny_u.is_empty() && shiny_u != norm_u { jobs.push(("SHINY".to_string(), shiny_u.to_string())); }
    }
    if let Some(gal) = data["forms_gallery"].as_array() {
        for item in gal {
            let lbl = item["label"].as_str().unwrap_or("FORM");
            let u = if shiny_only {
                if hd_mode { item["hd_shiny"].as_str().filter(|s| !s.is_empty()).or_else(|| item["pixel_shiny"].as_str()).unwrap_or("") }
                else { item["pixel_shiny"].as_str().filter(|s| !s.is_empty()).or_else(|| item["hd_shiny"].as_str()).unwrap_or("") }
            } else if hd_mode {
                item["hd"].as_str().filter(|s| !s.is_empty()).or_else(|| item["pixel"].as_str()).unwrap_or("")
            } else {
                item["pixel"].as_str().filter(|s| !s.is_empty()).or_else(|| item["hd"].as_str()).unwrap_or("")
            };
            if !u.is_empty() {
                let tag = if shiny_only { format!("{} SHINY", lbl) } else { lbl.to_string() };
                jobs.push((tag, u.to_string()));
            }
        }
    }

    let n = jobs.len().max(1);
    let cols: usize = if tw < 64 || n == 1 { 1 }
        else if n == 2 { 2 }
        else if n == 3 { if tw >= 104 { 3 } else { 2 } }
        else if tw >= 156 { 4 } else if tw >= 104 { 3 } else { 2 };
    let gap: usize = if tw >= 120 { 6 } else { 4 };
    let max_tile_w: u32 = ((box_total.saturating_sub(gap * cols.saturating_sub(1))) / cols)
        .clamp(24, if cols == 1 { 96 } else if cols == 2 { 86 } else if cols == 3 { 64 } else { 52 }) as u32;
    let max_rows: usize = if th >= 52 { 34 } else if th >= 42 { 29 } else if th >= 32 { 24 } else if th >= 24 { 19 } else { 14 };
    let max_px_h: u32 = (max_rows * 2) as u32;

    let mut sprites: Vec<(String, usize, Vec<String>)> = Vec::new();
    for chunk in jobs.chunks(8) {
        let batch: Vec<(String, usize, Vec<String>)> = thread::scope(|s| {
            let hs: Vec<_> = chunk.iter().map(|(l, u)| {
                let (l, u) = (l.clone(), u.clone());
                s.spawn(move || fetch_bytes(&u).map(|b| {
                    let (w, ln) = render_retro_halfblock_sprite(&b, max_tile_w, max_px_h);
                    (l, w, ln)
                }))
            }).collect();
            hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
        });
        sprites.extend(batch);
    }

    let mut page: Vec<String> = Vec::new();
    page.push(String::new());
    page.push(banner);
    page.push(String::new());
    page.extend(build_sprite_grid_lines(&sprites, theme, tw, box_total, cols, gap));
    page.extend(card_lines);
    page.extend(details_lines);

    run_top_pager(&page, &format!("#{:04} {}", id, name), theme.primary);
    if let Some(h) = audio_handle { let _ = h.join(); }
}

pub fn rand_seed() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    d.subsec_nanos() ^ (d.as_secs() as u32)
}

pub trait Capitalize { fn capitalize(&self) -> String; }
impl Capitalize for str {
    fn capitalize(&self) -> String {
        let mut c = self.chars();
        match c.next() { None => String::new(), Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase() }
    }
}

fn print_help() {
    println!("\n  {}", "POKEFACT — TERMINAL POKEDEX & BATTLE ENGINE".bright_cyan().bold());
    println!("  {}\n", "Supports ALL forms: mewtwo-mega-x, charizard-gmax, raichu-alola, zoroark-hisui, kyogre-primal".dimmed());
    println!("  {}", "1. POKEDEX LOOKUPS, SHOWCASE & FORM ANIMATIONS".yellow().bold());
    println!("    pokefact                            Random Pokemon (1/25 Wild Shiny encounter)");
    println!("    pokefact <name/form> | -p <form>    Lookup any Pokemon or Mega/Gmax/Regional form");
    println!("    pokefact -i <id>                    Lookup by National Dex # (1-1025)");
    println!("    pokefact --showcase [form]          Wallpaper & Lore desk showcase (-hd, --shiny, -a)");
    println!("    Flags: -hd/--hd (HD Official Art)  -a (cry)  --animate (10s)  --infi (loop)  --shiny  --all  --raw  --export  -r");
    println!("    {}", "Ex: pokefact mewtwo  |  pokefact mewtwo -hd  |  pokefact --showcase mewtwo-mega-y -hd".dimmed());
    println!("\n  {}", "2. BATTLE TOWER, VS ANALYZER & PLAYABLE RPG BATTLES".yellow().bold());
    println!("    pokefact --tower [p1,p2,p3]         7-floor roguelike gauntlet + Endless Floor 8+");
    println!("    pokefact <p1> --vs <p2>             Epic AI vs AI duel to the death (-hd, --animate)");
    println!("    pokefact <p1> --vs <p2> --animate   Live battle + scrollable log + 120+ col telemetry");
    println!("    pokefact --battle <p1> [p2]         Ranked or Custom Grandmaster battle (--bgm, --nomusic, --shiny)");
    println!("    pokefact --dispstreak | --history   Show Ranked/Tower records & random battle log");
    println!("    {}", "Ex: pokefact --tower gengar,charizard-mega-x,lucario  |  pokefact --battle gengar --bgm lavender".dimmed());
    println!("\n  {}", "3. POKE-RADIO JUKEBOX, TOOLS & PC BOX".yellow().bold());
    println!("    pokefact --bgm [wild|gym|champion|lavender]  8-bit chiptune radio jukebox (or battle override)");
    println!("    pokefact --calc <p1> \"<move>\" <p2>          Lv.50 & Lv.100 damage & OHKO calculator");
    println!("    pokefact --type <t1> [t2]                   Dual-type weakness & immunity chart");
    println!("    pokefact --quiz [-a] | --daily [-a] [-hd]   Silhouette quiz / Pokemon of the Day");
    println!("    pokefact <name> --catch | --box             Catch into and view your PC Box");
    println!("    pokefact --fetch [name] | --banner          System info fetch / shell startup banner\n");
}

fn is_bgm_track_word(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "wild" | "route" | "encounter" | "gym" | "leader" | "battle"
        | "champion" | "champ" | "boss" | "elite"
        | "lavender" | "ghost" | "spooky" | "tower"
    )
}

fn main() {
    #[cfg(windows)]
    {
        if std::env::var("COLORTERM").is_err() {
            std::env::set_var("COLORTERM", "truecolor");
        }
        let _ = std::process::Command::new("cmd").args(["/C", "chcp 65001 > nul"]).status();
        let _ = colored::control::set_virtual_terminal(true);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") { print_help(); return; }

    let play_audio = args.iter().any(|a| a == "-a" || a == "--audio");
    let force_refresh = args.iter().any(|a| a == "--refresh" || a == "-r");
    let do_catch = args.iter().any(|a| a == "--catch");
    let show_all = args.iter().any(|a| a == "--all");
    let shiny_mode = args.iter().any(|a| a == "--shiny" || a == "-s");
    EXPLICIT_SHINY.store(shiny_mode, Ordering::Relaxed);
    let hd_mode = args.iter().any(|a| a == "-hd" || a == "--hd");
    let muted = args.iter().any(|a| a == "--nomusic" || a == "--mute");
    let do_infi = args.iter().any(|a| a == "--infi");
    let do_animate = do_infi || args.iter().any(|a| a == "--animate");
    if args.iter().any(|a| a == "--raw" || a == "--nopager") {
        USE_PAGER.store(false, Ordering::Relaxed);
    }

    let mut bgm_present = false;
    let mut bgm_val: Option<String> = None;
    let mut bgm_consumed_idx: Option<usize> = None;
    for (idx, a) in args.iter().enumerate() {
        if a == "--bgm" || a == "--radio" || a == "--jukebox" {
            bgm_present = true;
            if let Some(next) = args.get(idx + 1) {
                if !next.starts_with('-') && is_bgm_track_word(next) {
                    bgm_val = Some(next.clone());
                    bgm_consumed_idx = Some(idx + 1);
                }
            }
        } else if let Some(val) = a.strip_prefix("--bgm=") {
            bgm_present = true;
            if !val.is_empty() { bgm_val = Some(val.to_string()); }
        }
    }
    let bgm_override = bgm_val.as_deref().map(audio::BgmTrack::parse);

    let (mut do_export, mut export_dest) = (false, None);
    for a in &args {
        if a == "--export" { do_export = true; }
        else if let Some(val) = a.strip_prefix("--export=") {
            do_export = true;
            if !val.is_empty() { export_dest = Some(val.to_string()); }
        }
    }

    if args.iter().any(|a| a == "--dispstreak" || a == "--streak") { battle::show_streak(); return; }
    if args.iter().any(|a| a == "--history" || a == "--battlelog") { battle::show_history(); return; }

    if let Some(pos) = args.iter().position(|a| a == "--tower" || a == "--gauntlet") {
        let rest: Vec<&str> = args.iter().enumerate()
            .skip(pos + 1)
            .filter(|(idx, s)| Some(*idx) != bgm_consumed_idx && (*s == "--box" || !s.starts_with('-')))
            .map(|(_, s)| s.as_str())
            .collect();
        let team_spec = if rest.is_empty() { None } else { Some(rest.join(",")) };
        battle::run_tower_mode(team_spec.as_deref(), muted, shiny_mode, bgm_override);
        return;
    }

    if args.iter().any(|a| a == "--showcase" || a == "--wallpaper") {
        let words: Vec<&str> = args.iter().enumerate()
            .filter(|(idx, s)| Some(*idx) != bgm_consumed_idx && !s.starts_with('-'))
            .map(|(_, s)| s.as_str())
            .collect();
        let query = if words.is_empty() { None } else { Some(words.join("-")) };
        showcase::run_showcase_mode(query.as_deref(), shiny_mode, hd_mode, play_audio, bgm_override);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--battle" || a == "--fight") {
        let rest: Vec<&str> = args.iter().enumerate()
            .skip(pos + 1)
            .filter(|(idx, s)| Some(*idx) != bgm_consumed_idx && (*s == "--box" || !s.starts_with('-')))
            .map(|(_, s)| s.as_str())
            .collect();
        battle::run_fight_mode(rest.first().copied(), rest.get(1).copied(), muted, shiny_mode, bgm_override);
        return;
    }

    if args.iter().any(|a| a == "--quiz" || a == "-q") { modes::run_quiz_mode(play_audio); return; }
    if args.iter().any(|a| a == "--box" || a == "-b") { modes::show_box(); return; }
    if args.iter().any(|a| a == "--daily") { modes::run_daily_mode(play_audio, hd_mode); return; }

    if let Some(pos) = args.iter().position(|a| a == "--calc") {
        if pos + 3 < args.len() { modes::run_calc_mode(&args[pos + 1], &args[pos + 2], &args[pos + 3]); return; }
        eprintln!("  {}", "Usage: pokefact --calc mewtwo-mega-x \"close combat\" charizard-gmax".red()); return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--type") {
        let t_args: Vec<String> = args[pos + 1..].iter().take_while(|a| !a.starts_with('-')).cloned().collect();
        modes::run_type_sandbox(&t_args);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--fetch") {
        modes::run_fetch_mode(args.get(pos + 1).filter(|a| !a.starts_with('-')).cloned());
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--banner") {
        modes::run_banner_mode(args.get(pos + 1).filter(|a| !a.starts_with('-')).cloned());
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--vs") {
        let left: Vec<&str> = args[..pos].iter().enumerate()
            .filter(|(idx, a)| Some(*idx) != bgm_consumed_idx && !a.starts_with('-'))
            .map(|(_, s)| s.as_str()).collect();
        let right: Vec<&str> = args[pos + 1..].iter().enumerate()
            .filter(|(off, a)| Some(pos + 1 + *off) != bgm_consumed_idx && !a.starts_with('-'))
            .map(|(_, s)| s.as_str()).collect();
        let (p1, p2) = if !left.is_empty() && !right.is_empty() {
            (left.join("-"), right.join("-"))
        } else if right.len() >= 2 {
            (right[0].to_string(), right[1..].join("-"))
        } else {
            eprintln!("  {}", "Usage: pokefact <p1> --vs <p2> [--animate] [--infi] [--shiny] [-hd] [-a]".red());
            return;
        };
        vs::run_vs_mode(&p1, &p2, play_audio, do_animate, do_infi, shiny_mode, hd_mode);
        return;
    }

    if bgm_present {
        audio::run_jukebox_mode(bgm_val.as_deref());
        return;
    }

    let (mut words, mut id_only, mut i) = (Vec::new(), None, 0);
    while i < args.len() {
        if Some(i) == bgm_consumed_idx { i += 1; continue; }
        match args[i].as_str() {
            "-i" | "--id" => {
                if let Some(v) = args.get(i + 1) {
                    if v.chars().all(|c| c.is_ascii_digit()) { id_only = Some(v.clone()); }
                    else { eprintln!("  -i expects a numeric National Dex ID."); std::process::exit(1); }
                    i += 2; continue;
                }
            }
            "-p" | "--pokemon" => {
                i += 1;
                while i < args.len() && !args[i].starts_with('-') { words.push(args[i].clone()); i += 1; }
                continue;
            }
            s if s.starts_with('-') => {}
            other => words.push(other.to_string()),
        }
        i += 1;
    }

    let query_opt = id_only.or_else(|| if words.is_empty() { None } else { Some(words.join("-")) });
    let is_random = query_opt.is_none();
    let query = query_opt.unwrap_or_else(|| ((rand_seed() % 1025) + 1).to_string());
    if query.eq_ignore_ascii_case("missingno") || query == "0" { modes::trigger_missingno(); return; }

    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::default_spinner().tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏").template("{spinner:.cyan} Fetching '{msg}'...").unwrap());
    pb.set_message(query.clone());
    pb.enable_steady_tick(Duration::from_millis(80));

    let Some(data) = fetch_pokemon(&query, force_refresh) else {
        pb.finish_and_clear();
        eprintln!("  Pokemon '{}' not found. Tip: check forms with 'pokefact <name>' first.", query);
        std::process::exit(1);
    };
    pb.finish_and_clear();

    if do_animate {
        graphics::play_animated_sprite(&data, do_infi, shiny_mode);
    } else {
        display_pokemon(&data, is_random && rand_seed() % 25 == 0, if show_all { 200 } else { 25 }, play_audio, hd_mode);
    }

    if do_export { graphics::export_pokemon_card(&data, export_dest.as_deref()); }
    if do_catch { modes::catch_pokemon(&data); }
}
