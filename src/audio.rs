use std::f32::consts::PI;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use colored::*;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
#[cfg(not(target_os = "android"))]
use rodio::{buffer::SamplesBuffer, OutputStream, Sink, Source};

use crate::{center_str, pad_right, term_dims, Rgb};

const SAMPLE_RATE: u32 = 22_050;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BgmTrack {
    Wild,
    Rival,
    Gym,
    EliteFour,
    Champion,
    Legendary,
    Frontier,
    Lavender,
}

const ALL_TRACKS: [BgmTrack; 8] = [
    BgmTrack::Wild,
    BgmTrack::Rival,
    BgmTrack::Gym,
    BgmTrack::EliteFour,
    BgmTrack::Champion,
    BgmTrack::Legendary,
    BgmTrack::Frontier,
    BgmTrack::Lavender,
];

impl BgmTrack {
    #[allow(dead_code)]
    pub fn all() -> &'static [BgmTrack] {
        &ALL_TRACKS
    }

    #[allow(dead_code)]
    pub fn from_index(idx: usize) -> Self {
        ALL_TRACKS[idx % ALL_TRACKS.len()]
    }

    #[allow(dead_code)]
    pub fn index(self) -> usize {
        ALL_TRACKS.iter().position(|&t| t == self).unwrap_or(0)
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "rival" | "silver" | "blue" | "gary" => Self::Rival,
            "gym" | "leader" | "battle" => Self::Gym,
            "elite" | "e4" | "elite4" | "elite-four" => Self::EliteFour,
            "champion" | "champ" | "cynthia" | "red" => Self::Champion,
            "legendary" | "legend" | "boss" | "uber" | "arceus" => Self::Legendary,
            "frontier" | "tower" | "brain" | "gauntlet" => Self::Frontier,
            "lavender" | "ghost" | "spooky" | "haunt" => Self::Lavender,
            _ => Self::Wild,
        }
    }

    #[allow(dead_code)]
    pub fn id(self) -> &'static str {
        match self {
            Self::Wild => "wild",
            Self::Rival => "rival",
            Self::Gym => "gym",
            Self::EliteFour => "elite4",
            Self::Champion => "champion",
            Self::Legendary => "legendary",
            Self::Frontier => "frontier",
            Self::Lavender => "lavender",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Wild => "Wild Encounter",
            Self::Rival => "Rival Showdown",
            Self::Gym => "Gym Leader",
            Self::EliteFour => "Elite Four",
            Self::Champion => "Champion Battle",
            Self::Legendary => "Legendary Boss",
            Self::Frontier => "Frontier Brain",
            Self::Lavender => "Lavender Town",
        }
    }

    #[allow(dead_code)]
    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Wild => "152 BPM • D Dorian Route Rush",
            Self::Rival => "164 BPM • E Minor Punk Riff",
            Self::Gym => "160 BPM • C Minor Stadium Anthem",
            Self::EliteFour => "168 BPM • F# Minor Iron March",
            Self::Champion => "176 BPM • G Minor Boss Arpeggio",
            Self::Legendary => "172 BPM • A Phrygian Mythic Clash",
            Self::Frontier => "170 BPM • B Minor Tower Fusion",
            Self::Lavender => "112 BPM • G Minor Spectral Bells",
        }
    }

    #[allow(dead_code)]
    pub fn color(self) -> Rgb {
        match self {
            Self::Wild => (95, 235, 130),
            Self::Rival => (255, 145, 70),
            Self::Gym => (80, 225, 255),
            Self::EliteFour => (195, 120, 255),
            Self::Champion => (255, 215, 70),
            Self::Legendary => (255, 85, 125),
            Self::Frontier => (110, 245, 210),
            Self::Lavender => (175, 135, 255),
        }
    }

    pub fn next(self) -> Self {
        Self::from_index(self.index() + 1)
    }

    #[allow(dead_code)]
    pub fn prev(self) -> Self {
        Self::from_index(self.index() + ALL_TRACKS.len() - 1)
    }
}

pub fn auto_select_track(types: &[String], floor: u32, is_boss: bool, is_champ: bool) -> BgmTrack {
    if is_champ { return BgmTrack::Champion; }
    if floor >= 8 { return BgmTrack::Frontier; }
    if is_boss { return BgmTrack::Legendary; }
    if floor >= 5 { return BgmTrack::EliteFour; }
    if floor >= 3 { return BgmTrack::Gym; }
    if floor >= 1 { return BgmTrack::Rival; }
    if types.iter().any(|t| t.eq_ignore_ascii_case("Ghost")) {
        return BgmTrack::Lavender;
    }
    if types.iter().any(|t| t.eq_ignore_ascii_case("Dragon") || t.eq_ignore_ascii_case("Psychic")) {
        return BgmTrack::EliteFour;
    }
    BgmTrack::Wild
}

fn midi_hz(m: i32) -> f32 {
    if m <= 0 { 0.0 } else { 440.0 * 2.0f32.powf((m - 69) as f32 / 12.0) }
}

fn pulse_wave(phase: f32, duty: f32) -> f32 {
    if (phase % 1.0) < duty { 1.0 } else { -1.0 }
}

fn tri_wave(phase: f32) -> f32 {
    let p = phase % 1.0;
    if p < 0.25 { p * 4.0 } else if p < 0.75 { 2.0 - p * 4.0 } else { p * 4.0 - 4.0 }
}

struct TrackScore {
    bpm: f32,
    duty: f32,
    lead: &'static [i32],
    arp: &'static [i32],
    bass: &'static [i32],
    drums: bool,
}

fn track_score(track: BgmTrack) -> TrackScore {
    match track {
        BgmTrack::Wild => TrackScore {
            bpm: 152.0, duty: 0.25, drums: true,
            lead: &[
                74, 77, 81, 79, 77, 74, 72, 74, 77, 81, 84, 81, 79, 77, 76, 0,
                74, 77, 81, 86, 84, 81, 79, 77, 76, 79, 81, 79, 77, 76, 74, 0,
            ],
            arp: &[
                62, 65, 69, 65, 62, 65, 69, 65, 60, 64, 67, 64, 60, 64, 67, 64,
                58, 62, 65, 62, 60, 64, 67, 64, 62, 65, 69, 65, 62, 65, 69, 65,
            ],
            bass: &[
                50, 50, 57, 50, 50, 50, 55, 57, 48, 48, 55, 48, 48, 50, 52, 55,
                46, 46, 53, 46, 48, 48, 55, 48, 50, 50, 57, 50, 53, 52, 50, 48,
            ],
        },
        BgmTrack::Rival => TrackScore {
            bpm: 164.0, duty: 0.25, drums: true,
            lead: &[
                76, 76, 79, 83, 81, 79, 76, 74, 76, 79, 83, 86, 83, 81, 79, 0,
                83, 86, 88, 86, 83, 81, 79, 76, 74, 76, 79, 76, 74, 71, 76, 0,
            ],
            arp: &[
                64, 67, 71, 67, 64, 67, 71, 67, 62, 66, 69, 66, 62, 66, 69, 66,
                60, 64, 67, 64, 62, 66, 69, 66, 64, 67, 71, 67, 64, 67, 71, 74,
            ],
            bass: &[
                40, 40, 52, 40, 40, 40, 50, 52, 43, 43, 55, 43, 42, 42, 54, 42,
                48, 48, 60, 48, 50, 50, 62, 50, 40, 40, 47, 50, 52, 50, 47, 43,
            ],
        },
        BgmTrack::Gym => TrackScore {
            bpm: 160.0, duty: 0.5, drums: true,
            lead: &[
                72, 75, 79, 79, 80, 79, 75, 72, 74, 77, 80, 79, 77, 74, 72, 0,
                79, 82, 84, 82, 80, 79, 77, 75, 74, 75, 77, 79, 80, 82, 84, 0,
            ],
            arp: &[
                60, 63, 67, 63, 60, 63, 67, 63, 62, 65, 68, 65, 58, 62, 65, 62,
                60, 63, 67, 63, 56, 60, 63, 60, 58, 62, 65, 62, 60, 63, 67, 72,
            ],
            bass: &[
                48, 48, 55, 48, 48, 48, 53, 55, 46, 46, 53, 46, 46, 46, 50, 53,
                44, 44, 51, 44, 46, 46, 53, 46, 48, 48, 55, 58, 60, 55, 51, 48,
            ],
        },
        BgmTrack::EliteFour => TrackScore {
            bpm: 168.0, duty: 0.25, drums: true,
            lead: &[
                78, 78, 81, 85, 83, 81, 78, 76, 78, 81, 85, 88, 85, 83, 81, 78,
                85, 83, 81, 78, 80, 83, 85, 81, 78, 76, 74, 76, 78, 81, 85, 0,
            ],
            arp: &[
                66, 69, 73, 69, 66, 69, 73, 69, 64, 68, 71, 68, 64, 68, 71, 68,
                62, 66, 69, 66, 64, 68, 71, 68, 66, 69, 73, 69, 66, 69, 73, 78,
            ],
            bass: &[
                42, 42, 49, 42, 42, 42, 54, 49, 40, 40, 47, 40, 44, 44, 52, 47,
                50, 50, 57, 50, 52, 52, 59, 52, 42, 42, 49, 52, 54, 49, 45, 42,
            ],
        },
        BgmTrack::Champion => TrackScore {
            bpm: 176.0, duty: 0.125, drums: true,
            lead: &[
                79, 82, 86, 91, 89, 86, 82, 79, 81, 84, 88, 86, 84, 81, 79, 77,
                79, 82, 86, 91, 93, 91, 89, 86, 84, 86, 89, 86, 82, 81, 79, 0,
            ],
            arp: &[
                67, 70, 74, 79, 74, 70, 67, 70, 65, 69, 72, 77, 72, 69, 65, 69,
                63, 67, 70, 75, 70, 67, 65, 69, 67, 70, 74, 77, 79, 74, 70, 67,
            ],
            bass: &[
                43, 55, 43, 55, 43, 55, 46, 55, 41, 53, 41, 53, 41, 53, 45, 53,
                39, 51, 39, 51, 41, 53, 41, 53, 43, 55, 46, 58, 50, 55, 43, 41,
            ],
        },
        BgmTrack::Legendary => TrackScore {
            bpm: 172.0, duty: 0.25, drums: true,
            lead: &[
                81, 82, 85, 88, 86, 85, 82, 81, 79, 81, 82, 86, 85, 82, 81, 0,
                88, 86, 85, 82, 81, 85, 88, 93, 89, 88, 86, 85, 82, 81, 81, 0,
            ],
            arp: &[
                69, 70, 73, 76, 73, 70, 69, 70, 67, 70, 74, 70, 67, 70, 74, 70,
                65, 69, 72, 69, 67, 70, 74, 70, 69, 73, 76, 73, 69, 73, 76, 81,
            ],
            bass: &[
                45, 45, 46, 45, 45, 45, 52, 45, 43, 43, 46, 43, 43, 43, 50, 43,
                41, 41, 48, 41, 43, 43, 50, 43, 45, 45, 52, 57, 52, 46, 45, 43,
            ],
        },
        BgmTrack::Frontier => TrackScore {
            bpm: 170.0, duty: 0.5, drums: true,
            lead: &[
                83, 86, 90, 88, 86, 83, 81, 78, 83, 86, 90, 93, 90, 88, 86, 0,
                90, 93, 95, 93, 90, 88, 86, 83, 81, 83, 86, 88, 90, 86, 83, 0,
            ],
            arp: &[
                71, 74, 78, 74, 71, 74, 78, 74, 69, 73, 76, 73, 69, 73, 76, 73,
                67, 71, 74, 71, 69, 73, 76, 73, 71, 74, 78, 74, 71, 74, 78, 83,
            ],
            bass: &[
                47, 54, 47, 59, 47, 54, 57, 54, 45, 52, 45, 57, 45, 52, 55, 52,
                43, 50, 43, 55, 45, 52, 45, 57, 47, 54, 59, 57, 54, 50, 47, 45,
            ],
        },
        BgmTrack::Lavender => TrackScore {
            bpm: 112.0, duty: 0.5, drums: false,
            lead: &[
                84, 91, 95, 90, 84, 91, 95, 90, 84, 91, 95, 90, 84, 91, 95, 90,
                79, 0, 79, 0, 76, 0, 76, 0, 79, 78, 76, 71, 73, 0, 73, 0,
            ],
            arp: &[
                72, 0, 79, 0, 83, 0, 78, 0, 72, 0, 79, 0, 83, 0, 78, 0,
                67, 0, 71, 0, 64, 0, 67, 0, 67, 0, 66, 0, 64, 0, 61, 0,
            ],
            bass: &[
                48, 0, 48, 0, 47, 0, 47, 0, 45, 0, 45, 0, 43, 0, 43, 0,
                48, 0, 48, 0, 47, 0, 47, 0, 45, 0, 43, 0, 42, 0, 40, 0,
            ],
        },
    }
}

fn synth_track_samples(track: BgmTrack) -> Vec<f32> {
    let sc = track_score(track);
    let step_sec = 60.0 / sc.bpm / 2.0;
    let step_samples = (SAMPLE_RATE as f32 * step_sec) as usize;
    let total_steps = sc.lead.len();
    let mut out = Vec::with_capacity(step_samples * total_steps);
    let mut noise: u32 = 0x1337_BEEF;

    for step in 0..total_steps {
        let f_lead = midi_hz(sc.lead[step]);
        let f_arp = midi_hz(sc.arp[step % sc.arp.len()]);
        let f_bass = midi_hz(sc.bass[step % sc.bass.len()]);
        let is_kick = sc.drums && step % 4 == 0;
        let is_snare = sc.drums && step % 4 == 2;
        let is_hat = sc.drums && step % 2 == 1;

        for s in 0..step_samples {
            let t = s as f32 / SAMPLE_RATE as f32;
            let frac = s as f32 / step_samples as f32;
            let env_lead = if frac < 0.05 { frac / 0.05 } else { (1.0 - frac * 0.62).max(0.0) };
            let env_arp = (1.0 - frac * 0.80).max(0.0);
            let env_bass = (1.0 - frac * 0.45).max(0.0);

            let mut v = 0.0f32;
            if f_lead > 0.0 {
                v += pulse_wave(t * f_lead, sc.duty) * 0.24 * env_lead;
            }
            if f_arp > 0.0 {
                v += pulse_wave(t * f_arp, 0.5) * 0.11 * env_arp;
            }
            if f_bass > 0.0 {
                v += tri_wave(t * f_bass) * 0.26 * env_bass;
            }
            if is_kick && frac < 0.35 {
                let kf = 135.0 * (1.0 - frac * 2.2).max(0.25);
                v += (2.0 * PI * kf * t).sin() * 0.28 * (1.0 - frac / 0.35);
            }
            if is_snare && frac < 0.28 {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = ((noise >> 16) as f32 / 32768.0) - 1.0;
                v += n * 0.16 * (1.0 - frac / 0.28);
            }
            if is_hat && frac < 0.12 {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = ((noise >> 16) as f32 / 32768.0) - 1.0;
                v += n * 0.07 * (1.0 - frac / 0.12);
            }
            out.push((v * 0.72).clamp(-0.95, 0.95));
        }
    }
    out
}

fn synth_jingle_samples(notes: &[(i32, f32)], duty: f32) -> Vec<f32> {
    let mut out = Vec::new();
    for &(midi, sec) in notes {
        let n = (SAMPLE_RATE as f32 * sec) as usize;
        let f1 = midi_hz(midi);
        let f2 = midi_hz(midi - 12);
        for s in 0..n {
            let t = s as f32 / SAMPLE_RATE as f32;
            let frac = s as f32 / n.max(1) as f32;
            let env = if frac < 0.04 { frac / 0.04 } else { (1.0 - frac * 0.55).max(0.0) };
            let mut v = 0.0f32;
            if f1 > 0.0 {
                v += pulse_wave(t * f1, duty) * 0.30 * env;
                v += tri_wave(t * f2) * 0.22 * env;
            }
            out.push(v.clamp(-0.95, 0.95));
        }
    }
    out
}

#[cfg(target_os = "android")]
fn write_wav_file(path: &std::path::Path, samples: &[f32]) -> io::Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        buf.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, buf)
}

fn play_oneshot_samples(samples: Vec<f32>, muted: bool) {
    if muted || samples.is_empty() { return; }
    thread::spawn(move || {
        #[cfg(not(target_os = "android"))]
        {
            let Ok((_stream, handle)) = OutputStream::try_default() else { return; };
            let Ok(sink) = Sink::try_new(&handle) else { return; };
            sink.set_volume(0.45);
            sink.append(SamplesBuffer::new(1, SAMPLE_RATE, samples));
            sink.sleep_until_end();
        }
        #[cfg(target_os = "android")]
        {
            use std::process::{Command, Stdio};
            let path = std::env::temp_dir().join("pokefact_jingle.wav");
            if write_wav_file(&path, &samples).is_ok() {
                let p = path.to_string_lossy().to_string();
                let players: &[(&str, &[&str])] = &[
                    ("play-audio", &[&p]),
                    ("mpv", &["--no-video", "--really-quiet", &p]),
                    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet", &p]),
                ];
                for (bin, args) in players {
                    if let Ok(st) = Command::new(bin).args(*args).stdout(Stdio::null()).stderr(Stdio::null()).status() {
                        if st.success() { return; }
                    }
                }
            }
        }
    });
}

pub fn play_victory_fanfare(muted: bool) {
    let notes: &[(i32, f32)] = &[
        (72, 0.11), (76, 0.11), (79, 0.11), (84, 0.24),
        (79, 0.12), (84, 0.42),
    ];
    play_oneshot_samples(synth_jingle_samples(notes, 0.25), muted);
}

#[allow(dead_code)]
pub fn play_defeat_dirge(muted: bool) {
    let notes: &[(i32, f32)] = &[
        (72, 0.18), (71, 0.18), (70, 0.18), (69, 0.22), (65, 0.45),
    ];
    play_oneshot_samples(synth_jingle_samples(notes, 0.5), muted);
}

pub struct BgmPlayer {
    stop_flag: Arc<AtomicBool>,
    mute_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl BgmPlayer {
    pub fn start(track: BgmTrack, muted: bool) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mute_flag = Arc::new(AtomicBool::new(muted));
        let sf = stop_flag.clone();
        let mf = mute_flag.clone();

        let handle = thread::spawn(move || {
            let samples = synth_track_samples(track);

            #[cfg(not(target_os = "android"))]
            {
                let Ok((_stream, handle)) = OutputStream::try_default() else { return; };
                let Ok(sink) = Sink::try_new(&handle) else { return; };
                sink.set_volume(if mf.load(Ordering::Relaxed) { 0.0 } else { 0.36 });
                sink.append(SamplesBuffer::new(1, SAMPLE_RATE, samples).repeat_infinite());
                while !sf.load(Ordering::Relaxed) {
                    let target = if mf.load(Ordering::Relaxed) { 0.0 } else { 0.36 };
                    if (sink.volume() - target).abs() > 0.01 {
                        sink.set_volume(target);
                    }
                    thread::sleep(Duration::from_millis(35));
                }
                sink.stop();
            }

            #[cfg(target_os = "android")]
            {
                use std::process::{Command, Stdio};
                let path = std::env::temp_dir().join(format!("pokefact_bgm_{}.wav", track.id()));
                if write_wav_file(&path, &samples).is_err() { return; }
                let p = path.to_string_lossy().to_string();
                let cmds: &[(&str, &[&str])] = &[
                    ("mpv", &["--no-video", "--really-quiet", "--loop=inf", &p]),
                    ("play-audio", &[&p]),
                    ("ffplay", &["-nodisp", "-loop", "0", "-loglevel", "quiet", &p]),
                ];
                while !sf.load(Ordering::Relaxed) {
                    if mf.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(80));
                        continue;
                    }
                    let mut spawned = None;
                    for (bin, args) in cmds {
                        if let Ok(child) = Command::new(bin).args(*args).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                            spawned = Some(child);
                            break;
                        }
                    }
                    let Some(mut child) = spawned else { return; };
                    loop {
                        if sf.load(Ordering::Relaxed) || mf.load(Ordering::Relaxed) {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        if let Ok(Some(_)) = child.try_wait() { break; }
                        thread::sleep(Duration::from_millis(45));
                    }
                }
            }
        });

        Self { stop_flag, mute_flag, handle: Some(handle) }
    }

    pub fn toggle_mute(&self) {
        let cur = self.mute_flag.load(Ordering::Relaxed);
        self.mute_flag.store(!cur, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.mute_flag.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for BgmPlayer {
    fn drop(&mut self) {
        self.stop();
    }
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
    let mut track = initial.map(BgmTrack::parse).unwrap_or(BgmTrack::Champion);
    let mut player = BgmPlayer::start(track, false);
    let _guard = RadioGuard::enter();
    let mut out = io::stdout();
    let start = Instant::now();

    loop {
        let (tw, th) = term_dims();
        let w = tw.saturating_sub(4).clamp(44, 88).min(tw);
        let cw = w.saturating_sub(4);
        let col0 = tw.saturating_sub(w) / 2 + 1;
        let row0 = th.saturating_sub(18) / 2 + 1;
        let col = track.color();
        let bv = "│".truecolor(col.0, col.1, col.2).to_string();
        let top = format!("╭{}╮", "─".repeat(w - 2)).truecolor(col.0, col.1, col.2);
        let sep = format!("├{}┤", "─".repeat(w - 2)).truecolor(col.0, col.1, col.2);
        let bot = format!("╰{}╯", "─".repeat(w - 2)).truecolor(col.0, col.1, col.2);

        let t = start.elapsed().as_secs_f32();
        let bars = 16usize.min(cw / 3).max(6);
        let mut eq_rows: Vec<String> = vec![String::new(); 4];
        for r in 0..4usize {
            let mut line = String::new();
            for b in 0..bars {
                let h = if player.is_muted() {
                    0.0
                } else {
                    (((t * 6.5 + b as f32 * 0.72).sin() * 0.5 + 0.5) * 4.0)
                        .max(((t * 3.8 + b as f32 * 1.1).cos() * 0.5 + 0.5) * 3.5)
                };
                let lvl = 4 - r;
                if h >= lvl as f32 - 0.35 {
                    line.push_str(&"██ ".truecolor(col.0, col.1, col.2).to_string());
                } else {
                    line.push_str(&"░░ ".truecolor(45, 48, 60).to_string());
                }
            }
            let vis = bars * 3;
            let lp = cw.saturating_sub(vis) / 2;
            eq_rows[r] = format!("{}{}{}", " ".repeat(lp), line, " ".repeat(cw.saturating_sub(vis + lp)));
        }

        let state = if player.is_muted() { "MUTED" } else { "PLAYING" };
        let mut buf = String::with_capacity(8192);
        buf.push_str("\x1b[?2026h\x1b[2J");
        let mut r = row0;
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, top)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str("POKEFACT POKE-RADIO — 8-BIT SYNTH JUKEBOX", cw).truecolor(255, 215, 70).bold(), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str(&format!("♪ {} [{}] — {}", track.name(), state, track.subtitle()), cw).truecolor(col.0, col.1, col.2).bold(), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep)); r += 1;
        for er in &eq_rows {
            buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, er, bv)); r += 1;
        }
        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep)); r += 1;

        for chunk in ALL_TRACKS.chunks(2) {
            let half = cw.saturating_sub(2) / 2;
            let gap = " ".repeat(cw.saturating_sub(half * 2));
            let fmt_t = |tr: BgmTrack| -> String {
                let active = tr == track;
                let s = format!("{}[{}] {}", if active { "▸ " } else { "  " }, tr.index() + 1, tr.name());
                let c = if active { (255, 215, 70) } else { tr.color() };
                if active { pad_right(&s, half).truecolor(c.0, c.1, c.2).bold().to_string() }
                else { pad_right(&s, half).truecolor(c.0, c.1, c.2).to_string() }
            };
            let left = fmt_t(chunk[0]);
            let right = chunk.get(1).map(|&tr| fmt_t(tr)).unwrap_or_else(|| " ".repeat(half));
            buf.push_str(&format!("\x1b[{};{}H{} {}{}{} {}", r, col0, bv, left, gap, right, bv));
            r += 1;
        }

        buf.push_str(&format!("\x1b[{};{}H{}", r, col0, sep)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{} {} {}", r, col0, bv, center_str("[1-8] Select Track  [←/→] Prev/Next  [SPACE/M] Mute  [F] Fanfare  [Q] Quit", cw).truecolor(175, 205, 235), bv)); r += 1;
        buf.push_str(&format!("\x1b[{};{}H{}\x1b[?2026l", r, col0, bot));
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();

        if event::poll(Duration::from_millis(85)).unwrap_or(false) {
            if let Ok(Event::Key(k)) = event::read() {
                if k.kind == KeyEventKind::Press {
                    if (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C')))
                        || matches!(k.code, KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc)
                    { break; }
                    match k.code {
                        KeyCode::Char(' ') | KeyCode::Char('m') | KeyCode::Char('M') => player.toggle_mute(),
                        KeyCode::Char('f') | KeyCode::Char('F') => play_victory_fanfare(player.is_muted()),
                        KeyCode::Right | KeyCode::Char('n') | KeyCode::Char('N') => {
                            let muted = player.is_muted();
                            player.stop();
                            track = track.next();
                            player = BgmPlayer::start(track, muted);
                        }
                        KeyCode::Left | KeyCode::Char('p') | KeyCode::Char('P') => {
                            let muted = player.is_muted();
                            player.stop();
                            track = track.prev();
                            player = BgmPlayer::start(track, muted);
                        }
                        KeyCode::Char(c) if ('1'..='8').contains(&c) => {
                            let idx = (c as usize) - ('1' as usize);
                            player.stop();
                            track = BgmTrack::from_index(idx);
                            player = BgmPlayer::start(track, false);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    player.stop();
}
