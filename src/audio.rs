use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "android")]
use std::fs;
#[cfg(target_os = "android")]
use std::path::PathBuf;

use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

use crate::{center_str, pad_right, term_dims, Rgb};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BgmTrack {
    Wild,
    Gym,
    Champion,
    Lavender,
}

impl BgmTrack {
    pub fn all() -> [BgmTrack; 4] {
        [BgmTrack::Wild, BgmTrack::Gym, BgmTrack::Champion, BgmTrack::Lavender]
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "wild" | "route" | "encounter" => BgmTrack::Wild,
            "gym" | "leader" | "battle" => BgmTrack::Gym,
            "champion" | "champ" | "boss" | "elite" => BgmTrack::Champion,
            "lavender" | "ghost" | "spooky" | "tower" => BgmTrack::Lavender,
            _ => BgmTrack::Gym,
        }
    }

    #[allow(dead_code)]
    pub fn id(self) -> &'static str {
        match self {
            BgmTrack::Wild => "wild",
            BgmTrack::Gym => "gym",
            BgmTrack::Champion => "champion",
            BgmTrack::Lavender => "lavender",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            BgmTrack::Wild => "Wild Encounter",
            BgmTrack::Gym => "Gym Leader Clash",
            BgmTrack::Champion => "Champion Final Duel",
            BgmTrack::Lavender => "Lavender Midnight",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            BgmTrack::Wild => "Upbeat E-minor adventure riff | 12.5% Pulse + Bass",
            BgmTrack::Gym => "Heroic A-minor tactical anthem | 25% Pulse + Drums",
            BgmTrack::Champion => "High-tempo D-minor boss theme | Dual Harmony Lead",
            BgmTrack::Lavender => "Eerie minor-key chime arpeggio | Ghostly Sine Bells",
        }
    }

    pub fn bpm_label(self) -> &'static str {
        match self {
            BgmTrack::Wild => "182 BPM",
            BgmTrack::Gym => "158 BPM",
            BgmTrack::Champion => "206 BPM",
            BgmTrack::Lavender => "115 BPM",
        }
    }

    pub fn step_secs(self) -> f32 {
        match self {
            BgmTrack::Wild => 0.165,
            BgmTrack::Gym => 0.190,
            BgmTrack::Champion => 0.145,
            BgmTrack::Lavender => 0.260,
        }
    }

    pub fn accent(self) -> Rgb {
        match self {
            BgmTrack::Wild => (95, 230, 125),
            BgmTrack::Gym => (255, 210, 70),
            BgmTrack::Champion => (255, 95, 95),
            BgmTrack::Lavender => (185, 125, 255),
        }
    }

    pub fn next(self) -> Self {
        match self {
            BgmTrack::Wild => BgmTrack::Gym,
            BgmTrack::Gym => BgmTrack::Champion,
            BgmTrack::Champion => BgmTrack::Lavender,
            BgmTrack::Lavender => BgmTrack::Wild,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            BgmTrack::Wild => BgmTrack::Lavender,
            BgmTrack::Gym => BgmTrack::Wild,
            BgmTrack::Champion => BgmTrack::Gym,
            BgmTrack::Lavender => BgmTrack::Champion,
        }
    }
}

pub fn auto_select_track(types: &[String], streak: u32, is_boss: bool, is_ranked: bool) -> BgmTrack {
    if is_boss || streak >= 5 {
        BgmTrack::Champion
    } else if types.iter().any(|t| t.eq_ignore_ascii_case("Ghost")) {
        BgmTrack::Lavender
    } else if is_ranked {
        BgmTrack::Gym
    } else {
        BgmTrack::Wild
    }
}

fn note_freq(midi: i32) -> f32 {
    if midi <= 0 { 0.0 } else { 440.0 * 2.0f32.powf((midi - 69) as f32 / 12.0) }
}

fn encode_wav_pcm16(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples { out.extend_from_slice(&s.to_le_bytes()); }
    out
}

fn track_pattern(track: BgmTrack) -> ([i32; 64], [i32; 64], [i32; 64]) {
    match track {
        BgmTrack::Wild => (
            [
                64,67,71,76,74,71,67,64, 67,71,74,79,76,74,71,0,
                69,72,76,81,79,76,72,69, 71,74,78,76,74,71,67,0,
                76,0,74,71,72,0,71,67, 69,71,72,74,76,0,79,0,
                78,76,74,71,72,74,76,74, 71,74,76,79,76,0,0,0,
            ],
            [
                0,0,0,0,0,0,0,0, 0,0,0,0,0,0,0,0,
                0,0,0,0,0,0,0,0, 0,0,0,0,0,0,0,0,
                71,0,71,67,67,0,67,64, 64,67,69,71,71,0,74,0,
                74,71,71,67,69,71,71,71, 67,71,71,74,71,0,0,0,
            ],
            [
                40,52,40,52,43,55,43,55, 43,55,43,55,47,59,47,59,
                45,57,45,57,48,60,48,60, 47,59,47,59,43,55,47,59,
                40,52,47,52,48,60,43,55, 45,57,48,60,40,52,43,55,
                42,54,47,59,45,57,47,59, 43,55,47,59,40,52,40,0,
            ],
        ),
        BgmTrack::Gym => (
            [
                69,0,72,76,74,0,72,71, 69,0,72,74,76,0,0,0,
                77,0,76,74,72,0,71,69, 68,0,71,74,76,0,0,0,
                81,0,79,76,77,0,76,74, 72,0,76,79,81,0,0,0,
                74,0,77,74,72,0,76,72, 71,0,74,76,69,0,0,0,
            ],
            [
                64,0,69,72,69,0,67,67, 64,0,69,71,72,0,0,0,
                72,0,72,69,69,0,67,64, 64,0,68,71,71,0,0,0,
                76,0,76,72,72,0,72,69, 69,0,72,76,76,0,0,0,
                69,0,74,69,69,0,72,69, 68,0,71,71,64,0,0,0,
            ],
            [
                45,45,52,45,45,45,52,45, 48,48,55,48,48,48,55,48,
                41,41,48,41,43,43,50,43, 40,40,47,40,44,44,52,44,
                45,45,52,45,41,41,48,41, 48,48,55,48,43,43,50,43,
                50,50,57,50,48,48,55,48, 40,40,47,44,45,45,52,0,
            ],
        ),
        BgmTrack::Champion => (
            [
                62,65,69,74,73,74,77,74, 76,74,72,70,69,70,72,69,
                74,0,77,76,74,72,70,69, 67,69,70,74,73,0,76,0,
                77,79,81,77,76,77,79,76, 74,76,77,74,73,74,76,73,
                81,0,79,77,76,74,72,70, 69,73,76,81,74,0,0,0,
            ],
            [
                57,62,65,69,69,69,74,69, 72,70,69,67,65,67,69,65,
                69,0,74,72,70,69,67,65, 62,65,67,70,69,0,73,0,
                74,76,77,74,72,74,76,72, 70,72,74,70,69,70,73,69,
                77,0,76,74,72,70,69,67, 64,69,73,76,69,0,0,0,
            ],
            [
                38,50,38,50,38,50,45,50, 46,58,46,58,45,57,45,57,
                43,55,43,55,41,53,41,53, 46,58,46,58,45,57,45,52,
                38,50,41,53,43,55,48,60, 46,58,43,55,45,57,49,61,
                46,58,48,60,50,62,46,58, 45,57,49,57,38,50,38,0,
            ],
        ),
        BgmTrack::Lavender => (
            [
                72,79,83,78,72,79,83,78, 72,79,83,78,72,79,83,78,
                79,0,79,0,76,0,76,0, 79,78,76,71,73,0,0,0,
                79,0,78,0,76,0,72,0, 71,72,76,79,78,0,0,0,
                72,79,83,78,76,72,71,67, 66,67,71,72,0,0,0,0,
            ],
            [
                60,0,67,0,66,0,67,0, 60,0,67,0,66,0,67,0,
                64,0,67,0,60,0,64,0, 63,0,67,0,61,0,0,0,
                64,0,66,0,64,0,60,0, 59,0,64,0,66,0,0,0,
                60,0,67,0,64,0,59,0, 54,0,59,0,60,0,0,0,
            ],
            [
                48,0,0,0,47,0,0,0, 48,0,0,0,46,0,0,0,
                40,0,0,0,48,0,0,0, 47,0,0,0,45,0,0,0,
                40,0,0,0,42,0,0,0, 43,0,0,0,42,0,0,0,
                48,0,0,0,47,0,0,0, 42,0,47,0,48,0,0,0,
            ],
        ),
    }
}

fn synth_track_wav(track: BgmTrack) -> Vec<u8> {
    let sr = 22050u32;
    let step_len = (sr as f32 * track.step_secs()) as usize;
    let (lead, harm, bass) = track_pattern(track);
    let mut samples = Vec::with_capacity(lead.len() * step_len);
    let mut rng = 0x51A7_9C31u32;
    let duty = match track {
        BgmTrack::Wild => 0.125,
        BgmTrack::Gym => 0.25,
        BgmTrack::Champion => 0.25,
        BgmTrack::Lavender => 0.50,
    };

    for step in 0..lead.len() {
        let (lf, hf, bf) = (note_freq(lead[step]), note_freq(harm[step]), note_freq(bass[step]));
        let is_lavender = track == BgmTrack::Lavender;
        let is_kick = !is_lavender && (step % 4 == 0 || (track == BgmTrack::Champion && step % 8 == 6));
        let is_snare = !is_lavender && (step % 4 == 2 || (track == BgmTrack::Champion && step % 16 == 15));
        let is_hat = track == BgmTrack::Wild && step % 2 == 1;

        for i in 0..step_len {
            let t = i as f32 / sr as f32;
            let frac = i as f32 / step_len as f32;
            let atk = (i as f32 / if is_lavender { 240.0 } else { 120.0 }).min(1.0);

            let sig = if is_lavender {
                let vib = 1.0 + 0.004 * (t * 5.5 * std::f32::consts::TAU).sin();
                let bell_env = atk * (1.0 - frac * 0.82).max(0.05);
                let l_sig = if lf > 0.0 {
                    let s1 = (t * lf * vib * std::f32::consts::TAU).sin();
                    let s2 = (t * lf * 2.0 * std::f32::consts::TAU).sin() * 0.25;
                    (s1 + s2) * 0.24 * bell_env
                } else { 0.0 };
                let h_sig = if hf > 0.0 {
                    (t * hf * std::f32::consts::TAU).sin() * 0.16 * atk * (1.0 - frac * 0.65).max(0.08)
                } else { 0.0 };
                let b_sig = if bf > 0.0 {
                    let p = (t * bf) % 1.0;
                    (if p < 0.5 { 4.0 * p - 1.0 } else { 3.0 - 4.0 * p }) * 0.20 * atk * (1.0 - frac * 0.35).max(0.15)
                } else { 0.0 };
                l_sig + h_sig + b_sig
            } else {
                let l_env = atk * (1.0 - frac * 0.52).max(0.16);
                let b_env = atk * (1.0 - frac * 0.38).max(0.24);
                let l_sig = if lf > 0.0 { (if (t * lf) % 1.0 < duty { 1.0 } else { -1.0 }) * 0.21 * l_env } else { 0.0 };
                let h_sig = if hf > 0.0 { (if (t * hf) % 1.0 < 0.5 { 1.0 } else { -1.0 }) * 0.12 * l_env } else { 0.0 };
                let b_sig = if bf > 0.0 {
                    let p = (t * bf) % 1.0;
                    (if p < 0.5 { 4.0 * p - 1.0 } else { 3.0 - 4.0 * p }) * 0.26 * b_env
                } else { 0.0 };
                let p_sig = if is_snare && i < 820 {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    (((rng >> 16) as f32 / 32768.0) - 1.0) * 0.12 * (1.0 - i as f32 / 820.0)
                } else if is_kick && i < 380 {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let thump = (t * (135.0 - 95.0 * (i as f32 / 380.0)) * std::f32::consts::TAU).sin();
                    thump * 0.18 * (1.0 - i as f32 / 380.0)
                } else if is_hat && i < 180 {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    (((rng >> 16) as f32 / 32768.0) - 1.0) * 0.06 * (1.0 - i as f32 / 180.0)
                } else { 0.0 };
                l_sig + h_sig + b_sig + p_sig
            };

            samples.push((sig.clamp(-0.95, 0.95) * 14800.0) as i16);
        }
    }
    encode_wav_pcm16(&samples, sr)
}

fn synth_victory_fanfare_wav() -> Vec<u8> {
    let sr = 22050u32;
    let mut samples = Vec::new();
    for &(midi, dur) in &[(72, 0.16), (76, 0.16), (79, 0.16), (84, 0.38), (79, 0.18), (84, 0.78)] {
        let len = (sr as f32 * dur) as usize;
        let (f1, f2) = (note_freq(midi), note_freq(midi - 12));
        for i in 0..len {
            let t = i as f32 / sr as f32;
            let env = (i as f32 / 140.0).min(1.0) * (1.0 - (i as f32 / len as f32) * 0.55).max(0.12);
            let sq = if (t * f1) % 1.0 < 0.3 { 1.0 } else { -1.0 };
            let harm = if (t * f2) % 1.0 < 0.5 { 0.6 } else { -0.6 };
            samples.push((((sq * 0.30 + harm * 0.20) * env) * 15500.0) as i16);
        }
    }
    encode_wav_pcm16(&samples, sr)
}

pub struct BgmPlayer {
    track: BgmTrack,
    running: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    #[cfg(target_os = "android")]
    child: Arc<std::sync::Mutex<Option<std::process::Child>>>,
}

impl BgmPlayer {
    pub fn start(track: BgmTrack, initially_muted: bool) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let muted = Arc::new(AtomicBool::new(initially_muted));
        let wav = synth_track_wav(track);

        #[cfg(target_os = "android")]
        let child_slot: Arc<std::sync::Mutex<Option<std::process::Child>>> = Arc::new(std::sync::Mutex::new(None));

        #[cfg(target_os = "android")]
        {
            let (run_c, mute_c, child_c) = (Arc::clone(&running), Arc::clone(&muted), Arc::clone(&child_slot));
            let fname = format!("pokefact_bgm_{}.wav", track.id());
            thread::spawn(move || {
                use std::process::{Command, Stdio};
                let mut dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                dir.push(".pokefact_cries");
                let _ = fs::create_dir_all(&dir);
                let path = dir.join(fname);
                if fs::write(&path, &wav).is_err() { return; }
                let p = path.to_string_lossy().to_string();
                let bin_opt = if Command::new("play-audio").arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
                    Some(("play-audio", vec![p.clone()]))
                } else if Command::new("mpv").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
                    Some(("mpv", vec!["--no-video".into(), "--really-quiet".into(), p.clone()]))
                } else { None };
                let Some((bin, args)) = bin_opt else { return; };

                while run_c.load(Ordering::SeqCst) {
                    if mute_c.load(Ordering::SeqCst) { thread::sleep(Duration::from_millis(100)); continue; }
                    let Ok(ch) = Command::new(bin).args(&args).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return; };
                    if let Ok(mut g) = child_c.lock() { *g = Some(ch); }
                    loop {
                        if !run_c.load(Ordering::SeqCst) || mute_c.load(Ordering::SeqCst) {
                            if let Ok(mut g) = child_c.lock() {
                                if let Some(ref mut c) = *g { let _ = c.kill(); let _ = c.wait(); }
                                *g = None;
                            }
                            break;
                        }
                        let done = child_c.lock().ok().map(|mut g| g.as_mut().map(|c| matches!(c.try_wait(), Ok(Some(_)) | Err(_))).unwrap_or(true)).unwrap_or(true);
                        if done { if let Ok(mut g) = child_c.lock() { *g = None; } break; }
                        thread::sleep(Duration::from_millis(60));
                    }
                }
            });
        }

        #[cfg(not(target_os = "android"))]
        {
            let (run_c, mute_c) = (Arc::clone(&running), Arc::clone(&muted));
            thread::spawn(move || {
                use rodio::{Decoder, OutputStream, Sink, Source};
                use std::io::Cursor;
                let Ok((_stream, handle)) = OutputStream::try_default() else { return; };
                let Ok(sink) = Sink::try_new(&handle) else { return; };
                let Ok(source) = Decoder::new(Cursor::new(wav)) else { return; };
                sink.set_volume(0.35);
                sink.append(source.repeat_infinite());
                if mute_c.load(Ordering::SeqCst) { sink.pause(); }
                let mut was_m = mute_c.load(Ordering::SeqCst);
                while run_c.load(Ordering::SeqCst) {
                    let cur_m = mute_c.load(Ordering::SeqCst);
                    if cur_m != was_m { if cur_m { sink.pause(); } else { sink.play(); } was_m = cur_m; }
                    thread::sleep(Duration::from_millis(40));
                }
                sink.stop();
            });
        }

        Self { track, running, muted, #[cfg(target_os = "android")] child: child_slot }
    }

    pub fn toggle_mute(&self) -> bool {
        let next = !self.muted.load(Ordering::SeqCst);
        self.muted.store(next, Ordering::SeqCst);
        next
    }

    pub fn is_muted(&self) -> bool { self.muted.load(Ordering::SeqCst) }
    pub fn track(&self) -> BgmTrack { self.track }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        #[cfg(target_os = "android")]
        if let Ok(mut g) = self.child.lock() {
            if let Some(ref mut c) = *g { let _ = c.kill(); let _ = c.wait(); }
            *g = None;
        }
    }
}

impl Drop for BgmPlayer {
    fn drop(&mut self) { self.stop(); }
}

pub fn play_victory_fanfare(muted: bool) {
    if muted { return; }
    let wav = synth_victory_fanfare_wav();
    thread::spawn(move || {
        #[cfg(target_os = "android")]
        {
            use std::process::{Command, Stdio};
            let mut dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
            dir.push(".pokefact_cries");
            let _ = fs::create_dir_all(&dir);
            let path = dir.join("pokefact_victory_bgm.wav");
            if fs::write(&path, &wav).is_ok() {
                let p = path.to_string_lossy().to_string();
                let _ = Command::new("play-audio").arg(&p).stdout(Stdio::null()).stderr(Stdio::null()).status()
                    .or_else(|_| Command::new("mpv").args(["--no-video", "--really-quiet", &p]).stdout(Stdio::null()).stderr(Stdio::null()).status());
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            use rodio::{Decoder, OutputStream, Sink};
            use std::io::Cursor;
            if let Ok((_s, h)) = OutputStream::try_default() {
                if let Ok(sink) = Sink::try_new(&h) {
                    if let Ok(src) = Decoder::new(Cursor::new(wav)) {
                        sink.set_volume(0.45);
                        sink.append(src);
                        sink.sleep_until_end();
                    }
                }
            }
        }
    });
}

struct RadioGuard { used_stty: bool }

impl RadioGuard {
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

impl Drop for RadioGuard {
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

pub fn run_jukebox_mode(initial: Option<&str>) {
    let mut track = initial.map(BgmTrack::parse).unwrap_or(BgmTrack::Gym);
    let _guard = RadioGuard::enter();
    let mut player = BgmPlayer::start(track, false);
    let mut track_start = Instant::now();
    let mut out = io::stdout();
    let mut last_draw = Instant::now() - Duration::from_secs(1);

    loop {
        if event::poll(Duration::from_millis(25)).unwrap_or(false) {
            if let Ok(ev) = event::read() {
                if let Event::Key(k) = ev {
                    if matches!(k.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                        if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                            || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                        { break; }
                        let mut switch_to = None;
                        match k.code {
                            KeyCode::Char('1') => switch_to = Some(BgmTrack::Wild),
                            KeyCode::Char('2') => switch_to = Some(BgmTrack::Gym),
                            KeyCode::Char('3') => switch_to = Some(BgmTrack::Champion),
                            KeyCode::Char('4') => switch_to = Some(BgmTrack::Lavender),
                            KeyCode::Right | KeyCode::Char('n') | KeyCode::Char('N') => switch_to = Some(track.next()),
                            KeyCode::Left | KeyCode::Char('p') | KeyCode::Char('P') => switch_to = Some(track.prev()),
                            KeyCode::Char(' ') | KeyCode::Char('m') | KeyCode::Char('M') => {
                                player.toggle_mute();
                                last_draw = Instant::now() - Duration::from_secs(1);
                            }
                            _ => {}
                        }
                        if let Some(nt) = switch_to {
                            if nt != track {
                                let was_muted = player.is_muted();
                                player.stop();
                                track = nt;
                                player = BgmPlayer::start(track, was_muted);
                                track_start = Instant::now();
                                last_draw = Instant::now() - Duration::from_secs(1);
                            }
                        }
                    }
                }
            }
        }

        if last_draw.elapsed() < Duration::from_millis(75) { continue; }
        last_draw = Instant::now();

        let (tw, th) = term_dims();
        let box_w = tw.saturating_sub(4).clamp(34, 96);
        let (inner, cw) = (box_w - 2, box_w - 4);
        let margin = " ".repeat(tw.saturating_sub(box_w) / 2);
        let ac = player.track().accent();
        let bv = "│".truecolor(ac.0, ac.1, ac.2).to_string();

        let (lead, harm, bass) = track_pattern(track);
        let elapsed = track_start.elapsed().as_secs_f32();
        let step_f = elapsed / track.step_secs();
        let step = (step_f as usize) % 64;
        let beat_decay = (1.0 - (step_f.fract() * 0.75)).max(0.2);

        let vis_h: usize = if th >= 28 { 10 } else if th >= 22 { 7 } else { 5 };
        let n_bars: usize = (cw / 3).clamp(8, 24);
        let bar_gap = 1usize;
        let bar_w = if n_bars * 3 <= cw { 2 } else { 1 };
        let vis_w = n_bars * bar_w + n_bars.saturating_sub(1) * bar_gap;
        let vis_lp = " ".repeat(cw.saturating_sub(vis_w) / 2);
        let vis_rp = " ".repeat(cw.saturating_sub(vis_w + cw.saturating_sub(vis_w) / 2));

        let mut heights = vec![0usize; n_bars];
        if !player.is_muted() {
            let (ln, hn, bn) = (lead[step], harm[step], bass[step]);
            for (bi, h_slot) in heights.iter_mut().enumerate() {
                let pos = bi as f32 / (n_bars.saturating_sub(1).max(1)) as f32;
                let mut e = 0.08f32;
                if bn > 0 {
                    let b_center = ((bn - 36) as f32 / 30.0).clamp(0.0, 0.35);
                    e += (1.0 - ((pos - b_center).abs() * 4.5).min(1.0)) * 0.78 * beat_decay;
                }
                if hn > 0 {
                    let h_center = 0.35 + ((hn - 54) as f32 / 30.0).clamp(0.0, 0.30);
                    e += (1.0 - ((pos - h_center).abs() * 4.2).min(1.0)) * 0.65 * beat_decay;
                }
                if ln > 0 {
                    let l_center = 0.50 + ((ln - 60) as f32 / 26.0).clamp(0.0, 0.48);
                    e += (1.0 - ((pos - l_center).abs() * 4.0).min(1.0)) * 0.92 * beat_decay;
                }
                let ripple = ((elapsed * 6.0 + bi as f32 * 0.7).sin() * 0.08).abs();
                *h_slot = (((e + ripple).clamp(0.05, 1.0)) * vis_h as f32).round() as usize;
            }
        }

        let secs = track_start.elapsed().as_secs();
        let status = if player.is_muted() { "PAUSED / MUTED" } else { "PLAYING" };
        let top_pad = th.saturating_sub(vis_h + 14) / 2;

        let mut buf = String::with_capacity(12288);
        buf.push_str("\x1b[?2026h\x1b[H");
        for _ in 0..top_pad { buf.push_str("\x1b[K\r\n"); }
        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("╭{}╮", "─".repeat(inner)).truecolor(ac.0, ac.1, ac.2)));
        buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str("POKE-RADIO 8-BIT CHIPTUNE JUKEBOX", cw).truecolor(ac.0, ac.1, ac.2).bold(), bv));
        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(inner)).truecolor(ac.0, ac.1, ac.2)));

        let np = format!("NOW {}: {} [{}]  {:02}:{:02}", status, track.name().to_uppercase(), track.bpm_label(), secs / 60, secs % 60);
        buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(&np, cw).truecolor(245, 248, 255).bold(), bv));
        buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(track.subtitle(), cw).dimmed(), bv));
        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(inner)).truecolor(ac.0, ac.1, ac.2)));

        for r in (1..=vis_h).rev() {
            let mut row_s = String::new();
            for (bi, &bh) in heights.iter().enumerate() {
                if bh >= r {
                    let frac = r as f32 / vis_h as f32;
                    let col = if frac > 0.78 { (255, 235, 110) } else if frac > 0.45 { ac } else { (ac.0 / 2 + 30, ac.1 / 2 + 30, ac.2 / 2 + 40) };
                    row_s.push_str(&"█".repeat(bar_w).truecolor(col.0, col.1, col.2).to_string());
                } else {
                    row_s.push_str(&"·".repeat(bar_w).truecolor(45, 50, 62).to_string());
                }
                if bi + 1 < n_bars { row_s.push(' '); }
            }
            buf.push_str(&format!("{}{} {}{}{} {}\x1b[K\r\n", margin, bv, vis_lp, row_s, vis_rp, bv));
        }

        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(inner)).truecolor(ac.0, ac.1, ac.2)));
        for (i, t) in BgmTrack::all().iter().enumerate() {
            let active = *t == track;
            let mark = if active { "▸" } else { " " };
            let line = format!("{} [{}] {:<21} ({})", mark, i + 1, t.name(), t.bpm_label());
            let styled = if active {
                let tc = t.accent();
                pad_right(&line, cw).truecolor(tc.0, tc.1, tc.2).bold().to_string()
            } else {
                pad_right(&line, cw).truecolor(175, 185, 200).to_string()
            };
            buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, styled, bv));
        }

        buf.push_str(&format!("{}{}\x1b[K\r\n", margin, format!("├{}┤", "─".repeat(inner)).truecolor(ac.0, ac.1, ac.2)));
        let ctrls = if cw >= 58 {
            "[1-4] Pick Track   [←/→] Prev/Next   [SPACE/M] Pause/Mute   [Q] Quit"
        } else {
            "[1-4]Track [←/→]Skip [SPC]Mute [Q]Quit"
        };
        buf.push_str(&format!("{}{} {} {}\x1b[K\r\n", margin, bv, center_str(ctrls, cw).truecolor(170, 200, 230), bv));
        buf.push_str(&format!("{}{}\x1b[K\r\n\x1b[J\x1b[?2026l", margin, format!("╰{}╯", "─".repeat(inner)).truecolor(ac.0, ac.1, ac.2)));

        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();
    }
}
