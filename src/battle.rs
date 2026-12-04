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
use image::{imageops::FilterType, DynamicImage, GenericImageView, Rgba, RgbaImage};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::Value;

use crate::audio::{auto_select_track, play_victory_fanfare, BgmPlayer, BgmTrack};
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

pub fn fetch_move_detail(raw_slug: &str) -> Option<BattleMove> {
    let slug = raw_slug.trim().to_lowercase().replace([' ', '_'], "-");
    if slug.is_empty() { return None; }
    if let Some(spec) = MOVE_DB.iter().find(|s| s.slug == slug.as_str()) {
        return Some(spec_to_move(spec));
    }
    let cap = |s: &str| -> String {
        let mut c = s.chars();
        match c.next() {
            None => String::new(),
            Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
        }
    };
    let url = format!("https://pokeapi.co/api/v2/move/{}", slug);
    let mut json: Option<Value> = None;
    for _ in 0..2 {
        if let Ok(resp) = ureq::get(&url).set("User-Agent", "pokefact/1.0").call() {
            if let Ok(j) = resp.into_json::<Value>() {
                json = Some(j);
                break;
            }
        }
    }
    let j = json?;
    let name = j["name"].as_str().unwrap_or(&slug).split('-').map(cap).collect::<Vec<_>>().join(" ");
    let mtype = cap(j["type"]["name"].as_str().unwrap_or("normal"));
    let dc = j["damage_class"]["name"].as_str().unwrap_or("physical");
    let power = j["power"].as_i64().unwrap_or(0) as i32;
    let accuracy = j["accuracy"].as_i64().unwrap_or(100) as i32;
    let pp = j["pp"].as_i64().unwrap_or(15).clamp(1, 40) as i32;
    let priority = j["priority"].as_i64().unwrap_or(0) as i32;
    let drain = j["meta"]["drain"].as_i64().unwrap_or(0) as i32;
    let healing = j["meta"]["healing"].as_i64().unwrap_or(0) as i32;
    let ailment = j["meta"]["ailment"]["name"].as_str().filter(|&a| a != "none").unwrap_or("").to_string();
    let target = j["target"]["name"].as_str().unwrap_or("selected-pokemon");
    let target_self = matches!(target, "user" | "users-field" | "user-and-allies");
    let stat_changes: Vec<(String, i32)> = j["stat_changes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|sc| Some((sc["stat"]["name"].as_str()?.to_string(), sc["change"].as_i64()? as i32)))
                .collect()
        })
        .unwrap_or_default();

    Some(BattleMove {
        name, mtype, power, accuracy, pp, max_pp: pp,
        is_physical: dc == "physical", is_status: dc == "status",
        priority, drain, healing, ailment, target_self, stat_changes,
    })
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
                    name: gn.to_string(), mtype: gt.to_string(), power: gp, accuracy: 100,
                    pp: 5, max_pp: 5, is_physical: prefer_phys, is_status: false, priority: 0,
                    drain: 0, healing: 0, ailment: String::new(), target_self: false, stat_changes: vec![],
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
                name: mname.to_string(), mtype: t.to_string(), power: 85, accuracy: 100,
                pp: 15, max_pp: 15, is_physical: prefer_phys, is_status: false, priority: 0,
                drain: 0, healing: 0, ailment: String::new(), target_self: false, stat_changes: vec![],
            });
        } else {
            let generic = format!("Strike {}", chosen.len() + 1);
            used_names.insert(generic.clone());
            chosen.push(BattleMove {
                name: generic, mtype: "Normal".into(), power: 75, accuracy: 100,
                pp: 20, max_pp: 20, is_physical: prefer_phys, is_status: false, priority: 0,
                drain: 0, healing: 0, ailment: String::new(), target_self: false, stat_changes: vec![],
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

#[derive(Clone, Copy)]
struct Bag {
    hyper_potions: u32,
    full_restores: u32,
    x_attacks: u32,
    x_speeds: u32,
    ultra_balls: u32,
}

impl Bag {
    fn for_ranked() -> Self {
        Self { hyper_potions: 2, full_restores: 1, x_attacks: 1, x_speeds: 1, ultra_balls: 3 }
    }

    fn for_tower() -> Self {
        Self { hyper_potions: 3, full_restores: 2, x_attacks: 2, x_speeds: 2, ultra_balls: 0 }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MenuPage {
    Main,
    Fight,
    Bag,
    Team,
    Music,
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
        let height_m = data["height"].as_f64().unwrap_or(1.0) as f32;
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
            data, id, name, raw_slug, cry_url, height_m, types, ability, color,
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
            slot1_w: 16,
            slot2_w: 16,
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

fn visual_scale(height_m: f32) -> f32 {
    height_m.clamp(0.2, 8.0).powf(0.32)
}

fn sprite_aspect(frames: &[(DynamicImage, u64)]) -> f32 {
    frames
        .first()
        .map(|(im, _)| {
            let (w, h) = im.dimensions();
            (w.max(1) as f32 / h.max(1) as f32).clamp(0.65, 1.95)
        })
        .unwrap_or(1.0)
}

fn split_arena_slots(cw: usize, f1: &[(DynamicImage, u64)], f2: &[(DynamicImage, u64)]) -> (usize, usize) {
    let usable = cw.saturating_sub(2).max(16);
    let (a1, a2) = (sprite_aspect(f1), sprite_aspect(f2));
    let ratio = (a1 / (a1 + a2)).clamp(0.40, 0.60);
    let s1 = ((usable as f32 * ratio).round() as usize).clamp(8, usable.saturating_sub(8));
    let s2 = usable.saturating_sub(s1).max(8);
    (s1, s2)
}

fn premul_lanczos_downscale(img: &DynamicImage, tw: u32, th: u32) -> DynamicImage {
    let src = img.to_rgba8();
    let (cw, ch) = src.dimensions();
    let mut pm = RgbaImage::new(cw, ch);
    for (x, y, p) in src.enumerate_pixels() {
        let a = p[3] as u32;
        pm.put_pixel(x, y, Rgba([
            ((p[0] as u32 * a + 127) / 255) as u8,
            ((p[1] as u32 * a + 127) / 255) as u8,
            ((p[2] as u32 * a + 127) / 255) as u8,
            p[3],
        ]));
    }
    let resized = DynamicImage::ImageRgba8(pm).resize_exact(tw, th, FilterType::Lanczos3).to_rgba8();
    let mut out = RgbaImage::new(tw, th);
    for (x, y, p) in resized.enumerate_pixels() {
        let a = p[3] as u32;
        if p[3] >= 95 && a > 0 {
            let r = ((p[0] as u32 * 255 + a / 2) / a).min(255) as u8;
            let g = ((p[1] as u32 * 255 + a / 2) / a).min(255) as u8;
            let b = ((p[2] as u32 * 255 + a / 2) / a).min(255) as u8;
            out.put_pixel(x, y, Rgba([r, g, b, 255]));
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
        let ox = tw.saturating_sub(sw) / 2;
        let oy = th.saturating_sub(sh);
        for y in 0..ch {
            for x in 0..cw {
                let p = *src.get_pixel(x, y);
                if p[3] < 45 { continue; }
                for dy in 0..k {
                    for dx in 0..k {
                        let (px, py) = (ox + x * k + dx, oy + y * k + dy);
                        if px < tw && py < th { canvas.put_pixel(px, py, p); }
                    }
                }
            }
        }
        DynamicImage::ImageRgba8(canvas)
    } else {
        premul_lanczos_downscale(img, tw, th)
    }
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
    if frames.is_empty() || (!is_kitty && !is_sixel) { return (1, 1, vec![]); }
    let safe_cols = slot_w.saturating_sub(3).max(6);
    let safe_rows = arena_h.saturating_sub(1).max(4);
    let (cell_w, cell_h): (u32, u32) = if is_kitty { (10, 20) } else { (8, 16) };
    let max_px_w = (safe_cols as u32) * cell_w;
    let max_px_h = (((safe_rows as f32) * (cell_h as f32) * h_frac).round() as u32)
        .clamp(40, (safe_rows as u32) * cell_h);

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

fn eff_speed(f: &Fighter) -> i32 {
    ((f.spe as f32) * stage_mult(f.stages[4]) * if f.status == Status::Paralyze { 0.5 } else { 1.0 }).round() as i32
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

fn move_eff_tag(mv: &BattleMove, def: &Fighter) -> (&'static str, Rgb) {
    if mv.is_status || mv.power <= 0 {
        return ("[ST]", (165, 200, 235));
    }
    if (mv.mtype.eq_ignore_ascii_case("Ground") && def.ability_is("levitate"))
        || (mv.mtype.eq_ignore_ascii_case("Fire") && def.ability_is("flash fire"))
        || (mv.mtype.eq_ignore_ascii_case("Water") && def.ability_is("water absorb"))
        || (mv.mtype.eq_ignore_ascii_case("Electric") && def.ability_is("volt absorb"))
    {
        return ("[0x]", (135, 140, 160));
    }
    let mults = defensive_multipliers(&def.types);
    let eff = mults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&mv.mtype)).map(|(_, &m)| m).unwrap_or(1.0);
    if def.ability_is("wonder guard") && eff < 1.9 { return ("[0x]", (135, 140, 160)); }
    if eff >= 3.9 { ("[4x]", (80, 245, 255)) }
    else if eff >= 1.9 { ("[2x]", (90, 240, 125)) }
    else if eff == 0.0 { ("[0x]", (135, 140, 160)) }
    else if eff <= 0.26 { ("[.2]", (255, 100, 85)) }
    else if eff <= 0.51 { ("[.5]", (255, 175, 85)) }
    else { ("[1x]", (190, 195, 210)) }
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

fn two_col_row(
    left: &str, lcol: Rgb, lbold: bool,
    right: &str, rcol: Rgb, rbold: bool,
    cw: usize,
) -> String {
    let half = cw.saturating_sub(2) / 2;
    let gap = cw.saturating_sub(half * 2);
    let lr = pad_right(left, half);
    let rr = pad_right(right, half);
    let ls = if lbold { lr.truecolor(lcol.0, lcol.1, lcol.2).bold() } else { lr.truecolor(lcol.0, lcol.1, lcol.2) };
    let rs = if rbold { rr.truecolor(rcol.0, rcol.1, rcol.2).bold() } else { rr.truecolor(rcol.0, rcol.1, rcol.2) };
    format!("{}{}{}", ls, " ".repeat(gap), rs)
}

fn format_move_cell(idx: usize, mv: &BattleMove, def: &Fighter, cell_w: usize, show_cat: bool) -> String {
    let (eff_s, eff_c) = move_eff_tag(mv, def);
    let mc = type_rgb(&mv.mtype);
    let info_w = cell_w.saturating_sub(5);
    let pow_s = if mv.is_status { "STAT".to_string() } else { format!("{:>3}P", mv.power) };
    let meta = if show_cat {
        let cat = if mv.is_status { "St" } else if mv.is_physical { "Ph" } else { "Sp" };
        format!(" {} {} {} {:>2}/{:<2}", short_type(&mv.mtype), cat, pow_s, mv.pp, mv.max_pp)
    } else {
        format!(" {} {} {:>2}/{:<2}", short_type(&mv.mtype), pow_s, mv.pp, mv.max_pp)
    };
    let prefix = format!("[{}] ", idx + 1);
    let name_w = info_w.saturating_sub(prefix.len() + meta.len()).max(5);
    let nm = pad_right(&mv.name, name_w);
    let body = pad_right(&format!("{}{}{}", prefix, nm, meta), info_w);
    let styled_body = if mv.pp > 0 {
        body.truecolor(mc.0, mc.1, mc.2).bold()
    } else {
        body.truecolor(115, 115, 125)
    };
    format!("{} {}", styled_body, eff_s.truecolor(eff_c.0, eff_c.1, eff_c.2).bold())
}

#[allow(clippy::too_many_arguments)]
fn build_menu_rows(
    page: MenuPage,
    team: &[Fighter],
    active: usize,
    enemy: &Fighter,
    bag: Bag,
    can_catch: bool,
    force_switch: bool,
    track: BgmTrack,
    bgm_muted: bool,
    cw: usize,
) -> [String; 4] {
    let p1 = &team[active];
    let dim = (175, 200, 225);
    let gold = (255, 215, 70);
    let cyan = (80, 235, 255);
    let green = (95, 235, 130);
    let pink = (255, 135, 200);
    let red = (255, 105, 105);

    match page {
        MenuPage::Main => {
            let team_lbl = if team.len() > 1 {
                let alive = team.iter().filter(|f| f.hp > 0).count();
                format!("[3] ⇄ TEAM ({}/{} Alive)", alive, team.len())
            } else {
                "[3] ⇄ PARTY INFO".to_string()
            };
            let bgm_s = if bgm_muted { "OFF" } else { track.name() };
            let r0 = pad_right(&format!("COMMAND MENU — {} | BGM: {}", p1.name, bgm_s), cw)
                .truecolor(gold.0, gold.1, gold.2).bold().to_string();
            let r1 = two_col_row("[1] ▶ FIGHT (4 Moves)", red, true, "[2] ✚ BAG (Items & Balls)", green, true, cw);
            let r2 = two_col_row(&team_lbl, cyan, true, "[4] ♪ MUSIC (4 Tracks)", pink, true, cw);
            let r3 = two_col_row("[5] ✕ RUN / FLEE", (220, 175, 105), true, "[C] Cry   [M] Mute   [Q] Quit", dim, false, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::Fight => {
            if cw >= 78 {
                let half = cw.saturating_sub(2) / 2;
                let gap = " ".repeat(cw.saturating_sub(half * 2));
                let r0 = pad_right(&format!("FIGHT — Pick Move for {} ([0 / ESC] Back to Menu)", p1.name), cw)
                    .truecolor(red.0, red.1, red.2).bold().to_string();
                let m0 = p1.moves.first().map(|m| format_move_cell(0, m, enemy, half, cw >= 92)).unwrap_or_else(|| " ".repeat(half));
                let m1 = p1.moves.get(1).map(|m| format_move_cell(1, m, enemy, half, cw >= 92)).unwrap_or_else(|| " ".repeat(half));
                let m2 = p1.moves.get(2).map(|m| format_move_cell(2, m, enemy, half, cw >= 92)).unwrap_or_else(|| " ".repeat(half));
                let m3 = p1.moves.get(3).map(|m| format_move_cell(3, m, enemy, half, cw >= 92)).unwrap_or_else(|| " ".repeat(half));
                let r3 = pad_right("[1-4] Attack  |  Tags: [4x]/[2x] Super  [.5] Resist  [0x] Immune  |  [0/ESC] Back", cw)
                    .truecolor(dim.0, dim.1, dim.2).to_string();
                [r0, format!("{}{}{}", m0, gap, m1), format!("{}{}{}", m2, gap, m3), r3]
            } else {
                let m0 = p1.moves.first().map(|m| format_move_cell(0, m, enemy, cw, false)).unwrap_or_else(|| " ".repeat(cw));
                let m1 = p1.moves.get(1).map(|m| format_move_cell(1, m, enemy, cw, false)).unwrap_or_else(|| " ".repeat(cw));
                let m2 = p1.moves.get(2).map(|m| format_move_cell(2, m, enemy, cw, false)).unwrap_or_else(|| " ".repeat(cw));
                let m3 = p1.moves.get(3).map(|m| format_move_cell(3, m, enemy, cw, false)).unwrap_or_else(|| " ".repeat(cw));
                [m0, m1, m2, m3]
            }
        }
        MenuPage::Bag => {
            let hp_s = format!("[1] Hyper Potion x{} (+50% HP)", bag.hyper_potions);
            let fr_s = format!("[2] Full Restore x{} (Full+Cure)", bag.full_restores);
            let xa_s = format!("[3] X-Attack x{} (+2 Atk/SpA)", bag.x_attacks);
            let xs_s = format!("[4] X-Speed x{} (+2 Speed)", bag.x_speeds);
            let ub_s = if can_catch {
                format!("[5] Ultra Ball x{} (Catch Foe)", bag.ultra_balls)
            } else {
                "[5] Ultra Ball (Wild/Ranked only)".to_string()
            };
            let hp_c = if bag.hyper_potions > 0 { green } else { (115, 115, 125) };
            let fr_c = if bag.full_restores > 0 { cyan } else { (115, 115, 125) };
            let xa_c = if bag.x_attacks > 0 { (255, 145, 85) } else { (115, 115, 125) };
            let xs_c = if bag.x_speeds > 0 { gold } else { (115, 115, 125) };
            let ub_c = if can_catch && bag.ultra_balls > 0 { red } else { (115, 115, 125) };
            let r0 = pad_right("BAG — Select an Item to Use ([0 / ESC] Back)", cw)
                .truecolor(green.0, green.1, green.2).bold().to_string();
            let r1 = two_col_row(&hp_s, hp_c, bag.hyper_potions > 0, &fr_s, fr_c, bag.full_restores > 0, cw);
            let r2 = two_col_row(&xa_s, xa_c, bag.x_attacks > 0, &xs_s, xs_c, bag.x_speeds > 0, cw);
            let r3 = two_col_row(&ub_s, ub_c, can_catch && bag.ultra_balls > 0, "[0 / ESC] Back to Menu", dim, false, cw);
            [r0, r1, r2, r3]
        }
        MenuPage::Team => {
            let mut lines: Vec<String> = Vec::with_capacity(4);
            for i in 0..3usize {
                if let Some(f) = team.get(i) {
                    let tag = if i == active { " [ACTIVE]" } else if f.hp <= 0 { " [KO]" } else { " [READY]" };
                    let raw = format!("[{}] {}  HP {}/{}{}  ({})", i + 1, f.name, f.hp, f.max_hp, f.status.tag(), f.types.join("/"));
                    let full = format!("{}{}", raw, tag);
                    let col = if f.hp <= 0 { (145, 85, 85) } else if i == active { gold } else { green };
                    lines.push(pad_right(&full, cw).truecolor(col.0, col.1, col.2).bold().to_string());
                } else if i == 1 && team.len() == 1 {
                    let st = format!("STATS: ATK {} | DEF {} | SPA {} | SPD {} | SPE {}", p1.atk, p1.def, p1.spa, p1.spd, p1.spe);
                    lines.push(pad_right(&st, cw).truecolor(210, 220, 235).to_string());
                } else if i == 2 && team.len() == 1 {
                    let ab = format!("ABILITY: {}   |   SOLO BATTLE (Use --tower for 3v3 Squads)", p1.ability);
                    lines.push(pad_right(&ab, cw).truecolor(dim.0, dim.1, dim.2).to_string());
                } else {
                    lines.push(" ".repeat(cw));
                }
            }
            let foot = if force_switch {
                "YOUR POKEMON FAINTED! Press [1-3] to send out your next fighter!"
            } else if team.len() > 1 {
                "[1-3] Switch Fighter (uses turn)  |  [0 / ESC] Back to Menu"
            } else {
                "[0 / ESC] Back to Menu"
            };
            lines.push(pad_right(foot, cw).truecolor(if force_switch { red.0 } else { dim.0 }, if force_switch { red.1 } else { dim.1 }, if force_switch { red.2 } else { dim.2 }).bold().to_string());
            [lines[0].clone(), lines[1].clone(), lines[2].clone(), lines[3].clone()]
        }
        MenuPage::Music => {
            let state = if bgm_muted { "MUTED" } else { "PLAYING" };
            let cur_name = track.name();
            let mk = |n: usize, label: &str| -> (String, Rgb, bool) {
                let active_t = !bgm_muted && cur_name.eq_ignore_ascii_case(label);
                let txt = if active_t { format!("[{}] ♪ {} [ON]", n, label) } else { format!("[{}] {}", n, label) };
                (txt, if active_t { gold } else { pink }, active_t)
            };
            let (t1, c1, b1) = mk(1, "Wild Encounter");
            let (t2, c2, b2) = mk(2, "Gym Leader");
            let (t3, c3, b3) = mk(3, "Champion Battle");
            let (t4, c4, b4) = mk(4, "Lavender Town");
            let r0 = pad_right(&format!("POKE-RADIO JUKEBOX — Now: {} [{}]", cur_name, state), cw)
                .truecolor(pink.0, pink.1, pink.2).bold().to_string();
            let r1 = two_col_row(&t1, c1, b1, &t2, c2, b2, cw);
            let r2 = two_col_row(&t3, c3, b3, &t4, c4, b4, cw);
            let mute_lbl = if bgm_muted { "[5 / M] Unmute BGM" } else { "[5 / M] Mute BGM" };
            let r3 = two_col_row(mute_lbl, cyan, true, "[C] Cry   [0 / ESC] Back", dim, false, cw);
            [r0, r1, r2, r3]
        }
    }
}

fn build_busy_rows(cw: usize, bgm_label: &str) -> [String; 4] {
    [
        center_str("⚔  BATTLE ACTION IN PROGRESS  ⚔", cw).truecolor(255, 215, 70).bold().to_string(),
        " ".repeat(cw),
        center_str(&format!("BGM: {}", bgm_label), cw).truecolor(175, 200, 225).to_string(),
        " ".repeat(cw),
    ]
}

#[allow(clippy::too_many_arguments)]
fn draw_battle_frame(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &[Fighter],
    active: usize,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    logs: &[(String, Rgb)],
    fx_override: Option<(&str, Rgb)>,
    menu_rows: &[String; 4],
    pose1: Pose,
    pose2: Pose,
    force_ui: bool,
) {
    let p1 = &team[active];
    let now = Instant::now();
    let (tw, th) = term_dims();
    let is_micro = tw < 42 || th < 19;
    let total_w = if is_micro { tw.max(24) } else { tw.saturating_sub(2).clamp(44, 152).min(tw) };
    let inner_w = total_w.saturating_sub(2);
    let cw = inner_w.saturating_sub(2).max(20);
    let col0 = tw.saturating_sub(total_w) / 2 + 1;
    let show_hud3 = th >= 26 && cw >= 56;
    let log_h: usize = if th >= 29 { 2 } else { 1 };
    let menu_h: usize = 4;
    let overhead = (if show_hud3 { 8 } else { 7 }) + log_h + menu_h;
    let arena_h = th.saturating_sub(overhead).clamp(5, 22);
    let arena_start_row = if show_hud3 { 7 } else { 6 };

    let (slot1_w, slot2_w) = split_arena_slots(cw, &p1.raw_frames, &p2.raw_frames);
    let use_gfx = gfx.proto.is_some() && !is_micro && slot1_w.min(slot2_w) >= 12 && arena_h >= 5;

    let key = (tw, th, p1.raw_slug.clone(), p2.raw_slug.clone());
    let mut ui_dirty = force_ui;
    let mut p1_dirty = false;
    let mut p2_dirty = false;

    if gfx.cache_key != key {
        gfx.cache_key = key;
        gfx.use_gfx = use_gfx;
        gfx.slot1_w = slot1_w;
        gfx.slot2_w = slot2_w;

        let (v1, v2) = (visual_scale(p1.height_m), visual_scale(p2.height_m));
        let ref_v = v1.max(v2).max(0.95);
        let (hf1, hf2) = ((v1 / ref_v).clamp(0.66, 1.0), (v2 / ref_v).clamp(0.66, 1.0));

        if use_gfx {
            let (is_kitty, is_sixel) = gfx.proto.unwrap();
            let ((c1, r1, g1), (c2, r2, g2)) = thread::scope(|s| {
                let j1 = s.spawn(|| bake_battle_gfx(&p1.raw_frames, slot1_w, arena_h, hf1, is_kitty, is_sixel, 80));
                let j2 = s.spawn(|| bake_battle_gfx(&p2.raw_frames, slot2_w, arena_h, hf2, is_kitty, is_sixel, 81));
                (j1.join().unwrap(), j2.join().unwrap())
            });
            gfx.uc1 = c1; gfx.ur1 = r1; gfx.gfx1 = g1;
            gfx.uc2 = c2; gfx.ur2 = r2; gfx.gfx2 = g2;
            gfx.hb1.clear(); gfx.hb2.clear();
        } else {
            gfx.hb1 = bake_battle_hb(&p1.raw_frames, slot1_w, arena_h, hf1);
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

    let mut buf = String::with_capacity(24576);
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

        let full_hdr = if weather == Weather::None { title.to_string() } else { format!("{} | WTH: {}", title, weather.tag()) };
        buf.push_str(&format!("\x1b[1;{}H{}", col0, top));
        buf.push_str(&format!("\x1b[2;{}H{} {} {}", col0, bv, center_str(&full_hdr, cw).truecolor(255, 215, 70).bold(), bv));
        buf.push_str(&format!("\x1b[3;{}H{}", col0, sep));

        let side_w = cw.saturating_sub(2) / 2;
        let mid_sp = cw.saturating_sub(side_w * 2);
        let team_dots = if team.len() > 1 {
            let mut s = String::from(" ");
            for f in team { s.push(if f.hp > 0 { '●' } else { '○' }); }
            s
        } else { String::new() };
        let n1 = pad_right(&format!("YOU: {}{}{}", p1.name, p1.status.tag(), team_dots), side_w);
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
        let hp_w = side_w.saturating_sub(6 + hp1_s.len().max(hp2_s.len())).clamp(4, 22);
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
            let st1 = format_stages(&p1.stages);
            let st2 = format_stages(&p2.stages);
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
                buf.push_str(&format!("\x1b[{};{}H{} {}{}{} {}", arena_start_row + r, col0, bv, s1, " ".repeat(gap_mid), s2, bv));
            }
        }

        let log_start_row = arena_start_row + arena_h;
        if let Some((fx_txt, fx_col)) = fx_override {
            buf.push_str(&format!(
                "\x1b[{};{}H{} {} {}",
                log_start_row, col0, bv,
                pad_right(fx_txt, cw).truecolor(fx_col.0, fx_col.1, fx_col.2).bold(),
                bv
            ));
            if log_h > 1 {
                let last_log = logs.last();
                let (txt, col) = last_log.map(|(t, c)| (t.as_str(), *c)).unwrap_or(("", (170, 180, 195)));
                buf.push_str(&format!(
                    "\x1b[{};{}H{} {} {}",
                    log_start_row + 1, col0, bv,
                    pad_right(txt, cw).truecolor(col.0, col.1, col.2),
                    bv
                ));
            }
        } else {
            let start_l = logs.len().saturating_sub(log_h);
            for li in 0..log_h {
                if let Some((txt, col)) = logs.get(start_l + li) {
                    let styled = if start_l + li + 1 == logs.len() {
                        pad_right(txt, cw).truecolor(col.0, col.1, col.2).bold()
                    } else {
                        pad_right(txt, cw).truecolor(col.0, col.1, col.2)
                    };
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", log_start_row + li, col0, bv, styled, bv));
                } else {
                    buf.push_str(&format!("\x1b[{};{}H{} {} {}", log_start_row + li, col0, bv, " ".repeat(cw), bv));
                }
            }
        }

        let sep_row = log_start_row + log_h;
        buf.push_str(&format!("\x1b[{};{}H{}", sep_row, col0, sep));
        for (mi, ml) in menu_rows.iter().enumerate() {
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", sep_row + 1 + mi, col0, bv, ml, bv));
        }
        buf.push_str(&format!("\x1b[{};{}H{}", sep_row + 1 + menu_h, col0, bot));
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
                for r in 0..arena_h {
                    buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + r, p1_slot_col, blanks));
                }
            }
            if !pose1.hide && !gfx.gfx1.is_empty() {
                let base_x = p1_slot_col + s1w.saturating_sub(gfx.uc1) / 2;
                let x = (base_x + pose1.shift).min(p1_slot_col + s1w.saturating_sub(gfx.uc1));
                let y = arena_start_row + arena_h.saturating_sub(gfx.ur1).saturating_sub(pose1.hop);
                let (payload, _) = &gfx.gfx1[gfx.f1_idx % gfx.gfx1.len()];
                buf.push_str(&format!("\x1b[{};{}H{}", y, x, payload));
            }
        }
        if p2_dirty {
            if p2_pose_chg && !gfx.full_clear {
                if is_kitty { buf.push_str("\x1b_Ga=d,d=i,i=81,q=2\x1b\\"); }
                let blanks = " ".repeat(s2w);
                for r in 0..arena_h {
                    buf.push_str(&format!("\x1b[{};{}H{}", arena_start_row + r, p2_slot_col, blanks));
                }
            }
            if !pose2.hide && !gfx.gfx2.is_empty() {
                let base_x = p2_slot_col + s2w.saturating_sub(gfx.uc2) / 2;
                let x = base_x.saturating_sub(pose2.shift).max(p2_slot_col);
                let y = arena_start_row + arena_h.saturating_sub(gfx.ur2).saturating_sub(pose2.hop);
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
    team: &[Fighter],
    active: usize,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    logs: &[(String, Rgb)],
    fx_text: &str,
    fx_col: Rgb,
    bgm_label: &str,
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
        let (tw, _) = term_dims();
        let total_w = if tw < 42 { tw.max(24) } else { tw.saturating_sub(2).clamp(44, 152).min(tw) };
        let cw = total_w.saturating_sub(4).max(20);
        let menu = build_busy_rows(cw, bgm_label);
        draw_battle_frame(out, gfx, team, active, p2, title, weather, logs, Some((fx_text, fx_col)), &menu, pose1, pose2, first);
        first = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn animate_attack_fx(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &[Fighter],
    active: usize,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    logs: &[(String, Rgb)],
    mv: &BattleMove,
    p1_attacks: bool,
    bgm_label: &str,
) {
    let (tw, _) = term_dims();
    let cw = tw.saturating_sub(6).clamp(24, 146);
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
        animate_pause(out, gfx, team, active, p2, title, weather, logs, &beam, col, bgm_label, pose1, pose2, if step == 4 { 240 } else { 115 });
    }
}

#[allow(clippy::too_many_arguments)]
fn animate_hit_blink(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &[Fighter],
    active: usize,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    logs: &[(String, Rgb)],
    msg: &str,
    msg_col: Rgb,
    target_p1: bool,
    bgm_label: &str,
) {
    for blink in 0..4usize {
        let hide = blink % 2 == 0;
        let (pose1, pose2) = if target_p1 {
            (Pose { hide, shift: 0, hop: 0 }, Pose::default())
        } else {
            (Pose::default(), Pose { hide, shift: 0, hop: 0 })
        };
        animate_pause(out, gfx, team, active, p2, title, weather, logs, msg, msg_col, bgm_label, pose1, pose2, 110);
    }
    let final_p1 = Pose { hide: team[active].hp == 0, shift: 0, hop: 0 };
    let final_p2 = Pose { hide: p2.hp == 0, shift: 0, hop: 0 };
    animate_pause(out, gfx, team, active, p2, title, weather, logs, msg, msg_col, bgm_label, final_p1, final_p2, 500);
}

enum PlayerAction {
    Move(usize),
    HyperPotion,
    FullRestore,
    XAttack,
    XSpeed,
    Catch,
    Switch(usize),
    Quit,
}

#[allow(clippy::too_many_arguments)]
fn wait_player_action(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &[Fighter],
    active: usize,
    p2: &Fighter,
    title: &str,
    weather: Weather,
    logs: &[(String, Rgb)],
    bag: Bag,
    can_catch: bool,
    force_switch: bool,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> PlayerAction {
    let mut page = if force_switch { MenuPage::Team } else { MenuPage::Main };
    let mut force_ui = true;
    let p1_pose = Pose { hide: team[active].hp == 0, shift: 0, hop: 0 };
    let p2_pose = Pose { hide: p2.hp == 0, shift: 0, hop: 0 };

    loop {
        let (tw, _) = term_dims();
        let total_w = if tw < 42 { tw.max(24) } else { tw.saturating_sub(2).clamp(44, 152).min(tw) };
        let cw = total_w.saturating_sub(4).max(20);
        let menu = build_menu_rows(page, team, active, p2, bag, can_catch, force_switch, *track, bgm.is_muted(), cw);
        let narrow_fight_hint = if page == MenuPage::Fight && cw < 78 {
            Some(("FIGHT: [1-4] Use Move  |  [0 / ESC] Back to Menu", (255, 130, 120)))
        } else {
            None
        };
        draw_battle_frame(out, gfx, team, active, p2, title, weather, logs, narrow_fight_hint, &menu, p1_pose, p2_pose, force_ui);
        force_ui = false;

        if event::poll(Duration::from_millis(16)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        if k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                            return PlayerAction::Quit;
                        }
                        if matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q')) {
                            return PlayerAction::Quit;
                        }
                        if matches!(k.code, KeyCode::Char('m') | KeyCode::Char('M')) {
                            bgm.toggle_mute();
                            force_ui = true;
                            continue;
                        }
                        if matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                            let pf = &team[active];
                            let _ = spawn_play_cry(pf.id, pf.raw_slug.clone(), pf.cry_url.clone());
                            continue;
                        }

                        match page {
                            MenuPage::Main => match k.code {
                                KeyCode::Char('1') | KeyCode::Char('f') | KeyCode::Char('F') => { page = MenuPage::Fight; force_ui = true; }
                                KeyCode::Char('2') | KeyCode::Char('i') | KeyCode::Char('I') => { page = MenuPage::Bag; force_ui = true; }
                                KeyCode::Char('3') | KeyCode::Char('t') | KeyCode::Char('T') | KeyCode::Char('s') | KeyCode::Char('S') => { page = MenuPage::Team; force_ui = true; }
                                KeyCode::Char('4') => { page = MenuPage::Music; force_ui = true; }
                                KeyCode::Char('5') | KeyCode::Esc => return PlayerAction::Quit,
                                KeyCode::Char('b') | KeyCode::Char('B') => {
                                    let was_m = bgm.is_muted();
                                    bgm.stop();
                                    *track = track.next();
                                    *bgm = BgmPlayer::start(*track, was_m);
                                    force_ui = true;
                                }
                                _ => {}
                            },
                            MenuPage::Fight => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Char('1') => if team[active].moves.first().map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(0); }
                                KeyCode::Char('2') => if team[active].moves.get(1).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(1); }
                                KeyCode::Char('3') => if team[active].moves.get(2).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(2); }
                                KeyCode::Char('4') => if team[active].moves.get(3).map(|m| m.pp > 0).unwrap_or(false) { return PlayerAction::Move(3); }
                                _ => {}
                            },
                            MenuPage::Bag => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Char('1') if bag.hyper_potions > 0 => return PlayerAction::HyperPotion,
                                KeyCode::Char('2') if bag.full_restores > 0 => return PlayerAction::FullRestore,
                                KeyCode::Char('3') if bag.x_attacks > 0 => return PlayerAction::XAttack,
                                KeyCode::Char('4') if bag.x_speeds > 0 => return PlayerAction::XSpeed,
                                KeyCode::Char('5') if can_catch && bag.ultra_balls > 0 => return PlayerAction::Catch,
                                _ => {}
                            },
                            MenuPage::Team => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace if !force_switch => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Char('1') if team.first().map(|f| f.hp > 0).unwrap_or(false) && active != 0 => return PlayerAction::Switch(0),
                                KeyCode::Char('2') if team.get(1).map(|f| f.hp > 0).unwrap_or(false) && active != 1 => return PlayerAction::Switch(1),
                                KeyCode::Char('3') if team.get(2).map(|f| f.hp > 0).unwrap_or(false) && active != 2 => return PlayerAction::Switch(2),
                                _ => {}
                            },
                            MenuPage::Music => match k.code {
                                KeyCode::Char('0') | KeyCode::Esc | KeyCode::Backspace => { page = MenuPage::Main; force_ui = true; }
                                KeyCode::Char('1') => { bgm.stop(); *track = BgmTrack::parse("wild"); *bgm = BgmPlayer::start(*track, false); force_ui = true; }
                                KeyCode::Char('2') => { bgm.stop(); *track = BgmTrack::parse("gym"); *bgm = BgmPlayer::start(*track, false); force_ui = true; }
                                KeyCode::Char('3') => { bgm.stop(); *track = BgmTrack::parse("champion"); *bgm = BgmPlayer::start(*track, false); force_ui = true; }
                                KeyCode::Char('4') => { bgm.stop(); *track = BgmTrack::parse("lavender"); *bgm = BgmPlayer::start(*track, false); force_ui = true; }
                                KeyCode::Char('5') => { bgm.toggle_mute(); force_ui = true; }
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
    if logs.len() > 24 { logs.remove(0); }
}

#[allow(clippy::too_many_arguments)]
fn execute_move(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &mut [Fighter],
    active: usize,
    p2: &mut Fighter,
    p1_attacks: bool,
    m_idx: usize,
    title: &str,
    weather: Weather,
    logs: &mut Vec<(String, Rgb)>,
    bgm_label: &str,
    rng: &mut u32,
    crit_bonus: bool,
) {
    let mut next_r = || -> u32 { *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223); *rng >> 16 };
    let r = next_r();

    let blocked = {
        let atk = if p1_attacks { &mut team[active] } else { &mut *p2 };
        match atk.status {
            Status::Sleep(rem) if rem > 1 => { atk.status = Status::Sleep(rem - 1); Some(format!("{} is fast asleep!", atk.name)) }
            Status::Sleep(_) => { atk.status = Status::None; None }
            Status::Paralyze if r % 4 == 0 => Some(format!("{} is paralyzed and can't move!", atk.name)),
            _ => None,
        }
    };
    if let Some(msg) = blocked {
        push_log(logs, msg.clone(), (255, 215, 70));
        animate_pause(out, gfx, team, active, p2, title, weather, logs, &msg, (255, 215, 70), bgm_label, Pose::default(), Pose::default(), 700);
        return;
    }

    let mv = {
        let atk = if p1_attacks { &mut team[active] } else { &mut *p2 };
        if atk.moves[m_idx].pp > 0 { atk.moves[m_idx].pp -= 1; }
        atk.moves[m_idx].clone()
    };
    let atk_name = if p1_attacks { team[active].name.clone() } else { p2.name.clone() };
    let atk_col = if p1_attacks { team[active].color } else { p2.color };

    animate_attack_fx(out, gfx, team, active, p2, title, weather, logs, &mv, p1_attacks, bgm_label);

    if !mv.target_self && ((r % 100) as i32) >= mv.accuracy {
        let msg = format!("{} used {} — MISSED!", atk_name, mv.name);
        push_log(logs, msg.clone(), (200, 200, 215));
        animate_pause(out, gfx, team, active, p2, title, weather, logs, &msg, (200, 200, 215), bgm_label, Pose::default(), Pose::default(), 650);
        return;
    }

    if mv.is_status {
        let mut msg = format!("{} used {}!", atk_name, mv.name);
        if mv.healing > 0 {
            let heal = {
                let atk = if p1_attacks { &mut team[active] } else { &mut *p2 };
                let h = (atk.max_hp * mv.healing / 100).max(25);
                atk.hp = (atk.hp + h).min(atk.max_hp);
                h
            };
            msg = format!("{} used {} and recovered +{} HP!", atk_name, mv.name, heal);
        } else if !mv.stat_changes.is_empty() {
            let tgt = if mv.target_self == p1_attacks { &mut team[active] } else { &mut *p2 };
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
            let def = if p1_attacks { &mut *p2 } else { &mut team[active] };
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
        push_log(logs, msg.clone(), atk_col);
        animate_pause(out, gfx, team, active, p2, title, weather, logs, &msg, atk_col, bgm_label, Pose::default(), Pose::default(), 720);
        return;
    }

    let crit_mod = if p1_attacks && crit_bonus { 8 } else { 16 };
    let crit = r % crit_mod == 0;
    let roll = 0.85 + ((r % 16) as f32 * 0.01);
    let (mut dmg, eff, ab) = if p1_attacks { calc_dmg(&mv, &team[active], p2, weather, crit, roll) } else { calc_dmg(&mv, p2, &team[active], weather, crit, roll) };

    if let Some(ab_name) = ab {
        let def = if p1_attacks { &mut *p2 } else { &mut team[active] };
        if ab_name == "Flash Fire" { def.flash_fire = true; }
        else if ab_name == "Water Absorb" || ab_name == "Volt Absorb" { def.hp = (def.hp + def.max_hp / 4).min(def.max_hp); }
        let msg = format!("{}'s {} negated {}!", def.name, ab_name, mv.name);
        push_log(logs, msg.clone(), (110, 235, 255));
        animate_pause(out, gfx, team, active, p2, title, weather, logs, &msg, (110, 235, 255), bgm_label, Pose::default(), Pose::default(), 750);
        return;
    }

    if eff == 0.0 {
        let def_name = if p1_attacks { &p2.name } else { &team[active].name };
        let msg = format!("{} used {} — It doesn't affect {}!", atk_name, mv.name, def_name);
        push_log(logs, msg.clone(), (180, 185, 200));
        animate_pause(out, gfx, team, active, p2, title, weather, logs, &msg, (180, 185, 200), bgm_label, Pose::default(), Pose::default(), 720);
        return;
    }

    let mut extra = String::new();
    {
        let def = if p1_attacks { &mut *p2 } else { &mut team[active] };
        if dmg >= def.hp && def.hp == def.max_hp && def.hp > 1 && def.ability_is("sturdy") {
            dmg = def.hp - 1;
            extra.push_str(" [Sturdy!]");
        }
        def.hp = (def.hp - dmg).max(0);
    }
    {
        let atk = if p1_attacks { &mut team[active] } else { &mut *p2 };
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
    push_log(logs, msg.clone(), col);
    animate_hit_blink(out, gfx, team, active, p2, title, weather, logs, &msg, col, !p1_attacks, bgm_label);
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

#[allow(clippy::too_many_arguments)]
fn run_interactive_duel(
    out: &mut io::Stdout,
    gfx: &mut ArenaGfx,
    team: &mut [Fighter],
    active: &mut usize,
    enemy: &mut Fighter,
    title: &str,
    bag: &mut Bag,
    can_catch: bool,
    relics: TowerRelics,
    bgm: &mut BgmPlayer,
    track: &mut BgmTrack,
) -> DuelOutcome {
    let mut rng = rand_seed();
    let (mut weather, entry_note) = trigger_entry_weather(&mut team[*active], enemy);
    let mut logs: Vec<(String, Rgb)> = Vec::new();
    push_log(&mut logs, format!("A wild {} appeared! What will {} do?", enemy.name, team[*active].name), (255, 225, 110));
    if let Some(note) = entry_note {
        push_log(&mut logs, note, (110, 235, 255));
    }
    let mut turns: u32 = 0;

    let _ = spawn_play_cry(enemy.id, enemy.raw_slug.clone(), enemy.cry_url.clone());

    loop {
        let action = wait_player_action(
            out, gfx, team, *active, enemy, title, weather,
            &logs, *bag, can_catch, false, bgm, track,
        );
        let bgm_lbl = if bgm.is_muted() { "OFF" } else { track.name() };

        match action {
            PlayerAction::Quit => return DuelOutcome::Fled,
            PlayerAction::Switch(new_i) => {
                *active = new_i;
                gfx.invalidate();
                let msg = format!("Go! {}!", team[*active].name);
                push_log(&mut logs, msg.clone(), team[*active].color);
                let _ = spawn_play_cry(team[*active].id, team[*active].raw_slug.clone(), team[*active].cry_url.clone());
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, team[*active].color, bgm_lbl, Pose::default(), Pose::default(), 650);
                let ai_m = ai_pick_move(enemy, &team[*active], weather);
                execute_move(out, gfx, team, *active, enemy, false, ai_m, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                turns += 1;
            }
            PlayerAction::HyperPotion => {
                bag.hyper_potions = bag.hyper_potions.saturating_sub(1);
                let heal = (team[*active].max_hp / 2).max(50);
                team[*active].hp = (team[*active].hp + heal).min(team[*active].max_hp);
                let msg = format!("Used Hyper Potion! {} recovered +{} HP!", team[*active].name, heal);
                push_log(&mut logs, msg.clone(), (90, 235, 115));
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, (90, 235, 115), bgm_lbl, Pose { hide: false, shift: 0, hop: 1 }, Pose::default(), 720);
                let ai_m = ai_pick_move(enemy, &team[*active], weather);
                execute_move(out, gfx, team, *active, enemy, false, ai_m, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                turns += 1;
            }
            PlayerAction::FullRestore => {
                bag.full_restores = bag.full_restores.saturating_sub(1);
                team[*active].hp = team[*active].max_hp;
                team[*active].status = Status::None;
                let msg = format!("Used Full Restore! {} is back at full HP & cured!", team[*active].name);
                push_log(&mut logs, msg.clone(), (80, 240, 255));
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, (80, 240, 255), bgm_lbl, Pose { hide: false, shift: 0, hop: 1 }, Pose::default(), 720);
                let ai_m = ai_pick_move(enemy, &team[*active], weather);
                execute_move(out, gfx, team, *active, enemy, false, ai_m, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                turns += 1;
            }
            PlayerAction::XAttack => {
                bag.x_attacks = bag.x_attacks.saturating_sub(1);
                team[*active].stages[0] = (team[*active].stages[0] + 2).clamp(-6, 6);
                team[*active].stages[2] = (team[*active].stages[2] + 2).clamp(-6, 6);
                let msg = format!("Used X-Attack! {}'s Attack & Sp. Atk rose sharply (+2)!", team[*active].name);
                push_log(&mut logs, msg.clone(), (255, 150, 85));
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, (255, 150, 85), bgm_lbl, Pose { hide: false, shift: 0, hop: 1 }, Pose::default(), 720);
                let ai_m = ai_pick_move(enemy, &team[*active], weather);
                execute_move(out, gfx, team, *active, enemy, false, ai_m, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                turns += 1;
            }
            PlayerAction::XSpeed => {
                bag.x_speeds = bag.x_speeds.saturating_sub(1);
                team[*active].stages[4] = (team[*active].stages[4] + 2).clamp(-6, 6);
                let msg = format!("Used X-Speed! {}'s Speed rose sharply (+2)!", team[*active].name);
                push_log(&mut logs, msg.clone(), (255, 215, 70));
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, (255, 215, 70), bgm_lbl, Pose { hide: false, shift: 0, hop: 1 }, Pose::default(), 720);
                let ai_m = ai_pick_move(enemy, &team[*active], weather);
                execute_move(out, gfx, team, *active, enemy, false, ai_m, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                turns += 1;
            }
            PlayerAction::Catch => {
                bag.ultra_balls = bag.ultra_balls.saturating_sub(1);
                let hp_frac = enemy.hp as f32 / enemy.max_hp.max(1) as f32;
                let status_bonus = if enemy.status != Status::None { 15.0 } else { 0.0 };
                let catch_chance = (((1.0 - hp_frac * 0.70) * 88.0) + status_bonus).clamp(18.0, 96.0) as u32;
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let roll = (rng >> 16) % 100;
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, "Threw an Ultra Ball... shake... shake...", (255, 110, 110), bgm_lbl, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 950);
                if roll < catch_chance {
                    let msg = format!("★ Gotcha! {} was caught! ★", enemy.name);
                    push_log(&mut logs, msg.clone(), (90, 240, 125));
                    animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, (90, 240, 125), bgm_lbl, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 1050);
                    return DuelOutcome::Caught(turns + 1);
                } else {
                    let msg = format!("Oh no! {} broke free from the Ultra Ball!", enemy.name);
                    push_log(&mut logs, msg.clone(), (255, 160, 80));
                    animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &msg, (255, 160, 80), bgm_lbl, Pose::default(), Pose::default(), 720);
                    let ai_m = ai_pick_move(enemy, &team[*active], weather);
                    execute_move(out, gfx, team, *active, enemy, false, ai_m, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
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
                    execute_move(out, gfx, team, *active, enemy, true, p_idx, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                    if enemy.hp > 0 && team[*active].hp > 0 {
                        execute_move(out, gfx, team, *active, enemy, false, ai_idx, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                    }
                } else {
                    execute_move(out, gfx, team, *active, enemy, false, ai_idx, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                    if team[*active].hp > 0 && enemy.hp > 0 {
                        execute_move(out, gfx, team, *active, enemy, true, p_idx, title, weather, &mut logs, bgm_lbl, &mut rng, relics.crit_bonus);
                    }
                }
            }
        }

        if enemy.hp > 0 && team[*active].hp > 0 {
            if let Some(m) = end_of_turn_tick(&mut team[*active], weather) {
                push_log(&mut logs, m.clone(), (255, 130, 90));
                animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &m, (255, 130, 90), bgm_lbl, Pose::default(), Pose::default(), 580);
            }
            if enemy.hp > 0 && team[*active].hp > 0 {
                if let Some(m) = end_of_turn_tick(enemy, weather) {
                    push_log(&mut logs, m.clone(), (255, 130, 90));
                    animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &m, (255, 130, 90), bgm_lbl, Pose::default(), Pose::default(), 580);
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
            push_log(&mut logs, win_msg.clone(), (90, 240, 125));
            animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &win_msg, (90, 240, 125), bgm_lbl, Pose::default(), Pose { hide: true, shift: 0, hop: 0 }, 1250);
            return DuelOutcome::PlayerWon(turns);
        }

        if team[*active].hp <= 0 {
            let faint_msg = format!("{} fainted!", team[*active].name);
            push_log(&mut logs, faint_msg.clone(), (255, 95, 95));
            animate_pause(out, gfx, team, *active, enemy, title, weather, &logs, &faint_msg, (255, 95, 95), bgm_lbl, Pose { hide: true, shift: 0, hop: 0 }, Pose::default(), 900);
            let alive: Vec<usize> = team.iter().enumerate().filter(|(_, f)| f.hp > 0).map(|(i, _)| i).collect();
            if alive.is_empty() {
                return DuelOutcome::PlayerLost(turns);
            } else if alive.len() == 1 {
                *active = alive[0];
                gfx.invalidate();
                push_log(&mut logs, format!("Go! {}!", team[*active].name), team[*active].color);
            } else {
                match wait_player_action(out, gfx, team, *active, enemy, title, weather, &logs, *bag, can_catch, true, bgm, track) {
                    PlayerAction::Switch(next_i) => {
                        *active = next_i;
                        gfx.invalidate();
                        push_log(&mut logs, format!("Go! {}!", team[*active].name), team[*active].color);
                    }
                    _ => return DuelOutcome::Fled,
                }
            }
        }
    }
}

pub fn run_fight_mode(p1_opt: Option<&str>, p2_opt: Option<&str>, muted: bool, shiny: bool, bgm_override: Option<BgmTrack>) {
    let is_ranked = p2_opt.is_none();
    let p1_query = match p1_opt {
        Some("--box") => {
            let bx = load_box_names();
            if bx.is_empty() { ((rand_seed() % 1025) + 1).to_string() }
            else { bx[(rand_seed() as usize) % bx.len()].clone() }
        }
        Some(q) => q.to_string(),
        None => ((rand_seed() % 1025) + 1).to_string(),
    };
    let p2_query = match p2_opt {
        Some("--box") => {
            let bx = load_box_names();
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
    let mut bag = Bag::for_ranked();

    let mut track = bgm_override.unwrap_or_else(|| auto_select_track(&f2.types, 0, false, false));
    let mut bgm = BgmPlayer::start(track, muted);
    let outcome = {
        let _guard = BattleScreenGuard::enter();
        let mut out = io::stdout();
        let mut gfx = ArenaGfx::new();
        let title = if is_ranked { format!("RANKED BATTLE | {} VS {}", p1_name, p2_name) }
            else { format!("CUSTOM BATTLE | {} VS {}", p1_name, p2_name) };
        run_interactive_duel(
            &mut out, &mut gfx, &mut team, &mut active, &mut f2,
            &title, &mut bag, is_ranked, TowerRelics::default(), &mut bgm, &mut track,
        )
    };
    let final_muted = bgm.is_muted();
    bgm.stop();

    match outcome {
        DuelOutcome::PlayerWon(turns) => {
            play_victory_fanfare(final_muted);
            println!("\n  {}", format!("VICTORY! {} defeated {} in {} turns!", p1_name, p2_name, turns).bright_green().bold());
            if is_ranked { record_ranked_result(true, &p1_name, &p2_name, turns); show_streak(); }
        }
        DuelOutcome::PlayerLost(turns) => {
            println!("\n  {}", format!("DEFEAT! {} was defeated by {} in {} turns.", p1_name, p2_name, turns).red().bold());
            if is_ranked { record_ranked_result(false, &p1_name, &p2_name, turns); show_streak(); }
        }
        DuelOutcome::Caught(turns) => {
            play_victory_fanfare(final_muted);
            println!("\n  {}", format!("CAUGHT! {} joined your PC Box in {} turns!", p2_name, turns).bright_yellow().bold());
            catch_pokemon(&p2_data);
            if is_ranked { record_ranked_result(true, &p1_name, &p2_name, turns); show_streak(); }
        }
        DuelOutcome::Fled => {
            println!("\n  {}\n", "Got away safely!".yellow());
        }
    }
}

fn pick_tower_relic(out: &mut io::Stdout, floor: u32, team: &mut [Fighter], relics: &mut TowerRelics, bag: &mut Bag) -> bool {
    let (tw, th) = term_dims();
    let w = tw.saturating_sub(4).clamp(44, 86);
    let col0 = tw.saturating_sub(w) / 2 + 1;
    let row0 = th.saturating_sub(11) / 2 + 1;
    let _ = write!(out, "\x1b_Ga=d,d=A\x1b\\\x1b[2J");
    let _ = write!(out, "\x1b[{};{}H{}", row0, col0, format!("╭{}╮", "─".repeat(w - 2)).bright_yellow());
    let _ = write!(out, "\x1b[{};{}H│ {} │", row0 + 1, col0, center_str(&format!("FLOOR {} CLEARED! CHOOSE A TOWER RELIC", floor), w - 4).bright_cyan().bold());
    let _ = write!(out, "\x1b[{};{}H{}", row0 + 2, col0, format!("├{}┤", "─".repeat(w - 2)).bright_yellow());
    let opts = [
        "[1] Sacred Elixir   — Full Team Heal + Revive + All PP + 1 Potion",
        "[2] Choice Relic    — +15% Atk & Sp.Atk permanently + Heal 50% HP",
        "[3] Aegis Relic     — +15% Max HP, Def & Sp.Def + Heal 50% HP",
        "[4] Razor Relic     — +18% Speed & 2x Crit Rate + 1 Full Restore",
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
                            bag.hyper_potions += 1;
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
                            bag.full_restores += 1;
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
            let mut bx = load_box_names();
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
    let mut bag = Bag::for_tower();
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
                &title, &mut bag, false, relics, &mut bgm, &mut track,
            ) {
                DuelOutcome::PlayerWon(_) => {
                    cleared = floor;
                    record_tower_floor(cleared);
                    if !pick_tower_relic(&mut out, floor, &mut team, &mut relics, &mut bag) {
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
    let final_muted = bgm.is_muted();
    bgm.stop();
    if cleared >= 7 {
        play_victory_fanfare(final_muted);
    }

    println!("\n  {}", format!("BATTLE TOWER RUN COMPLETE — Cleared {} Floor(s)!", cleared).bright_magenta().bold());
    show_streak();
}
