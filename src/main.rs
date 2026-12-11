#![recursion_limit = "256"]

mod audio;
mod battle;
mod graphics;
mod modes;
mod net;
mod showcase;
mod vs;

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use colored::*;
use image::GenericImageView;
use indicatif::{ProgressBar, ProgressStyle};
use regex::Regex;
#[cfg(not(target_os = "android"))]
use rodio::{Decoder, OutputStream, Sink};
use serde_json::Value;

pub type Rgb = (u8, u8, u8);

#[derive(Clone, Copy)]
pub struct Theme {
    pub primary: Rgb,
    pub secondary: Rgb,
}

pub trait Capitalize {
    fn capitalize(&self) -> String;
}

impl Capitalize for str {
    fn capitalize(&self) -> String {
        let mut c = self.chars();
        match c.next() {
            None => String::new(),
            Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
        }
    }
}

pub fn type_rgb(t: &str) -> Rgb {
    if graphics::is_gb_palette() {
        return (155, 188, 15);
    }
    match t.to_lowercase().as_str() {
        "normal" => (180, 180, 155),
        "fire" => (255, 105, 50),
        "water" => (70, 155, 255),
        "electric" => (255, 215, 45),
        "grass" => (95, 210, 95),
        "ice" => (120, 230, 245),
        "fighting" => (220, 70, 60),
        "poison" => (185, 80, 225),
        "ground" => (225, 185, 105),
        "flying" => (155, 170, 255),
        "psychic" => (255, 95, 155),
        "bug" => (165, 195, 45),
        "rock" => (195, 170, 90),
        "ghost" => (145, 105, 235),
        "dragon" => (125, 90, 255),
        "dark" => (135, 110, 95),
        "steel" => (180, 195, 215),
        "fairy" => (255, 150, 205),
        _ => (110, 220, 255),
    }
}

pub fn theme_for_types(types: &[String]) -> Theme {
    if graphics::is_gb_palette() {
        return Theme {
            primary: (155, 188, 15),
            secondary: (139, 172, 15),
        };
    }
    let p = types.first().map(|t| type_rgb(t)).unwrap_or((110, 220, 255));
    let s = types.get(1).map(|t| type_rgb(t)).unwrap_or((
        p.0.saturating_add(45),
        p.1.saturating_add(45),
        p.2.saturating_add(45),
    ));
    Theme { primary: p, secondary: s }
}

pub fn term_dims() -> (usize, usize) {
    crossterm::terminal::size()
        .map(|(w, h)| ((w as usize).max(36), (h as usize).max(14)))
        .or_else(|_| {
            terminal_size::terminal_size()
                .map(|(terminal_size::Width(w), terminal_size::Height(h))| {
                    ((w as usize).max(36), (h as usize).max(14))
                })
                .ok_or(())
        })
        .unwrap_or((112, 32))
}

pub fn term_width() -> usize {
    term_dims().0
}

fn char_display_width(c: char) -> usize {
    let u = c as u32;
    if u == 0 || c.is_control() {
        return 0;
    }
    if matches!(
        u,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    if matches!(
        u,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1B000..=0x1B16F
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        return 2;
    }
    1
}

pub fn display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

fn truncate_width(s: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = char_display_width(ch);
        if w + cw > max_width {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out
}

pub fn pad_right(s: &str, width: usize) -> String {
    let cut = truncate_width(s, width);
    let len = display_width(&cut);
    if len >= width {
        cut
    } else {
        format!("{}{}", cut, " ".repeat(width - len))
    }
}

pub fn pad_left(s: &str, width: usize) -> String {
    let cut = truncate_width(s, width);
    let len = display_width(&cut);
    if len >= width {
        cut
    } else {
        format!("{}{}", " ".repeat(width - len), cut)
    }
}

pub fn center_str(s: &str, width: usize) -> String {
    let cut = truncate_width(s, width);
    let len = display_width(&cut);
    if len >= width {
        return cut;
    }
    let left = (width - len) / 2;
    format!("{}{}{}", " ".repeat(left), cut, " ".repeat(width - len - left))
}

pub fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(12);
    let (mut lines, mut current, mut cur_w) = (Vec::new(), String::new(), 0usize);
    for word in text.split_whitespace() {
        let ww = display_width(word);
        if ww > max_width {
            if !current.is_empty() {
                lines.push(current);
                current = String::new();
                cur_w = 0;
            }
            for ch in word.chars() {
                let cw = char_display_width(ch);
                if cur_w + cw > max_width && !current.is_empty() {
                    lines.push(current);
                    current = String::new();
                    cur_w = 0;
                }
                current.push(ch);
                cur_w += cw;
            }
            continue;
        }
        if current.is_empty() {
            current.push_str(word);
            cur_w = ww;
        } else if cur_w + 1 + ww <= max_width {
            current.push(' ');
            current.push_str(word);
            cur_w += 1 + ww;
        } else {
            lines.push(current);
            current = word.to_string();
            cur_w = ww;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn title_case_slug(s: &str) -> String {
    s.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| w.capitalize())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn normalize_form_query(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .to_lowercase()
        .replace('é', "e")
        .replace(['\'', '.', ':'], "")
        .replace(['_', ' '], "-");
    let parts: Vec<&str> = cleaned.split('-').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() == 1 {
        let s = parts[0];
        if let Some(rest) = s.strip_suffix("megax") {
            if !rest.is_empty() {
                return format!("{}-mega-x", rest);
            }
        }
        if let Some(rest) = s.strip_suffix("megay") {
            if !rest.is_empty() {
                return format!("{}-mega-y", rest);
            }
        }
        return s.to_string();
    }

    let joined = parts.join("-");
    match joined.as_str() {
        "ash-greninja" | "greninja-ash" => return "greninja-battle-bond".into(),
        "dusk-mane-necrozma" | "necrozma-dusk-mane" | "necrozma-duskmane" | "dusk-necrozma" => {
            return "necrozma-dusk".into()
        }
        "dawn-wings-necrozma" | "necrozma-dawn-wings" | "necrozma-dawnwings" | "dawn-necrozma" => {
            return "necrozma-dawn".into()
        }
        "ultra-necrozma" | "necrozma-ultra" => return "necrozma-ultra".into(),
        "ice-rider-calyrex" | "calyrex-ice-rider" | "ice-calyrex" => return "calyrex-ice".into(),
        "shadow-rider-calyrex" | "calyrex-shadow-rider" | "shadow-calyrex" => {
            return "calyrex-shadow".into()
        }
        "black-kyurem" | "kyurem-black" => return "kyurem-black".into(),
        "white-kyurem" | "kyurem-white" => return "kyurem-white".into(),
        "eternamax-eternatus" | "eternatus-eternamax" => return "eternatus-eternamax".into(),
        "rapid-strike-urshifu" | "urshifu-rapid-strike" => return "urshifu-rapid-strike".into(),
        "single-strike-urshifu" | "urshifu-single-strike" => return "urshifu-single-strike".into(),
        "gmax-rapid-strike-urshifu" | "urshifu-gmax-rapid" => {
            return "urshifu-rapid-strike-gmax".into()
        }
        "gmax-single-strike-urshifu" | "urshifu-gmax" => {
            return "urshifu-single-strike-gmax".into()
        }
        "bloodmoon-ursaluna" | "ursaluna-bloodmoon" => return "ursaluna-bloodmoon".into(),
        "sky-shaymin" | "shaymin-sky" => return "shaymin-sky".into(),
        "unbound-hoopa" | "hoopa-unbound" => return "hoopa-unbound".into(),
        "complete-zygarde" | "100-zygarde" | "zygarde-100" => return "zygarde-complete".into(),
        "10-zygarde" | "zygarde-10" => return "zygarde-10".into(),
        "attack-deoxys" => return "deoxys-attack".into(),
        "defense-deoxys" => return "deoxys-defense".into(),
        "speed-deoxys" => return "deoxys-speed".into(),
        _ => {}
    }

    let has_mega = parts.iter().any(|&p| matches!(p, "mega" | "megax" | "megay"));
    if has_mega {
        let mut xy: Option<&str> = None;
        let mut base_parts: Vec<&str> = Vec::new();
        for &p in &parts {
            match p {
                "mega" => {}
                "megax" => xy = Some("x"),
                "megay" => xy = Some("y"),
                "x" | "y" => xy = Some(p),
                other => base_parts.push(other),
            }
        }
        if !base_parts.is_empty() {
            let base = base_parts.join("-");
            return match xy {
                Some(v) => format!("{}-mega-{}", base, v),
                None => format!("{}-mega", base),
            };
        }
    }

    let modifiers: &[(&[&str], &str)] = &[
        (&["gmax", "gigantamax"], "gmax"),
        (&["alola", "alolan"], "alola"),
        (&["galar", "galarian"], "galar"),
        (&["hisui", "hisuian"], "hisui"),
        (&["paldea", "paldean"], "paldea"),
        (&["primal"], "primal"),
        (&["origin"], "origin"),
        (&["crowned"], "crowned"),
        (&["therian"], "therian"),
    ];
    for &(aliases, canon) in modifiers {
        if aliases.contains(&parts[0]) && parts.len() >= 2 {
            return format!("{}-{}", parts[1..].join("-"), canon);
        }
        if aliases.contains(parts.last().unwrap()) && parts.len() >= 2 {
            return format!("{}-{}", parts[..parts.len() - 1].join("-"), canon);
        }
    }

    if let Some(rest) = joined.strip_suffix("-megax") {
        return format!("{}-mega-x", rest);
    }
    if let Some(rest) = joined.strip_suffix("-megay") {
        return format!("{}-mega-y", rest);
    }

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
        "-complete", "-10", "-resolute", "-pirouette", "-bloodmoon",
    ] {
        if let Some(base) = s.strip_suffix(suf) {
            let b: String = base.chars().filter(|c| c.is_alphanumeric()).collect();
            return format!("{}{}", b, suf);
        }
    }
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

pub fn gmax_signature_move(raw_slug: &str, primary_type: &str) -> Option<(&'static str, &'static str, i32)> {
    if !raw_slug.ends_with("-gmax") {
        return None;
    }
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
            "fire" => ("Max Flare", "Fire", 140),
            "water" => ("Max Geyser", "Water", 140),
            "grass" => ("Max Overgrowth", "Grass", 140),
            "electric" => ("Max Lightning", "Electric", 140),
            "dragon" => ("Max Wyrmwind", "Dragon", 140),
            "ghost" => ("Max Phantasm", "Ghost", 140),
            "dark" => ("Max Darkness", "Dark", 140),
            "steel" => ("Max Steelspike", "Steel", 140),
            "fairy" => ("Max Starfall", "Fairy", 140),
            "fighting" => ("Max Knuckle", "Fighting", 130),
            "psychic" => ("Max Mindstorm", "Psychic", 140),
            "ground" => ("Max Quake", "Ground", 140),
            "rock" => ("Max Rockfall", "Rock", 140),
            "ice" => ("Max Hailstorm", "Ice", 140),
            "flying" => ("Max Airstream", "Flying", 140),
            "poison" => ("Max Ooze", "Poison", 130),
            "bug" => ("Max Flutterby", "Bug", 140),
            _ => ("Max Strike", "Normal", 140),
        },
    };
    Some(res)
}

fn cache_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_cache.json");
    d
}

fn names_cache_path() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_names.json");
    d
}

fn cries_dir() -> PathBuf {
    let mut d = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    d.push(".pokefact_cries");
    let _ = fs::create_dir_all(&d);
    d
}

fn load_cache(query: &str) -> Option<Value> {
    serde_json::from_str::<Value>(&fs::read_to_string(cache_path()).ok()?)
        .ok()?
        .get(query)
        .cloned()
}

fn save_cache(query: &str, data: &Value) {
    let path = cache_path();
    let mut cache = fs::read_to_string(&path)
        .ok()
        .and_then(|c| serde_json::from_str::<Value>(&c).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = cache.as_object_mut() {
        obj.insert(query.to_string(), data.clone());
    }
    let _ = fs::write(path, serde_json::to_string(&cache).unwrap_or_default());
}

fn http_get_json(url: &str) -> Option<Value> {
    for _ in 0..2 {
        if let Ok(r) = ureq::get(url).set("User-Agent", "pokefact/1.0").call() {
            if let Ok(j) = r.into_json::<Value>() {
                return Some(j);
            }
        }
    }
    None
}

pub fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    if url.is_empty() {
        return None;
    }
    for _ in 0..2 {
        if let Ok(resp) = ureq::get(url).set("User-Agent", "pokefact/1.0").call() {
            let mut bytes = Vec::new();
            if resp.into_reader().read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

pub fn spawn_play_cry(id: i64, name: String, cry_url: String) -> Option<thread::JoinHandle<()>> {
    Some(thread::spawn(move || {
        let slug = showdown_slug(&name);
        let (mp3, ogg) = (
            cries_dir().join(format!("{}.mp3", id)),
            cries_dir().join(format!("{}.ogg", id)),
        );
        let audio_file = if mp3.exists() {
            Some(mp3)
        } else if let Some(b) =
            fetch_bytes(&format!("https://play.pokemonshowdown.com/audio/cries/{}.mp3", slug))
        {
            let _ = fs::write(&mp3, &b);
            Some(mp3)
        } else if !cry_url.is_empty() && ogg.exists() {
            Some(ogg)
        } else if !cry_url.is_empty() {
            fetch_bytes(&cry_url).map(|b| {
                let _ = fs::write(&ogg, &b);
                ogg
            })
        } else {
            None
        };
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
                if let Ok(st) = Command::new(bin)
                    .args(*args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                {
                    if st.success() {
                        return;
                    }
                }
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
    for i in 0..=m {
        dp[i][0] = i;
    }
    for j in 0..=n {
        dp[0][j] = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + usize::from(ac[i - 1] != bc[j - 1]));
        }
    }
    dp[m][n]
}

pub fn fuzzy_match(guess: &str, target: &str) -> (usize, f32) {
    let norm = |s: &str| -> String { s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect() };
    let (g, t) = (norm(guess), norm(target));
    if g.is_empty() || t.is_empty() {
        return (t.len(), 0.0);
    }
    let dist = levenshtein(&g, &t);
    (dist, (1.0 - (dist as f32 / g.len().max(t.len()) as f32)).max(0.0))
}

fn autocorrect_name(query: &str) -> Option<String> {
    if query.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let path = names_cache_path();
    let names: Vec<String> = if let Ok(c) = fs::read_to_string(&path) {
        serde_json::from_str(&c).unwrap_or_default()
    } else {
        let json = http_get_json("https://pokeapi.co/api/v2/pokemon?limit=1400")?;
        let list: Vec<String> = json["results"]
            .as_array()?
            .iter()
            .filter_map(|r| r["name"].as_str().map(String::from))
            .collect();
        let _ = fs::write(path, serde_json::to_string(&list).unwrap_or_default());
        list
    };
    let mut best: Option<(String, f32)> = None;
    for candidate in names {
        let (dist, sim) = fuzzy_match(query, &candidate);
        if sim >= 0.68 && dist <= 3 && best.as_ref().map(|(_, s)| sim > *s).unwrap_or(true) {
            best = Some((candidate, sim));
        }
    }
    best.map(|(n, _)| n)
}

pub fn defensive_multipliers(types: &[String]) -> HashMap<&'static str, f32> {
    let all = [
        "Normal", "Fire", "Water", "Electric", "Grass", "Ice", "Fighting", "Poison", "Ground",
        "Flying", "Psychic", "Bug", "Rock", "Ghost", "Dragon", "Dark", "Steel", "Fairy",
    ];
    let mut mults: HashMap<&str, f32> = all.iter().map(|&t| (t, 1.0)).collect();
    for def_t in types {
        let (weak, resist, immune): (&[&str], &[&str], &[&str]) = match def_t.to_lowercase().as_str() {
            "normal" => (&["Fighting"], &[], &["Ghost"]),
            "fire" => (&["Water", "Ground", "Rock"], &["Fire", "Grass", "Ice", "Bug", "Steel", "Fairy"], &[]),
            "water" => (&["Electric", "Grass"], &["Fire", "Water", "Ice", "Steel"], &[]),
            "electric" => (&["Ground"], &["Electric", "Flying", "Steel"], &[]),
            "grass" => (&["Fire", "Ice", "Poison", "Flying", "Bug"], &["Water", "Electric", "Grass", "Ground"], &[]),
            "ice" => (&["Fire", "Fighting", "Rock", "Steel"], &["Ice"], &[]),
            "fighting" => (&["Flying", "Psychic", "Fairy"], &["Bug", "Rock", "Dark"], &[]),
            "poison" => (&["Ground", "Psychic"], &["Grass", "Fighting", "Poison", "Bug", "Fairy"], &[]),
            "ground" => (&["Water", "Grass", "Ice"], &["Poison", "Rock"], &["Electric"]),
            "flying" => (&["Electric", "Ice", "Rock"], &["Grass", "Fighting", "Bug"], &["Ground"]),
            "psychic" => (&["Bug", "Ghost", "Dark"], &["Fighting", "Psychic"], &[]),
            "bug" => (&["Fire", "Flying", "Rock"], &["Grass", "Fighting", "Ground"], &[]),
            "rock" => (&["Water", "Grass", "Fighting", "Ground", "Steel"], &["Normal", "Fire", "Poison", "Flying"], &[]),
            "ghost" => (&["Ghost", "Dark"], &["Poison", "Bug"], &["Normal", "Fighting"]),
            "dragon" => (&["Ice", "Dragon", "Fairy"], &["Fire", "Water", "Electric", "Grass"], &[]),
            "dark" => (&["Fighting", "Bug", "Fairy"], &["Ghost", "Dark"], &["Psychic"]),
            "steel" => (&["Fire", "Fighting", "Ground"], &["Normal", "Grass", "Ice", "Flying", "Psychic", "Bug", "Rock", "Dragon", "Steel", "Fairy"], &["Poison"]),
            "fairy" => (&["Poison", "Steel"], &["Fighting", "Bug", "Dark"], &["Dragon"]),
            _ => (&[], &[], &[]),
        };
        for &w in weak { *mults.entry(w).or_insert(1.0) *= 2.0; }
        for &r in resist { *mults.entry(r).or_insert(1.0) *= 0.5; }
        for &i in immune { *mults.entry(i).or_insert(1.0) *= 0.0; }
    }
    mults
}

pub fn type_matchups(types: &[String]) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let all = [
        "Normal", "Fire", "Water", "Electric", "Grass", "Ice", "Fighting", "Poison", "Ground",
        "Flying", "Psychic", "Bug", "Rock", "Ghost", "Dragon", "Dark", "Steel", "Fairy",
    ];
    let mults = defensive_multipliers(types);
    let (mut x4, mut x2, mut h, mut q, mut imm) = (vec![], vec![], vec![], vec![], vec![]);
    for &t in &all {
        let m = mults[t];
        if m >= 3.9 { x4.push(t.into()); }
        else if m >= 1.9 { x2.push(t.into()); }
        else if m == 0.0 { imm.push(t.into()); }
        else if m <= 0.26 { q.push(t.into()); }
        else if m <= 0.51 { h.push(t.into()); }
    }
    (x4, x2, h, q, imm)
}

fn ability_defensive_note(ab_clean: &str) -> Option<&'static str> {
    match ab_clean.to_lowercase().as_str() {
        "levitate" => Some("Levitate -> 0x Ground"),
        "earth eater" => Some("Earth Eater -> 0x Ground (heals)"),
        "wonder guard" => Some("Wonder Guard -> immune to non-super-effective hits"),
        "flash fire" => Some("Flash Fire -> 0x Fire"),
        "well-baked body" => Some("Well-Baked Body -> 0x Fire"),
        "water absorb" => Some("Water Absorb -> 0x Water (heals)"),
        "storm drain" => Some("Storm Drain -> 0x Water"),
        "dry skin" => Some("Dry Skin -> 0x Water, 1.25x Fire"),
        "volt absorb" => Some("Volt Absorb -> 0x Electric (heals)"),
        "lightning rod" => Some("Lightning Rod -> 0x Electric"),
        "motor drive" => Some("Motor Drive -> 0x Electric"),
        "sap sipper" => Some("Sap Sipper -> 0x Grass"),
        "thick fat" => Some("Thick Fat -> 0.5x Fire & Ice"),
        "heatproof" => Some("Heatproof -> 0.5x Fire"),
        "water bubble" => Some("Water Bubble -> 0.5x Fire"),
        "purifying salt" => Some("Purifying Salt -> 0.5x Ghost"),
        "fluffy" => Some("Fluffy -> 2x Fire"),
        "filter" | "solid rock" | "prism armor" => Some("Reduces super-effective hits by 25%"),
        _ => None,
    }
}

fn effective_type_matchups(
    types: &[String],
    abilities: &[String],
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let all = [
        "Normal", "Fire", "Water", "Electric", "Grass", "Ice", "Fighting", "Poison", "Ground",
        "Flying", "Psychic", "Bug", "Rock", "Ghost", "Dragon", "Dark", "Steel", "Fairy",
    ];
    let mut mults = defensive_multipliers(types);
    let mut ab_notes: Vec<String> = Vec::new();

    if abilities.len() == 1 {
        let ab_clean = abilities[0].replace(" (Hidden)", "");
        let ab_low = ab_clean.to_lowercase();
        match ab_low.as_str() {
            "levitate" | "earth eater" => { mults.insert("Ground", 0.0); }
            "flash fire" | "well-baked body" => { mults.insert("Fire", 0.0); }
            "water absorb" | "storm drain" => { mults.insert("Water", 0.0); }
            "dry skin" => {
                mults.insert("Water", 0.0);
                if let Some(v) = mults.get_mut("Fire") { *v *= 1.25; }
            }
            "volt absorb" | "lightning rod" | "motor drive" => { mults.insert("Electric", 0.0); }
            "sap sipper" => { mults.insert("Grass", 0.0); }
            "thick fat" => {
                if let Some(v) = mults.get_mut("Fire") { *v *= 0.5; }
                if let Some(v) = mults.get_mut("Ice") { *v *= 0.5; }
            }
            "heatproof" | "water bubble" => {
                if let Some(v) = mults.get_mut("Fire") { *v *= 0.5; }
            }
            "purifying salt" => {
                if let Some(v) = mults.get_mut("Ghost") { *v *= 0.5; }
            }
            "fluffy" => {
                if let Some(v) = mults.get_mut("Fire") { *v *= 2.0; }
            }
            "wonder guard" => {
                for &t in &all {
                    if mults[t] < 1.9 { mults.insert(t, 0.0); }
                }
            }
            _ => {}
        }
        if let Some(note) = ability_defensive_note(&ab_clean) {
            ab_notes.push(format!("{} (applied)", note));
        }
    } else {
        for raw_ab in abilities {
            let clean = raw_ab.replace(" (Hidden)", "");
            if let Some(note) = ability_defensive_note(&clean) {
                let s = if raw_ab.contains("(Hidden)") {
                    format!("{} [Hidden]", note)
                } else {
                    note.to_string()
                };
                if !ab_notes.contains(&s) {
                    ab_notes.push(s);
                }
            }
        }
    }

    let (mut x4, mut x2, mut h, mut q, mut imm) = (vec![], vec![], vec![], vec![], vec![]);
    for &t in &all {
        let m = mults[t];
        if m >= 3.9 { x4.push(t.into()); }
        else if m >= 1.9 { x2.push(t.into()); }
        else if m == 0.0 { imm.push(t.into()); }
        else if m <= 0.26 { q.push(t.into()); }
        else if m <= 0.51 { h.push(t.into()); }
    }
    (x4, x2, h, q, imm, ab_notes)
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
    stats
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(key))
        .map(|(_, v)| *v)
        .unwrap_or(0)
}

pub fn detect_archetype(stats: &[(String, i32)]) -> &'static str {
    let (hp, atk, def, spa, spd, spe) = (
        get_stat(stats, "HP"),
        get_stat(stats, "Attack"),
        get_stat(stats, "Defense"),
        get_stat(stats, "Sp. Atk"),
        get_stat(stats, "Sp. Def"),
        get_stat(stats, "Speed"),
    );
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
    let (fg, bg): (Rgb, Rgb) = if graphics::is_gb_palette() {
        let f = if pct > 0.5 { (155, 188, 15) } else if pct > 0.25 { (139, 172, 15) } else { (48, 98, 48) };
        (f, (15, 56, 15))
    } else {
        let f = if pct > 0.5 { (85, 235, 115) } else if pct > 0.25 { (255, 210, 65) } else { (255, 75, 75) };
        (f, (55, 55, 65))
    };
    format!(
        "[{}{}]",
        "█".repeat(filled).truecolor(fg.0, fg.1, fg.2),
        "░".repeat(width - filled).truecolor(bg.0, bg.1, bg.2)
    )
}

fn stat_bar_colored(val: i32, bar_len: usize) -> String {
    let filled = ((val as f32 / 255.0) * bar_len as f32).round().min(bar_len as f32) as usize;
    let (fg, bg): (Rgb, Rgb) = if graphics::is_gb_palette() {
        let f = if val >= 100 { (155, 188, 15) } else if val >= 65 { (139, 172, 15) } else { (48, 98, 48) };
        (f, (15, 56, 15))
    } else {
        let f = if val >= 120 { (80, 240, 255) } else if val >= 95 { (90, 235, 115) } else if val >= 65 { (255, 210, 75) } else { (255, 95, 95) };
        (f, (65, 65, 75))
    };
    format!(
        "{}{}",
        "█".repeat(filled).truecolor(fg.0, fg.1, fg.2),
        "░".repeat(bar_len - filled).truecolor(bg.0, bg.1, bg.2)
    )
}

fn stat_tier_tag(val: i32) -> (&'static str, Rgb) {
    if graphics::is_gb_palette() {
        let tag = if val >= 130 { "[MYTHIC]" } else if val >= 100 { "[ELITE]" } else if val >= 75 { "[SOLID]" } else if val >= 50 { "[AVG]" } else { "[LOW]" };
        return (tag, (139, 172, 15));
    }
    if val >= 130 { ("[MYTHIC]", (80, 240, 255)) }
    else if val >= 100 { ("[ELITE]", (90, 235, 115)) }
    else if val >= 75 { ("[SOLID]", (255, 210, 75)) }
    else if val >= 50 { ("[AVG]", (220, 155, 90)) }
    else { ("[LOW]", (255, 95, 95)) }
}

fn version_group_rank(vg: &str) -> u32 {
    match vg {
        "legends-za" => 28,
        "the-indigo-disk" => 27,
        "the-teal-mask" => 26,
        "scarlet-violet" => 25,
        "legends-arceus" => 24,
        "brilliant-diamond-and-shining-pearl" => 23,
        "the-crown-tundra" => 22,
        "the-isle-of-armor" => 21,
        "sword-shield" => 20,
        "lets-go-pikachu-lets-go-eevee" => 19,
        "ultra-sun-ultra-moon" => 18,
        "sun-moon" => 17,
        "omega-ruby-alpha-sapphire" => 16,
        "x-y" => 15,
        "black-2-white-2" => 14,
        "black-white" => 13,
        "heartgold-soulsilver" => 12,
        "platinum" => 11,
        "diamond-pearl" => 10,
        "emerald" => 9,
        "firered-leafgreen" => 8,
        "ruby-sapphire" => 7,
        "crystal" => 6,
        "gold-silver" => 5,
        "yellow" => 4,
        "red-blue" => 3,
        _ => 1,
    }
}

fn format_evo_trigger(details: &Value) -> String {
    let Some(arr) = details.as_array() else { return String::new(); };
    if arr.is_empty() {
        return String::new();
    }
    let mut options = Vec::new();
    for d in arr {
        let mut parts = Vec::new();
        if let Some(lvl) = d["min_level"].as_i64() { parts.push(format!("Lv. {}", lvl)); }
        if let Some(item) = d["item"]["name"].as_str() { parts.push(title_case_slug(item)); }
        if let Some(held) = d["held_item"]["name"].as_str() { parts.push(format!("Hold {}", title_case_slug(held))); }
        if let Some(hap) = d["min_happiness"].as_i64() { parts.push(format!("Friendship {}", hap)); }
        if let Some(aff) = d["min_affection"].as_i64() { parts.push(format!("Affection {}", aff)); }
        if let Some(bea) = d["min_beauty"].as_i64() { parts.push(format!("Beauty {}", bea)); }
        if let Some(mv) = d["known_move"]["name"].as_str() { parts.push(format!("Know {}", title_case_slug(mv))); }
        if let Some(mt) = d["known_move_type"]["name"].as_str() { parts.push(format!("{} Move", title_case_slug(mt))); }
        if let Some(loc) = d["location"]["name"].as_str() { parts.push(format!("At {}", title_case_slug(loc))); }
        if let Some(ps) = d["party_species"]["name"].as_str() { parts.push(format!("With {} in Party", title_case_slug(ps))); }
        if let Some(pt) = d["party_type"]["name"].as_str() { parts.push(format!("With {} Type in Party", title_case_slug(pt))); }
        if let Some(ts) = d["trade_species"]["name"].as_str() { parts.push(format!("Trade for {}", title_case_slug(ts))); }
        if let Some(g) = d["gender"].as_i64() {
            if g == 1 { parts.push("Female".into()); }
            else if g == 2 { parts.push("Male".into()); }
        }
        if let Some(rps) = d["relative_physical_stats"].as_i64() {
            match rps {
                1 => parts.push("Atk > Def".into()),
                -1 => parts.push("Atk < Def".into()),
                0 => parts.push("Atk = Def".into()),
                _ => {}
            }
        }
        if d["needs_overworld_rain"].as_bool().unwrap_or(false) { parts.push("During Rain".into()); }
        if d["turn_upside_down"].as_bool().unwrap_or(false) { parts.push("Hold Console Upside-Down".into()); }
        if let Some(tod) = d["time_of_day"].as_str().filter(|s| !s.is_empty()) { parts.push(title_case_slug(tod)); }
        match d["trigger"]["name"].as_str() {
            Some("trade") if !parts.iter().any(|p| p.starts_with("Trade")) => parts.push("Trade".into()),
            Some("shed") => parts.push("Empty Party Slot + Poke Ball".into()),
            _ => {}
        }
        if !parts.is_empty() {
            let opt = parts.join(" + ");
            if !options.contains(&opt) {
                options.push(opt);
            }
        }
    }
    if options.is_empty() { "Special".into() } else { options.join(" / ") }
}

fn is_branching_chain(node: &Value) -> bool {
    node["evolves_to"]
        .as_array()
        .map(|c| c.len() > 1 || c.iter().any(is_branching_chain))
        .unwrap_or(false)
}

fn collect_evo_tree(
    node: &Value,
    prefix: &str,
    is_last: bool,
    is_root: bool,
    lines: &mut Vec<String>,
    names: &mut Vec<String>,
) {
    let name = title_case_slug(node["species"]["name"].as_str().unwrap_or("Unknown"));
    names.push(name.clone());
    if is_root {
        lines.push(name);
    } else {
        let trig = format_evo_trigger(&node["evolution_details"]);
        let ts = if trig.is_empty() { String::new() } else { format!(" [{}]", trig) };
        lines.push(format!("{}{}{}{}", prefix, if is_last { "└── " } else { "├── " }, name, ts));
    }
    if let Some(children) = node["evolves_to"].as_array() {
        let next = if is_root { String::new() } else { format!("{}{}", prefix, if is_last { "    " } else { "│   " }) };
        for (idx, child) in children.iter().enumerate() {
            collect_evo_tree(child, &next, idx + 1 == children.len(), false, lines, names);
        }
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
            if first {
                parts.push(nm);
            } else {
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
    if parts.is_empty() {
        return String::new();
    }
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
    if text.len() < 38 {
        return false;
    }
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
        if low.contains(bad) {
            return false;
        }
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
        if next == s {
            break;
        }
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

struct BulbapediaData {
    anime_moves: Vec<String>,
    manga_moves: Vec<String>,
    trivia_and_lore: Vec<String>,
    anime_manga_lore: Vec<String>,
}

fn fetch_bulbapedia(pokemon_name: &str) -> BulbapediaData {
    let (mut anime_moves, mut manga_moves) = (BTreeSet::new(), BTreeSet::new());
    let (mut trivia_and_lore, mut anime_manga_lore) = (Vec::new(), Vec::new());
    let page = pokemon_name.split('-').map(|p| p.capitalize()).collect::<Vec<_>>().join("_");
    let url = format!(
        "https://bulbapedia.bulbagarden.net/w/api.php?action=parse&page={}_(Pok%C3%A9mon)&prop=wikitext&format=json&redirects=1",
        page
    );
    let Some(json) = http_get_json(&url) else {
        return BulbapediaData {
            anime_moves: vec![],
            manga_moves: vec![],
            trivia_and_lore: vec![],
            anime_manga_lore: vec![],
        };
    };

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
        if is_a {
            for cap in re_move.captures_iter(t) {
                if cap[1].trim().len() > 1 { anime_moves.insert(cap[1].trim().into()); }
            }
        } else if is_m {
            for cap in re_move.captures_iter(t) {
                if cap[1].trim().len() > 1 { manga_moves.insert(cap[1].trim().into()); }
            }
        }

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
        {
            continue;
        }

        if is_l && (t.starts_with('*') || t.len() > 45) {
            let cleaned = clean_wikitext(t.trim_start_matches('*').trim());
            if is_clean_fact(&cleaned) {
                let tag = match sec.as_str() {
                    "biology" => "Biology",
                    "trivia" => "Trivia",
                    "origin" | "name origin" => "Origin",
                    _ => "Lore",
                };
                trivia_and_lore.push(format!("[{}] {}", tag, cleaned));
            }
        } else if (is_a || is_m) && t.len() > 50 && anime_manga_lore.len() < 8 {
            let cleaned = clean_wikitext(t.trim_start_matches('*').trim());
            if is_clean_fact(&cleaned) {
                anime_manga_lore.push(format!("[{}] {}", if is_a { "Anime" } else { "Manga" }, cleaned));
            }
        }
    }
    BulbapediaData {
        anime_moves: anime_moves.into_iter().collect(),
        manga_moves: manga_moves.into_iter().collect(),
        trivia_and_lore,
        anime_manga_lore,
    }
}

fn fan_theories(name_lower: &str) -> Vec<&'static str> {
    match name_lower {
        "gengar" => vec!["SHADOW OF CLEFABLE: Gengar mirrors Clefable's silhouette, ears, and spikes, leading to the theory that it is Clefable's shadow."],
        "cubone" | "marowak" => vec!["ORPHANED KANGASKHAN: Cubone's shape and skull closely resemble a baby Kangaskhan wearing its mother's skull."],
        "ditto" => vec!["FAILED MEW CLONE: Ditto shares Mew's 4.0kg weight, color palettes, and exclusive natural access to Transform."],
        "parasect" => vec!["CORDYCEPS HOST: The bug host underneath is dead; the mushroom on its back controls the body."],
        "mimikyu" => vec!["DISGUISED SPIRIT: A scholar who looked beneath its Pikachu rag died of shock."],
        "arceus" => vec!["AVATAR THEORY: The Arceus caught in a Poke Ball is only one fragment lent to observe humanity."],
        _ => vec![],
    }
}

pub fn fetch_pokemon(query: &str, force_refresh: bool) -> Option<Value> {
    let mut key = normalize_form_query(query);
    if key.is_empty() {
        return None;
    }
    if !force_refresh {
        if let Some(cached) = load_cache(&key) {
            if cached.get("art_v").and_then(|v| v.as_i64()) == Some(6) {
                return Some(cached);
            }
        }
    }

    let (pokemon_resp, species_json) =
        if let Some(p_json) = http_get_json(&format!("https://pokeapi.co/api/v2/pokemon/{}", key)) {
            let sp_url = p_json["species"]["url"].as_str()?.to_string();
            let sp_json = http_get_json(&sp_url)?;
            (p_json, sp_json)
        } else if let Some(sp_json) =
            http_get_json(&format!("https://pokeapi.co/api/v2/pokemon-species/{}", key))
        {
            let vars = sp_json["varieties"].as_array()?;
            let def_url = vars
                .iter()
                .find(|v| v["is_default"].as_bool().unwrap_or(false))
                .and_then(|v| v["pokemon"]["url"].as_str())
                .unwrap_or_else(|| vars[0]["pokemon"]["url"].as_str().unwrap());
            let p_json = http_get_json(def_url)?;
            (p_json, sp_json)
        } else if let Some(fixed) = autocorrect_name(&key) {
            println!("  {}", format!("Did you mean '{}'? Loading it...", fixed).yellow().bold());
            key = fixed;
            if !force_refresh {
                if let Some(cached) = load_cache(&key) {
                    if cached.get("art_v").and_then(|v| v.as_i64()) == Some(6) {
                        return Some(cached);
                    }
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
    let display_name = if is_alt_form {
        raw_slug.replace('-', " ").to_uppercase()
    } else {
        species_name.to_uppercase()
    };
    let id = pokemon_resp["id"].as_i64().unwrap_or(species_json["id"].as_i64().unwrap_or(0));
    let dex_id = species_json["id"].as_i64().unwrap_or(id);
    let genus = species_json["genera"]
        .as_array()
        .and_then(|a| a.iter().find(|g| g["language"]["name"].as_str() == Some("en")))
        .and_then(|g| g["genus"].as_str())
        .unwrap_or("Unknown Pokemon")
        .to_string();
    let generation = species_json["generation"]["name"]
        .as_str()
        .unwrap_or("unknown")
        .replace("generation-", "Gen ")
        .to_uppercase();
    let capture_rate = species_json["capture_rate"].as_i64().unwrap_or(0);
    let category_tag = if species_json["is_mythical"].as_bool().unwrap_or(false) {
        "Mythical"
    } else if species_json["is_legendary"].as_bool().unwrap_or(false) {
        "Legendary"
    } else if species_json["is_baby"].as_bool().unwrap_or(false) {
        "Baby"
    } else {
        ""
    };
    let gender_str = match species_json["gender_rate"].as_i64().unwrap_or(-1) {
        -1 => "Genderless".to_string(),
        0 => "100% Male".to_string(),
        8 => "100% Female".to_string(),
        r => format!("{:.1}% Male / {:.1}% Female", (8 - r) as f64 * 12.5, r as f64 * 12.5),
    };
    let egg_groups: Vec<String> = species_json["egg_groups"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|e| {
            let raw = e["name"].as_str()?;
            let label = match raw {
                "no-eggs" => "Undiscovered".to_string(),
                "water1" => "Water 1".to_string(),
                "water2" => "Water 2".to_string(),
                "water3" => "Water 3".to_string(),
                "humanshape" => "Human-Like".to_string(),
                "indeterminate" => "Amorphous".to_string(),
                "ground" => "Field".to_string(),
                "plant" => "Grass".to_string(),
                other => title_case_slug(other),
            };
            Some(label)
        })
        .collect();

    let varieties = species_json["varieties"].as_array()?;
    let default_var_url = varieties
        .iter()
        .find(|v| v["is_default"].as_bool().unwrap_or(false))
        .and_then(|v| v["pokemon"]["url"].as_str())
        .unwrap_or_else(|| varieties[0]["pokemon"]["url"].as_str().unwrap())
        .to_string();
    let evo_url = species_json["evolution_chain"]["url"].as_str().map(String::from);
    let need_base_moves = pokemon_resp["moves"].as_array().map(|a| a.is_empty()).unwrap_or(true);

    let (base_moves_resp, bulba, (evo_chain_str, evo_lines)) = thread::scope(|s| {
        let h_bm = s.spawn(|| if need_base_moves { http_get_json(&default_var_url) } else { None });
        let h_bulba = s.spawn(|| fetch_bulbapedia(&species_name));
        let h_evo = s.spawn(|| {
            if let Some(u) = evo_url {
                if let Some(evo_resp) = http_get_json(&u) {
                    return build_evolution_data(&evo_resp["chain"], &title_case_slug(&species_name));
                }
            }
            let fb = title_case_slug(&species_name);
            (fb.clone(), vec![fb])
        });
        (
            h_bm.join().ok().flatten(),
            h_bulba.join().unwrap_or(BulbapediaData {
                anime_moves: vec![],
                manga_moves: vec![],
                trivia_and_lore: vec![],
                anime_manga_lore: vec![],
            }),
            h_evo.join().unwrap_or_else(|_| {
                let fb = title_case_slug(&species_name);
                (fb.clone(), vec![fb])
            }),
        )
    });

    let (height, weight) = (
        pokemon_resp["height"].as_f64().unwrap_or(0.0) / 10.0,
        pokemon_resp["weight"].as_f64().unwrap_or(0.0) / 10.0,
    );
    let cry_url = pokemon_resp["cries"]["latest"]
        .as_str()
        .or_else(|| pokemon_resp["cries"]["legacy"].as_str())
        .unwrap_or("")
        .to_string();
    let types: Vec<String> = pokemon_resp["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|t| t["type"]["name"].as_str().map(|s| s.capitalize()))
        .collect();
    let abilities: Vec<String> = pokemon_resp["abilities"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|a| {
            let n = title_case_slug(a["ability"]["name"].as_str()?);
            Some(if a["is_hidden"].as_bool().unwrap_or(false) {
                format!("{} (Hidden)", n)
            } else {
                n
            })
        })
        .collect();

    let mut stats: Vec<(String, i32)> = Vec::new();
    let mut ev_parts: Vec<String> = Vec::new();
    for s in pokemon_resp["stats"].as_array().unwrap_or(&vec![]) {
        if let (Some(raw_sn), Some(base)) = (s["stat"]["name"].as_str(), s["base_stat"].as_i64()) {
            let sn = match raw_sn {
                "hp" => "HP".into(),
                "attack" => "Attack".into(),
                "defense" => "Defense".into(),
                "special-attack" => "Sp. Atk".into(),
                "special-defense" => "Sp. Def".into(),
                "speed" => "Speed".into(),
                other => title_case_slug(other),
            };
            let effort = s["effort"].as_i64().unwrap_or(0);
            if effort > 0 {
                ev_parts.push(format!("{} {}", effort, sn));
            }
            stats.push((sn, base as i32));
        }
    }
    let ev_yield = if ev_parts.is_empty() { "None".to_string() } else { ev_parts.join(", ") };

    let moves_src = base_moves_resp.as_ref().unwrap_or(&pokemon_resp);
    let mut best_vg_rank = 0u32;
    let mut best_vg_name = String::new();
    if let Some(moves_arr) = moves_src["moves"].as_array() {
        for m in moves_arr {
            if let Some(details) = m["version_group_details"].as_array() {
                for d in details {
                    if d["move_learn_method"]["name"].as_str() == Some("level-up") {
                        if let Some(vg) = d["version_group"]["name"].as_str() {
                            let rk = version_group_rank(vg);
                            if rk > best_vg_rank {
                                best_vg_rank = rk;
                                best_vg_name = vg.to_string();
                            }
                        }
                    }
                }
            }
        }
    }

    let (mut level_moves, mut tm_moves, mut tutor_moves, mut egg_moves, mut all_learnset) = (
        Vec::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    );
    if let Some(moves_arr) = moves_src["moves"].as_array() {
        for m in moves_arr {
            if let Some(m_slug) = m["move"]["name"].as_str() {
                all_learnset.insert(m_slug.to_string());
                let clean = title_case_slug(m_slug);
                if let Some(details) = m["version_group_details"].as_array() {
                    let mut latest_lvl = None;
                    for d in details {
                        let method = d["move_learn_method"]["name"].as_str();
                        let vg = d["version_group"]["name"].as_str().unwrap_or("");
                        match method {
                            Some("level-up") if best_vg_name.is_empty() || vg == best_vg_name => {
                                latest_lvl = Some(d["level_learned_at"].as_i64().unwrap_or(0));
                            }
                            Some("machine") => { tm_moves.insert(clean.clone()); }
                            Some("tutor") => { tutor_moves.insert(clean.clone()); }
                            Some("egg") => { egg_moves.insert(clean.clone()); }
                            _ => {}
                        }
                    }
                    if let Some(lvl) = latest_lvl {
                        if !level_moves.iter().any(|(_, n)| n == &clean) {
                            level_moves.push((lvl, clean));
                        }
                    }
                }
            }
        }
    }
    level_moves.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let learnset_vg = if best_vg_name.is_empty() { String::new() } else { title_case_slug(&best_vg_name) };

    let sprites = &pokemon_resp["sprites"];
    let normal_sprite = sprites["front_default"].as_str().unwrap_or("").to_string();
    let shiny_sprite = sprites["front_shiny"].as_str().unwrap_or("").to_string();
    let hd_artwork = sprites["other"]["official-artwork"]["front_default"]
        .as_str()
        .or_else(|| sprites["other"]["home"]["front_default"].as_str())
        .unwrap_or(&normal_sprite)
        .to_string();
    let hd_artwork_shiny = sprites["other"]["official-artwork"]["front_shiny"]
        .as_str()
        .or_else(|| sprites["other"]["home"]["front_shiny"].as_str())
        .unwrap_or(&shiny_sprite)
        .to_string();
    let animated_sprite = sprites["versions"]["generation-v"]["black-white"]["animated"]["front_default"]
        .as_str()
        .unwrap_or("")
        .to_string();

    let (mut pokedex_entries, mut raw_dex_short, mut seen_norm) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(entries) = species_json["flavor_text_entries"].as_array() {
        for entry in entries.iter().rev() {
            if entry["language"]["name"].as_str() == Some("en") {
                let text = entry["flavor_text"]
                    .as_str()
                    .unwrap_or("")
                    .replace(['\n', '\r', '\x0c', '\u{00ad}'], " ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let norm: String = text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
                if !text.is_empty() && !seen_norm.contains(&norm) {
                    seen_norm.push(norm);
                    let ver = title_case_slug(entry["version"]["name"].as_str().unwrap_or(""));
                    pokedex_entries.push(format!("[{}] {}", ver, text));
                    if raw_dex_short.len() < 3 {
                        raw_dex_short.push(text);
                    }
                }
            }
        }
    }

    let mut combined_lore = Vec::new();
    for e in &pokedex_entries { combined_lore.push(e.clone()); }
    for e in &bulba.trivia_and_lore { combined_lore.push(e.clone()); }

    let mut form_slugs: Vec<String> = varieties
        .iter()
        .filter_map(|v| v["pokemon"]["name"].as_str().map(String::from))
        .collect();
    let mut forms_gallery: Vec<Value> = Vec::new();
    let mut seen_forms: BTreeSet<String> = BTreeSet::new();
    seen_forms.insert(raw_slug.clone());

    if !is_alt_form {
        let var_urls: Vec<(String, String)> = varieties
            .iter()
            .filter(|v| !v["is_default"].as_bool().unwrap_or(false))
            .filter_map(|v| {
                let vn = v["pokemon"]["name"].as_str()?.to_string();
                let vu = v["pokemon"]["url"].as_str()?.to_string();
                if seen_forms.insert(vn.clone()) { Some((vn, vu)) } else { None }
            })
            .collect();

        for chunk in var_urls.chunks(8) {
            let batch: Vec<Value> = thread::scope(|s| {
                let hs: Vec<_> = chunk
                    .iter()
                    .map(|(vn, vu)| {
                        let (vn, vu) = (vn.clone(), vu.clone());
                        s.spawn(move || {
                            let vj = http_get_json(&vu)?;
                            let sp = &vj["sprites"];
                            let pixel = sp["front_default"]
                                .as_str()
                                .or_else(|| sp["other"]["official-artwork"]["front_default"].as_str())
                                .or_else(|| sp["other"]["home"]["front_default"].as_str())
                                .unwrap_or("")
                                .to_string();
                            let hd = sp["other"]["official-artwork"]["front_default"]
                                .as_str()
                                .or_else(|| sp["other"]["home"]["front_default"].as_str())
                                .or_else(|| sp["front_default"].as_str())
                                .unwrap_or("")
                                .to_string();
                            if pixel.is_empty() && hd.is_empty() {
                                return None;
                            }
                            let pixel_shiny = sp["front_shiny"]
                                .as_str()
                                .or_else(|| sp["other"]["official-artwork"]["front_shiny"].as_str())
                                .unwrap_or(&pixel)
                                .to_string();
                            let hd_shiny = sp["other"]["official-artwork"]["front_shiny"]
                                .as_str()
                                .or_else(|| sp["other"]["home"]["front_shiny"].as_str())
                                .or_else(|| sp["front_shiny"].as_str())
                                .unwrap_or(&hd)
                                .to_string();
                            Some(serde_json::json!({
                                "label": vn.replace('-', " ").to_uppercase(),
                                "slug": vn,
                                "pixel": pixel,
                                "pixel_shiny": pixel_shiny,
                                "hd": hd,
                                "hd_shiny": hd_shiny
                            }))
                        })
                    })
                    .collect();
                hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
            });
            forms_gallery.extend(batch);
        }

        if let Some(pforms) = pokemon_resp["forms"].as_array() {
            if pforms.len() > 1 {
                let cf_urls: Vec<(String, String)> = pforms
                    .iter()
                    .filter_map(|f| {
                        let fnm = f["name"].as_str()?.to_string();
                        let fu = f["url"].as_str()?.to_string();
                        if !form_slugs.contains(&fnm) {
                            form_slugs.push(fnm.clone());
                        }
                        if seen_forms.insert(fnm.clone()) { Some((fnm, fu)) } else { None }
                    })
                    .collect();

                for chunk in cf_urls.chunks(8) {
                    let batch: Vec<Value> = thread::scope(|s| {
                        let hs: Vec<_> = chunk
                            .iter()
                            .map(|(fnm, fu)| {
                                let (fnm, fu) = (fnm.clone(), fu.clone());
                                s.spawn(move || {
                                    let fj = http_get_json(&fu)?;
                                    let sp = &fj["sprites"];
                                    let pixel = sp["front_default"].as_str().unwrap_or("").to_string();
                                    let hd = sp["other"]["official-artwork"]["front_default"]
                                        .as_str()
                                        .or_else(|| sp["other"]["home"]["front_default"].as_str())
                                        .or_else(|| sp["front_default"].as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    if pixel.is_empty() && hd.is_empty() {
                                        return None;
                                    }
                                    let pixel_shiny = sp["front_shiny"].as_str().unwrap_or(&pixel).to_string();
                                    let hd_shiny = sp["other"]["official-artwork"]["front_shiny"]
                                        .as_str()
                                        .or_else(|| sp["other"]["home"]["front_shiny"].as_str())
                                        .or_else(|| sp["front_shiny"].as_str())
                                        .unwrap_or(&hd)
                                        .to_string();
                                    Some(serde_json::json!({
                                        "label": fnm.replace('-', " ").to_uppercase(),
                                        "slug": fnm,
                                        "pixel": pixel,
                                        "pixel_shiny": pixel_shiny,
                                        "hd": hd,
                                        "hd_shiny": hd_shiny
                                    }))
                                })
                            })
                            .collect();
                        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
                    });
                    forms_gallery.extend(batch);
                }
            }
        }
    }

    let compiled = serde_json::json!({
        "art_v": 6,
        "id": dex_id,
        "form_id": id,
        "raw_slug": raw_slug,
        "species": species_name,
        "is_gmax": is_gmax,
        "name": display_name,
        "genus": genus,
        "generation": generation,
        "category_tag": category_tag,
        "capture_rate": capture_rate,
        "gender": gender_str,
        "egg_groups": egg_groups,
        "ev_yield": ev_yield,
        "height": height,
        "weight": weight,
        "cry_url": cry_url,
        "types": types,
        "abilities": abilities,
        "stats": stats,
        "level_moves": level_moves,
        "learnset_vg": learnset_vg,
        "tm_moves": tm_moves.into_iter().collect::<Vec<_>>(),
        "tutor_moves": tutor_moves.into_iter().collect::<Vec<_>>(),
        "egg_moves": egg_moves.into_iter().collect::<Vec<_>>(),
        "all_learnset": all_learnset.into_iter().collect::<Vec<_>>(),
        "anime_moves": bulba.anime_moves,
        "manga_moves": bulba.manga_moves,
        "anime_manga_lore": bulba.anime_manga_lore,
        "normal_sprite": normal_sprite,
        "shiny_sprite": shiny_sprite,
        "hd_artwork": hd_artwork,
        "hd_artwork_shiny": hd_artwork_shiny,
        "animated_sprite": animated_sprite,
        "pokedex_entries": pokedex_entries,
        "bulba_lore": bulba.trivia_and_lore,
        "lore": combined_lore,
        "quiz_clues": raw_dex_short,
        "evolution": evo_chain_str,
        "evo_lines": evo_lines,
        "forms_gallery": forms_gallery,
        "form_slugs": form_slugs
    });

    save_cache(&key, &compiled);
    save_cache(&raw_slug.to_lowercase(), &compiled);
    if !is_alt_form {
        save_cache(&dex_id.to_string(), &compiled);
    }
    Some(compiled)
}

fn push_box_line(out: &mut Vec<String>, margin: &str, content: &str, theme: Theme) {
    let b = "║".truecolor(theme.primary.0, theme.primary.1, theme.primary.2);
    out.push(format!("{}{} {} {}", margin, b, content, b));
}

fn push_wrapped_box_row(
    out: &mut Vec<String>,
    margin: &str,
    label: &str,
    value: &str,
    l_rgb: Rgb,
    v_rgb: Rgb,
    content_w: usize,
    theme: Theme,
) {
    let val_w = content_w.saturating_sub(11);
    let (lr, vr) = if graphics::is_gb_palette() {
        ((155, 188, 15), (139, 172, 15))
    } else {
        (l_rgb, v_rgb)
    };
    for (idx, line) in wrap_text(value, val_w).iter().enumerate() {
        let l = pad_right(if idx == 0 { label } else { "" }, 11)
            .truecolor(lr.0, lr.1, lr.2)
            .bold();
        let v = pad_right(line, val_w).truecolor(vr.0, vr.1, vr.2);
        push_box_line(out, margin, &format!("{}{}", l, v), theme);
    }
}

fn push_move_block(
    out: &mut Vec<String>,
    margin: &str,
    title: &str,
    moves: &[String],
    box_w: usize,
    accent: Rgb,
) {
    if moves.is_empty() {
        return;
    }
    let ac = if graphics::is_gb_palette() { (155, 188, 15) } else { accent };
    let body_c: Rgb = if graphics::is_gb_palette() { (139, 172, 15) } else { (215, 220, 230) };
    out.push(String::new());
    out.push(format!(
        "{}{}",
        margin,
        format!("▸ {} ({})", title, moves.len())
            .truecolor(ac.0, ac.1, ac.2)
            .bold()
    ));
    for line in wrap_text(&moves.join(", "), box_w) {
        out.push(format!("{}{}", margin, line.truecolor(body_c.0, body_c.1, body_c.2)));
    }
}

/// Renders retro 1:1 square-pixel sprite art using the zero-gridline seamless pixel renderer
/// (`1 col = 1 pixel wide`, `1 row = 2 pixels tall`). Keeps native 1:1 Nintendo sprite pixels
/// intact whenever they fit instead of muddying them with fractional scaling.
fn render_dynamic_image(
    img: &image::DynamicImage,
    max_cols: u32,
    max_rows: u32,
    max_upscale: u32,
) -> (usize, Vec<String>) {
    let (cw, ch) = img.dimensions();
    let max_w = max_cols.max(8);
    let max_h = (max_rows.max(4)) * 2;
    let (tw, th) = if cw <= max_w && ch <= max_h {
        let k = (max_w / cw.max(1)).min(max_h / ch.max(1)).max(1).min(max_upscale.max(1));
        (cw * k, (((ch * k) + 1) / 2) * 2)
    } else {
        let sc = (max_w as f32 / cw.max(1) as f32).min(max_h as f32 / ch.max(1) as f32);
        let w = ((cw as f32 * sc).round() as u32).clamp(6, max_w);
        let raw_h = ((ch as f32 * sc).round() as u32).clamp(6, max_h);
        (w, (((raw_h + 1) / 2) * 2).clamp(6, max_h))
    };
    let resized = graphics::resize_pixel_crisp(img, tw, th);
    graphics::render_image_seamless(&resized, false)
}

fn build_sprite_grid_lines(
    sprites: &[(String, usize, Vec<String>)],
    theme: Theme,
    tw: usize,
    box_total: usize,
    cols: usize,
    gap: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    if sprites.is_empty() {
        return out;
    }
    let eff_cols = cols.clamp(1, sprites.len());
    let max_sprite_w = sprites
        .iter()
        .map(|(l, w, _)| (*w).max(display_width(l) + 4))
        .max()
        .unwrap_or(28);
    let cell_w = ((box_total.saturating_sub(gap * eff_cols.saturating_sub(1))) / eff_cols)
        .max(max_sprite_w)
        .min(tw);

    if eff_cols == 1 {
        for (i, (label, sw, lines)) in sprites.iter().enumerate() {
            let c = if i % 2 == 0 { theme.primary } else { theme.secondary };
            let tag = format!("▸ {} ◂", label);
            out.push(center_str(&tag, tw).truecolor(c.0, c.1, c.2).bold().to_string());
            let left_p = " ".repeat(tw.saturating_sub(*sw) / 2);
            for line in lines {
                out.push(format!("{}{}", left_p, line));
            }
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
            let tag = format!("▸ {} ◂", label);
            lbl_row.push_str(&center_str(&tag, cell_w).truecolor(c.0, c.1, c.2).bold().to_string());
            if i + 1 < chunk.len() {
                lbl_row.push_str(&" ".repeat(gap));
            }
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
                    row.push_str(&format!(
                        "{}{}{}",
                        " ".repeat(lp),
                        lines[row_i - top_pad],
                        " ".repeat(cell_w.saturating_sub(*sw + lp))
                    ));
                }
                if ci + 1 < chunk.len() {
                    row.push_str(&" ".repeat(gap));
                }
            }
            out.push(row);
        }
        out.push(String::new());
    }
    out
}

pub fn display_pokemon(
    data: &Value,
    is_wild_shiny: bool,
    max_facts: usize,
    play_audio: bool,
    hd_mode: bool,
) {
    display_pokemon_inner(data, false, is_wild_shiny, max_facts, play_audio, hd_mode);
}

fn display_pokemon_inner(
    data: &Value,
    shiny_only: bool,
    wild_shiny: bool,
    max_facts: usize,
    play_audio: bool,
    hd_mode: bool,
) {
    let name = data["name"].as_str().unwrap_or("UNKNOWN");
    let raw_slug = data["raw_slug"].as_str().unwrap_or(name);
    let id = data["id"].as_i64().unwrap_or(0);
    let audio_handle = if play_audio {
        spawn_play_cry(id, raw_slug.to_string(), data["cry_url"].as_str().unwrap_or("").to_string())
    } else {
        None
    };
    let types: Vec<String> = data["types"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|t| t.as_str().map(String::from))
        .collect();
    let abilities: Vec<String> = data["abilities"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|a| a.as_str().map(String::from))
        .collect();
    let stats: Vec<(String, i32)> = data["stats"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|s| Some((s[0].as_str()?.to_string(), s[1].as_i64()? as i32)))
        .collect();
    let gold_theme = shiny_only || wild_shiny;
    let theme = if graphics::is_gb_palette() {
        Theme { primary: (155, 188, 15), secondary: (139, 172, 15) }
    } else if gold_theme {
        Theme { primary: (255, 215, 70), secondary: (255, 120, 220) }
    } else {
        theme_for_types(&types)
    };
    let (tw, th) = term_dims();
    let box_inner = if tw >= 86 {
        tw.saturating_sub(6).clamp(76, 196)
    } else {
        tw.saturating_sub(4).clamp(30, 82)
    };
    let box_total = box_inner + 2;
    let margin = " ".repeat(if tw > box_total + 2 { (tw - box_total) / 2 } else { 1 });

    let cat_tag = data["category_tag"].as_str().unwrap_or("");
    let cat_badge = if cat_tag.is_empty() { String::new() } else { format!(" [{}]", cat_tag.to_uppercase()) };
    let audio_tag = if play_audio { " [SFX]" } else { "" };
    let hd_tag = if hd_mode { " [HD]" } else if graphics::is_gb_palette() { " [GB]" } else { "" };
    let full_title = format!(
        " No.{:04} {} - {} [{}]{}{}{} ",
        id,
        name,
        data["genus"].as_str().unwrap_or(""),
        data["generation"].as_str().unwrap_or(""),
        cat_badge,
        hd_tag,
        audio_tag
    );
    let short_title = format!(
        " No.{:04} {} [{}]{}{}{} ",
        id,
        name,
        data["generation"].as_str().unwrap_or(""),
        cat_badge,
        hd_tag,
        audio_tag
    );
    let title_str = if display_width(&full_title) <= box_total {
        full_title
    } else if display_width(&short_title) <= box_total {
        short_title
    } else {
        truncate_width(&short_title, box_total)
    };
    let rem = box_total.saturating_sub(display_width(&title_str));
    let banner = format!(
        "{}{}",
        margin,
        format!("{}{}{}", "═".repeat(rem / 2), title_str, "═".repeat(rem - rem / 2))
            .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
            .bold()
    );

    let mut card_lines: Vec<String> = Vec::new();
    let content_w = box_inner - 2;
    card_lines.push(format!(
        "{}{}",
        margin,
        format!("╔{}╗", "═".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
    ));
    push_wrapped_box_row(&mut card_lines, &margin, "TYPE", &types.join(" / "), theme.primary, theme.secondary, content_w, theme);
    push_wrapped_box_row(&mut card_lines, &margin, "ROLE", detect_archetype(&stats), theme.primary, theme.primary, content_w, theme);
    push_wrapped_box_row(&mut card_lines, &margin, "ABILITIES", &abilities.join(", "), theme.primary, (235, 235, 240), content_w, theme);

    let form_slugs: Vec<String> = data["form_slugs"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if form_slugs.len() > 1 {
        push_wrapped_box_row(&mut card_lines, &margin, "FORMS", &form_slugs.join(", "), theme.primary, (255, 215, 110), content_w, theme);
    }

    let evo_lines: Vec<String> = data["evo_lines"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if evo_lines.len() > 1 {
        let val_w = content_w.saturating_sub(11);
        for (idx, line) in evo_lines.iter().enumerate() {
            let l = pad_right(if idx == 0 { "EVOLUTION" } else { "" }, 11)
                .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                .bold();
            let v = pad_right(line, val_w).truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2);
            push_box_line(&mut card_lines, &margin, &format!("{}{}", l, v), theme);
        }
    } else {
        push_wrapped_box_row(&mut card_lines, &margin, "EVOLUTION", data["evolution"].as_str().unwrap_or(""), theme.primary, theme.secondary, content_w, theme);
    }
    push_wrapped_box_row(
        &mut card_lines,
        &margin,
        "SIZE/CATCH",
        &format!(
            "{}m / {}kg | Catch: {}/255",
            data["height"].as_f64().unwrap_or(0.0),
            data["weight"].as_f64().unwrap_or(0.0),
            data["capture_rate"].as_i64().unwrap_or(0)
        ),
        theme.primary,
        (210, 215, 225),
        content_w,
        theme,
    );

    let gender_s = data["gender"].as_str().unwrap_or("");
    let egg_s: String = data["egg_groups"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let ev_s = data["ev_yield"].as_str().unwrap_or("");
    if !gender_s.is_empty() || !egg_s.is_empty() || !ev_s.is_empty() {
        let mut bio_parts = Vec::new();
        if !gender_s.is_empty() { bio_parts.push(gender_s.to_string()); }
        if !egg_s.is_empty() { bio_parts.push(format!("Egg: {}", egg_s)); }
        if !ev_s.is_empty() { bio_parts.push(format!("EV: {}", ev_s)); }
        push_wrapped_box_row(&mut card_lines, &margin, "BREED/EV", &bio_parts.join(" | "), theme.primary, (195, 210, 230), content_w, theme);
    }

    let (x4, x2, h, q, imm, ab_notes) = effective_type_matchups(&types, &abilities);
    card_lines.push(format!(
        "{}{}",
        margin,
        format!("╠{}╣", "═".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
    ));
    if !x4.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "4x WEAK", &x4.join(", "), (255, 70, 70), (255, 110, 110), content_w, theme); }
    if !x2.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "2x WEAK", &x2.join(", "), (255, 145, 80), (255, 180, 120), content_w, theme); }
    if x4.is_empty() && x2.is_empty() {
        push_wrapped_box_row(&mut card_lines, &margin, "WEAKNESS", "None (0 weaknesses)", (90, 235, 115), (145, 240, 175), content_w, theme);
    }
    if !imm.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "0x IMMUNE", &imm.join(", "), (120, 235, 255), (160, 245, 255), content_w, theme); }
    let mut resists: Vec<String> = q.into_iter().map(|r| format!("{} (0.25x)", r)).collect();
    resists.extend(h);
    if !resists.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "RESIST", &resists.join(", "), (95, 230, 130), (145, 235, 170), content_w, theme); }
    if !ab_notes.is_empty() { push_wrapped_box_row(&mut card_lines, &margin, "ABIL MOD", &ab_notes.join(" | "), (160, 215, 255), (195, 230, 255), content_w, theme); }

    card_lines.push(format!(
        "{}{}",
        margin,
        format!("╠{}╣", "═".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
    ));
    let show_tag = content_w >= 34;
    let bar_w = if show_tag { content_w.saturating_sub(23) } else { content_w.saturating_sub(14) };
    let val_rgb: Rgb = if graphics::is_gb_palette() { (155, 188, 15) } else { (255, 230, 120) };
    let mut bst = 0;
    for (s_name, val) in &stats {
        bst += *val;
        let (tag_str, tag_rgb) = stat_tier_tag(*val);
        let row = if show_tag {
            format!(
                "{} {} {} {}",
                pad_right(s_name, 9).truecolor(theme.primary.0, theme.primary.1, theme.primary.2),
                format!("{:>3}", val).truecolor(val_rgb.0, val_rgb.1, val_rgb.2).bold(),
                stat_bar_colored(*val, bar_w),
                pad_right(tag_str, 8).truecolor(tag_rgb.0, tag_rgb.1, tag_rgb.2)
            )
        } else {
            format!(
                "{} {} {}",
                pad_right(s_name, 9).truecolor(theme.primary.0, theme.primary.1, theme.primary.2),
                format!("{:>3}", val).truecolor(val_rgb.0, val_rgb.1, val_rgb.2).bold(),
                stat_bar_colored(*val, bar_w)
            )
        };
        push_box_line(&mut card_lines, &margin, &row, theme);
    }
    let bst_c: Rgb = if graphics::is_gb_palette() { (155, 188, 15) } else { (255, 255, 255) };
    push_box_line(
        &mut card_lines,
        &margin,
        &pad_right(&format!("BASE STAT TOTAL (BST): {}", bst), content_w)
            .truecolor(bst_c.0, bst_c.1, bst_c.2)
            .bold()
            .to_string(),
        theme,
    );
    card_lines.push(format!(
        "{}{}",
        margin,
        format!("╚{}╝", "═".repeat(box_inner)).truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
    ));

    let mut details_lines: Vec<String> = Vec::new();
    if let Some(moves) = data["level_moves"].as_array() {
        if !moves.is_empty() {
            let vg_lbl = data["learnset_vg"].as_str().unwrap_or("");
            let hdr = if vg_lbl.is_empty() {
                format!("▸ NATURAL LEVEL-UP ATTACKS ({})", moves.len())
            } else {
                format!("▸ NATURAL LEVEL-UP ATTACKS ({} — {})", moves.len(), vg_lbl)
            };
            details_lines.push(String::new());
            details_lines.push(format!(
                "{}{}",
                margin,
                hdr.truecolor(theme.primary.0, theme.primary.1, theme.primary.2).bold()
            ));
            let cols = (box_inner / 24).clamp(1, 6);
            let mv_c: Rgb = if graphics::is_gb_palette() { (139, 172, 15) } else { (220, 225, 235) };
            for chunk in moves.chunks(cols) {
                let mut row_s = margin.clone();
                for (i, m) in chunk.iter().enumerate() {
                    let lvl = m[0].as_i64().unwrap_or(0);
                    let lvl_s = if lvl == 0 { "EVO".to_string() } else { format!("L{:02}", lvl) };
                    row_s.push_str(&format!("{} {}", lvl_s, pad_right(m[1].as_str().unwrap_or(""), 17)));
                    if i + 1 < chunk.len() {
                        row_s.push_str(" │ ");
                    }
                }
                details_lines.push(row_s.truecolor(mv_c.0, mv_c.1, mv_c.2).to_string());
            }
        }
    }

    let extract = |k: &str| -> Vec<String> {
        data[k]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect()
    };
    push_move_block(&mut details_lines, &margin, "ANIME & MOVIE ATTACKS", &extract("anime_moves"), box_inner, (255, 210, 80));
    push_move_block(&mut details_lines, &margin, "MANGA ATTACKS", &extract("manga_moves"), box_inner, (255, 130, 210));
    push_move_block(&mut details_lines, &margin, "TM / HM / TR ATTACKS", &extract("tm_moves"), box_inner, theme.secondary);
    push_move_block(&mut details_lines, &margin, "MOVE TUTOR ATTACKS", &extract("tutor_moves"), box_inner, (110, 220, 255));
    push_move_block(&mut details_lines, &margin, "EGG / BREEDING ATTACKS", &extract("egg_moves"), box_inner, (130, 235, 150));

    let sp_low = data["species"].as_str().unwrap_or(name).to_lowercase();
    let theories = fan_theories(&sp_low);
    if !theories.is_empty() {
        let tc: Rgb = if graphics::is_gb_palette() { (155, 188, 15) } else { (255, 110, 175) };
        details_lines.push(String::new());
        details_lines.push(format!("{}{}", margin, "▸ FAN THEORIES & LORE".truecolor(tc.0, tc.1, tc.2).bold()));
        for (i, th) in theories.iter().enumerate() {
            for (wi, wl) in wrap_text(th, box_inner.saturating_sub(4)).iter().enumerate() {
                if wi == 0 {
                    details_lines.push(format!(
                        "{}{}. {}",
                        margin,
                        (i + 1).to_string().truecolor(tc.0, tc.1, tc.2).bold(),
                        wl.italic()
                    ));
                } else {
                    details_lines.push(format!("{}   {}", margin, wl.italic()));
                }
            }
        }
    }

    let dex_entries = extract("pokedex_entries");
    let bulba_lore = extract("bulba_lore");
    if !dex_entries.is_empty() {
        details_lines.push(String::new());
        details_lines.push(format!(
            "{}{}",
            margin,
            format!("▸ OFFICIAL POKEDEX ENTRIES ({})", dex_entries.len().min(max_facts))
                .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                .bold()
        ));
        for (i, text) in dex_entries.iter().take(max_facts).enumerate() {
            for (wi, wl) in wrap_text(text, box_inner.saturating_sub(4)).iter().enumerate() {
                if wi == 0 {
                    details_lines.push(format!(
                        "{}{:>2}. {}",
                        margin,
                        (i + 1).to_string().truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2).bold(),
                        wl
                    ));
                } else {
                    details_lines.push(format!("{}    {}", margin, wl));
                }
            }
        }
    }
    if !bulba_lore.is_empty() {
        details_lines.push(String::new());
        details_lines.push(format!(
            "{}{}",
            margin,
            format!("▸ BIOLOGY, ORIGIN & TRIVIA ({})", bulba_lore.len().min(max_facts))
                .truecolor(theme.primary.0, theme.primary.1, theme.primary.2)
                .bold()
        ));
        for (i, text) in bulba_lore.iter().take(max_facts).enumerate() {
            for (wi, wl) in wrap_text(text, box_inner.saturating_sub(4)).iter().enumerate() {
                if wi == 0 {
                    details_lines.push(format!(
                        "{}{:>2}. {}",
                        margin,
                        (i + 1).to_string().truecolor(theme.secondary.0, theme.secondary.1, theme.secondary.2).bold(),
                        wl
                    ));
                } else {
                    details_lines.push(format!("{}    {}", margin, wl));
                }
            }
        }
    }
    details_lines.push(String::new());

    println!("\n{}", banner);
    if wild_shiny {
        println!("{}", center_str("★ WILD SHINY ENCOUNTER! (1/25 CHANCE) ★", tw).truecolor(255, 215, 70).bold());
    }
    println!();

    let rendered_gfx = if hd_mode {
        graphics::render_hd_artwork(data, shiny_only, box_total)
    } else if tw >= 44 {
        graphics::render_pixel_gallery(data, shiny_only, wild_shiny, box_total)
    } else {
        false
    };

    if !rendered_gfx {
        let mut jobs: Vec<(String, Vec<String>)> = Vec::new();
        let norm_sp = data["normal_sprite"].as_str().unwrap_or("");
        let shiny_sp = data["shiny_sprite"].as_str().unwrap_or("");
        let norm_hd = data["hd_artwork"].as_str().unwrap_or("");
        let shiny_hd = data["hd_artwork_shiny"].as_str().unwrap_or("");

        let base_norm_urls = if hd_mode {
            vec![norm_hd.to_string(), norm_sp.to_string()]
        } else {
            graphics::pixel_sprite_candidates(raw_slug, norm_sp, norm_hd, false)
        };
        let base_shiny_urls = if hd_mode {
            vec![shiny_hd.to_string(), shiny_sp.to_string(), norm_hd.to_string()]
        } else {
            graphics::pixel_sprite_candidates(raw_slug, shiny_sp, shiny_hd, true)
        };

        if shiny_only {
            if !base_shiny_urls.is_empty() { jobs.push(("SHINY".to_string(), base_shiny_urls)); }
        } else {
            if !base_norm_urls.is_empty() { jobs.push(("NORMAL".to_string(), base_norm_urls)); }
            if !base_shiny_urls.is_empty() { jobs.push(("SHINY".to_string(), base_shiny_urls)); }
        }
        if let Some(gal) = data["forms_gallery"].as_array() {
            for item in gal {
                let lbl = item["label"].as_str().unwrap_or("FORM");
                let fslug = item["slug"].as_str().unwrap_or(lbl);
                let fp = item["pixel"].as_str().unwrap_or("");
                let fps = item["pixel_shiny"].as_str().unwrap_or("");
                let fhd = item["hd"].as_str().unwrap_or("");
                let fhds = item["hd_shiny"].as_str().unwrap_or("");

                let urls = if shiny_only {
                    if hd_mode {
                        vec![fhds.to_string(), fhd.to_string(), fps.to_string(), fp.to_string()]
                    } else {
                        let mut u = graphics::pixel_sprite_candidates(fslug, fps, fhds, true);
                        if !fp.is_empty() { u.push(fp.to_string()); }
                        if !fhd.is_empty() { u.push(fhd.to_string()); }
                        u
                    }
                } else if hd_mode {
                    vec![fhd.to_string(), fp.to_string()]
                } else {
                    graphics::pixel_sprite_candidates(fslug, fp, fhd, false)
                };
                if urls.iter().any(|u| !u.is_empty()) {
                    let tag = if shiny_only { format!("{} SHINY", lbl) } else { lbl.to_string() };
                    jobs.push((tag, urls));
                }
            }
        }

        // Single-column full-width native 1:1 sprites on mobile (tw < 96) so Nintendo pixel art
        // keeps every eye, claw, wing, and outline intact instead of squishing into tiny thumbnails.
        let n = jobs.len().max(1);
        let cols: usize = if tw < 96 || n == 1 {
            1
        } else if tw < 156 || n == 2 {
            2
        } else {
            3
        };
        let gap: usize = if tw >= 120 { 6 } else { 4 };
        let max_tile_cols: u32 = if cols == 1 {
            tw.saturating_sub(2).clamp(32, 76) as u32
        } else {
            ((box_total.saturating_sub(gap * cols.saturating_sub(1))) / cols).clamp(44, 76) as u32
        };
        let max_rows: u32 = if cols == 1 {
            38
        } else if th >= 42 {
            36
        } else {
            30
        };
        let max_upscale: u32 = if cols == 1 && tw >= 120 { 2 } else { 1 };

        let mut sprites: Vec<(String, usize, Vec<String>)> = Vec::new();
        for chunk in jobs.chunks(8) {
            let batch: Vec<(String, usize, Vec<String>)> = thread::scope(|s| {
                let hs: Vec<_> = chunk
                    .iter()
                    .map(|(l, us)| {
                        let (l, us) = (l.clone(), us.clone());
                        s.spawn(move || {
                            graphics::fetch_first_image(&us).map(|img| {
                                let (w, ln) = render_dynamic_image(&img, max_tile_cols, max_rows, max_upscale);
                                (l, w, ln)
                            })
                        })
                    })
                    .collect();
                hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
            });
            sprites.extend(batch);
        }

        for l in build_sprite_grid_lines(&sprites, theme, tw, box_total, cols, gap) {
            println!("{}", l);
        }
    }

    for l in &card_lines {
        println!("{}", l);
    }
    for l in &details_lines {
        println!("{}", l);
    }
    if let Some(h) = audio_handle {
        let _ = h.join();
    }
}

pub fn rand_seed() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    d.subsec_nanos() ^ (d.as_secs() as u32)
}

fn print_help() {
    println!("\n  {}", "POKEFACT PRO — RETRO NINTENDO POKEDEX, ESPORTS SIMULATOR & ONLINE PVP".bright_cyan().bold());
    println!("  {}\n", "Natural forms: \"mega mewtwo x\", mega-x-mewtwo, charizard-gmax, alolan-raichu".dimmed());
    println!("  {}", "1. POKEDEX LOOKUPS, SHOWCASE & FORM ANIMATIONS".yellow().bold());
    println!("    pokefact                            Random Pokemon (1/25 Shiny chance)");
    println!("    pokefact <name/form> | -p <form>    Lookup any Pokemon or Mega/Gmax/Regional form");
    println!("    pokefact -i <id>                    Lookup by National Dex # (1-1025)");
    println!("    pokefact --showcase [form]          Wallpaper & Lore desk showcase ([F] Forms, [S] Shiny, [H] HD)");
    println!("    Flags: --gb (1989 Game Boy mode)  -hd/--hd  -a (cry)  --animate  --infi  --shiny/-s  --all  --export  -r");
    println!("\n  {}", "2. BATTLES, 3v3, TOWER, CHAMPIONS & WORLDWIDE PVP".yellow().bold());
    println!("    pokefact --battle [p1|--team|--box] [p2]     Playable RPG / Squad battle (Species Clause)");
    println!("    pokefact --3v3 [m1,m2,m3|--team] [e1,e2,e3]  Custom 3v3 tactical battle");
    println!("    pokefact --champion <red|cynthia|steven|leon> [--team]  6v6 Champion Boss mode");
    println!("    pokefact --tower [p1,p2,p3|--team|--box]     Battle Tower gauntlet");
    println!("    pokefact <p1> --vs <p2> [--animate] [--infi] AI vs AI duel & live broadcast");
    println!("    pokefact --host [squad|--team] [--lan]       Host Worldwide Room or LAN PvP");
    println!("    pokefact --join <code|ip> [squad|--team]     Join Worldwide Room or LAN PvP");
    println!("\n  {}", "3. PC BOX, TEAMBUILDER, TRAINER CARD, REPLAYS & RADIO".yellow().bold());
    println!("    pokefact --box | --team [import] | --card | --replay [#] | --dispstreak | --history");
    println!("    pokefact --bgm [wild|rival|gym|elite4|champion|legendary|frontier|lavender]");
    println!("    pokefact --quiz [-a] | --daily [-a] [-hd] | --calc <p1> \"<move>\" <p2> | --type <t1> [t2]");
    println!("    pokefact <name> --catch | --fetch [name] | --banner [name]\n");
}

fn is_bgm_track_word(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "wild" | "route" | "encounter" | "rival" | "gym" | "leader" | "battle"
            | "elite" | "e4" | "champion" | "champ" | "boss" | "legendary" | "legend"
            | "frontier" | "lavender" | "ghost" | "spooky" | "tower"
    )
}

fn is_squad_arg(s: &str) -> bool {
    let low = s.trim().to_lowercase();
    low == "--box" || low == "--team" || low.starts_with("team:") || low.contains(',')
}

fn collect_mode_args<'a>(args: &'a [String], start: usize, bgm_consumed_idx: Option<usize>) -> Vec<&'a str> {
    args.iter()
        .enumerate()
        .skip(start)
        .filter(|(idx, s)| Some(*idx) != bgm_consumed_idx && (is_squad_arg(s) || !s.starts_with('-')))
        .map(|(_, s)| s.as_str())
        .collect()
}

fn main() {
    #[cfg(windows)]
    {
        if std::env::var("COLORTERM").is_err() {
            std::env::set_var("COLORTERM", "truecolor");
        }
        let _ = std::process::Command::new("cmd")
            .args(["/C", "chcp 65001 > nul"])
            .status();
        let _ = colored::control::set_virtual_terminal(true);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }

    let gb_mode = args.iter().any(|a| a == "--gb" || a == "--gameboy");
    if gb_mode {
        graphics::set_gb_palette(true);
    }

    let play_audio = args.iter().any(|a| a == "-a" || a == "--audio");
    let force_refresh = args.iter().any(|a| a == "--refresh" || a == "-r");
    let do_catch = args.iter().any(|a| a == "--catch");
    let show_all = args.iter().any(|a| a == "--all");
    let shiny_mode = args.iter().any(|a| a == "--shiny" || a == "-s");
    let hd_mode = args.iter().any(|a| a == "-hd" || a == "--hd");
    let muted = args.iter().any(|a| a == "--nomusic" || a == "--mute");
    let lan_only = args.iter().any(|a| a == "--lan");
    let do_infi = args.iter().any(|a| a == "--infi" || a == "--infinite");
    let do_animate = do_infi || args.iter().any(|a| a == "--animate" || a == "--anim");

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
            if !val.is_empty() {
                bgm_val = Some(val.to_string());
            }
        }
    }
    let bgm_override = bgm_val.as_deref().map(audio::BgmTrack::parse);

    let (mut do_export, mut export_dest) = (false, None);
    for a in &args {
        if a == "--export" {
            do_export = true;
        } else if let Some(val) = a.strip_prefix("--export=") {
            do_export = true;
            if !val.is_empty() {
                export_dest = Some(val.to_string());
            }
        }
    }

    if args.iter().any(|a| a == "--dispstreak" || a == "--streak") {
        battle::show_streak();
        return;
    }
    if args.iter().any(|a| a == "--history" || a == "--battlelog") {
        battle::show_history();
        return;
    }
    if args.iter().any(|a| a == "--card") {
        modes::run_trainer_card();
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--replay") {
        let id = args.get(pos + 1).filter(|s| !s.starts_with('-')).map(|s| s.as_str());
        battle::run_replay_mode(id);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--host") {
        let rest = collect_mode_args(&args, pos + 1, bgm_consumed_idx);
        let tspec = if rest.is_empty() { None } else if rest.len() == 1 { Some(rest[0].to_string()) } else { Some(rest.join(",")) };
        net::run_host_mode(tspec.as_deref(), lan_only, None, muted, shiny_mode, bgm_override);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--join") {
        let rest = collect_mode_args(&args, pos + 1, bgm_consumed_idx);
        let Some(&target) = rest.first() else {
            eprintln!("  {}", "Usage: pokefact --join <room-code|host-ip> [squad|--team|--box]".red());
            return;
        };
        let tspec = if rest.len() <= 1 { None } else if rest.len() == 2 { Some(rest[1].to_string()) } else { Some(rest[1..].join(",")) };
        net::run_join_mode(target, tspec.as_deref(), muted, shiny_mode, bgm_override);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--champion") {
        let rest = collect_mode_args(&args, pos + 1, bgm_consumed_idx);
        let champ = rest.first().copied().unwrap_or("cynthia");
        let tspec = if rest.len() <= 1 { None } else if rest.len() == 2 { Some(rest[1].to_string()) } else { Some(rest[1..].join(",")) };
        battle::run_champion_mode(champ, tspec.as_deref(), muted, shiny_mode, bgm_override);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--3v3") {
        let rest = collect_mode_args(&args, pos + 1, bgm_consumed_idx);
        battle::run_3v3_mode(rest.first().copied(), rest.get(1).copied(), muted, shiny_mode, bgm_override);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--tower" || a == "--gauntlet") {
        let rest = collect_mode_args(&args, pos + 1, bgm_consumed_idx);
        let team_spec = if rest.is_empty() { None } else { Some(rest.join(",")) };
        battle::run_tower_mode(team_spec.as_deref(), muted, shiny_mode, bgm_override);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--battle" || a == "--fight") {
        let rest = collect_mode_args(&args, pos + 1, bgm_consumed_idx);
        battle::run_fight_mode(rest.first().copied(), rest.get(1).copied(), muted, shiny_mode, bgm_override);
        return;
    }

    if args.iter().any(|a| a == "--showcase" || a == "--wallpaper") {
        let words: Vec<&str> = args
            .iter()
            .enumerate()
            .filter(|(idx, s)| Some(*idx) != bgm_consumed_idx && !s.starts_with('-'))
            .map(|(_, s)| s.as_str())
            .collect();
        let query = if words.is_empty() { None } else { Some(words.join("-")) };
        showcase::run_showcase_mode(query.as_deref(), shiny_mode, hd_mode, play_audio, bgm_override);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--vs") {
        let left: Vec<&str> = args[..pos]
            .iter()
            .enumerate()
            .filter(|(idx, a)| Some(*idx) != bgm_consumed_idx && !a.starts_with('-'))
            .map(|(_, s)| s.as_str())
            .collect();
        let right: Vec<&str> = args[pos + 1..]
            .iter()
            .enumerate()
            .filter(|(off, a)| Some(pos + 1 + *off) != bgm_consumed_idx && !a.starts_with('-'))
            .map(|(_, s)| s.as_str())
            .collect();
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

    if let Some(pos) = args.iter().position(|a| a == "--team") {
        let sub = args.get(pos + 1).filter(|s| !s.starts_with('-')).map(|s| s.as_str());
        modes::run_team_mode(sub);
        return;
    }
    if args.iter().any(|a| a == "--box" || a == "-b") {
        modes::show_box();
        return;
    }
    if args.iter().any(|a| a == "--quiz" || a == "-q") {
        modes::run_quiz_mode(play_audio);
        return;
    }
    if args.iter().any(|a| a == "--daily") {
        modes::run_daily_mode(play_audio, hd_mode);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--calc") {
        if pos + 3 < args.len() {
            modes::run_calc_mode(&args[pos + 1], &args[pos + 2], &args[pos + 3]);
            return;
        }
        eprintln!("  {}", "Usage: pokefact --calc mewtwo-mega-x \"close combat\" charizard-gmax".red());
        return;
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
    if bgm_present {
        audio::run_jukebox_mode(bgm_val.as_deref());
        return;
    }

    let (mut words, mut id_only, mut i) = (Vec::new(), None, 0);
    while i < args.len() {
        if Some(i) == bgm_consumed_idx {
            i += 1;
            continue;
        }
        match args[i].as_str() {
            "-i" | "--id" => {
                if let Some(v) = args.get(i + 1) {
                    if v.chars().all(|c| c.is_ascii_digit()) {
                        id_only = Some(v.clone());
                    } else {
                        eprintln!("  -i expects a numeric National Dex ID.");
                        std::process::exit(1);
                    }
                    i += 2;
                    continue;
                }
            }
            "-p" | "--pokemon" => {
                i += 1;
                while i < args.len() && !args[i].starts_with('-') {
                    words.push(args[i].clone());
                    i += 1;
                }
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
    if query.eq_ignore_ascii_case("missingno") || query == "0" {
        modes::trigger_missingno();
        return;
    }

    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏")
            .template("{spinner:.cyan} Fetching '{msg}'...")
            .unwrap(),
    );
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
        let wild_shiny = !shiny_mode && is_random && rand_seed() % 25 == 0;
        display_pokemon_inner(&data, shiny_mode, wild_shiny, if show_all { 200 } else { 25 }, play_audio, hd_mode);
    }

    if do_export {
        graphics::export_pokemon_card(&data, export_dest.as_deref());
    }
    if do_catch {
        modes::catch_pokemon(&data);
    }
}
