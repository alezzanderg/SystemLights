//! Background worker: owns the device connections (OpenRGB + native drivers) and renders effects.

use crate::audio::{AudioMeter, Levels};
use crate::config::{Effect, Look, State};
use crate::km7::{self, Km7};
use crate::km7mouse::{self, Km7Mouse};
use crate::minihub::{self, MiniHub};
use crate::openrgb::{self, Client};
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum Cmd {
    Set(State),
    Rescan,
    Quit,
}

/// One controllable device as the UI sees it.
#[derive(Clone, PartialEq, Debug)]
pub struct DevInfo {
    /// Stable key for per-device settings ("keyboard", "pump", "ram-1", …).
    pub key: String,
    pub name: String,
    pub leds: usize,
}

#[derive(Default)]
pub struct Shared {
    pub status: Mutex<String>,
    pub devices: Mutex<Vec<DevInfo>>,
}

/// All the lighting outputs we currently hold.
#[derive(Default)]
pub struct Outputs {
    pub openrgb: Option<Client>,
    pub km7: Option<Km7>,
    pub mouse: Option<Km7Mouse>,
    pub hub: Option<MiniHub>,
}

pub const KEYBOARD_KEY: &str = "keyboard";
pub const MOUSE_KEY: &str = "mouse";

impl Outputs {
    pub fn device_list(&self) -> Vec<DevInfo> {
        let dev = |key: &str, name: &str, leds: usize| DevInfo { key: key.into(), name: name.into(), leds };
        let mut v = Vec::new();
        if self.km7.is_some() {
            v.push(dev(KEYBOARD_KEY, "Keyboard", km7::LEDS));
        }
        if self.mouse.is_some() {
            v.push(dev(MOUSE_KEY, "Mouse", km7mouse::LEDS));
        }
        if let Some(h) = &self.hub {
            for (p, n) in h.port_leds().into_iter().enumerate() {
                if n > 0 {
                    v.push(dev(minihub::PORTS[p].0, minihub::PORTS[p].1, n));
                }
            }
        }
        if let Some(c) = &self.openrgb {
            v.extend(c.devices.iter().map(|d| dev(&d.key, &d.name, d.leds)));
        }
        v
    }

    /// Draw one frame everywhere, each device with its own resolved look; drops outputs that fail.
    pub fn render(&mut self, s: &State, t: f32, inp: &Inputs) {
        let px = |key: &str, dev: usize| {
            let look = s.resolve(key);
            move |i: usize, n: usize| look.map_or(0, |l| pixel(&l, t, inp, dev, i, n))
        };
        if let Some(k) = &self.km7 {
            if !k.set(px(KEYBOARD_KEY, 0)) {
                self.km7 = None;
            }
        }
        if let Some(m) = &self.mouse {
            if !m.set(px(MOUSE_KEY, 1)) {
                self.mouse = None;
            }
        }
        if let Some(h) = self.hub.as_mut() {
            let ports: [_; 4] = std::array::from_fn(|p| px(minihub::PORTS[p].0, 2 + p));
            if !h.set(|p, i, n| ports[p](i, n)) {
                self.hub = None;
            }
        }
        if let Some(c) = self.openrgb.as_mut() {
            if render_openrgb(c, s, t, inp, 6).is_err() {
                self.openrgb = None;
            }
        }
    }
}

pub fn spawn(initial: State, shared: Arc<Shared>, notify: Box<dyn Fn() + Send>) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel::<Cmd>();
    std::thread::Builder::new()
        .name("lights".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut state = initial;
            let mut out = Outputs::default();
            let mut next_connect = Instant::now();
            let mut next_km7 = Instant::now();
            let mut next_hub = Instant::now();
            let mut next_mouse = Instant::now();
            let mut mouse_note = String::new();
            let mut launched = false;
            let mut openrgb_note = String::from("connecting to OpenRGB…");
            let mut km7_note = String::new();
            let mut rescan = false;
            let mut last_rescan = Instant::now();
            let mut last_frame = Instant::now() - Duration::from_secs(3600);
            let mut cpu = CpuMeter::new();
            let mut audio: Option<AudioMeter> = None;
            let mut anim_t = 0.0f32;
            let mut last_tick = Instant::now();
            let mut beat_hue = 0.0f32;
            let mut music_t = 0.0f32;
            let mut beat_armed = true;
            let mut published: Option<(String, Vec<DevInfo>)> = None;

            loop {
                // ---- connect / reconnect outputs
                let now = Instant::now();
                if out.km7.is_none() && now >= next_km7 {
                    next_km7 = now + Duration::from_secs(5);
                    match Km7::open() {
                        Ok(k) => {
                            out.km7 = Some(k);
                            km7_note.clear();
                            last_frame = now - Duration::from_secs(3600);
                        }
                        Err(km7::OpenError::AccessDenied) => km7_note = "keyboard needs admin".into(),
                        Err(km7::OpenError::NotFound) => km7_note.clear(),
                    }
                }
                if out.mouse.is_none() && now >= next_mouse {
                    next_mouse = now + Duration::from_secs(5);
                    match Km7Mouse::open() {
                        Ok(m) => {
                            out.mouse = Some(m);
                            mouse_note.clear();
                            last_frame = now - Duration::from_secs(3600);
                        }
                        Err(km7::OpenError::AccessDenied) => mouse_note = "mouse needs admin".into(),
                        Err(km7::OpenError::NotFound) => mouse_note.clear(),
                    }
                }
                if out.hub.is_none() && now >= next_hub {
                    next_hub = now + Duration::from_secs(5);
                    if let Some(h) = MiniHub::open() {
                        out.hub = Some(h);
                        last_frame = now - Duration::from_secs(3600);
                    }
                }
                if out.openrgb.is_none() && now >= next_connect {
                    match Client::connect() {
                        Ok(mut c) => {
                            let _ = c.size_empty_zones(state.argb_leds);
                            let _ = c.set_custom_mode();
                            out.openrgb = Some(c);
                            openrgb_note.clear();
                            last_rescan = now;
                            last_frame = now - Duration::from_secs(3600);
                        }
                        Err(_) => {
                            openrgb_note = if !launched {
                                launched = true;
                                if openrgb::launch_openrgb(&state.openrgb_path) {
                                    "starting OpenRGB…".into()
                                } else {
                                    "OpenRGB not installed".into()
                                }
                            } else {
                                "OpenRGB not running".into()
                            };
                            next_connect = now + Duration::from_secs(3);
                        }
                    }
                }
                if let Some(c) = out.openrgb.as_mut() {
                    let due = rescan || c.list_changed || (c.devices.is_empty() && last_rescan.elapsed() > Duration::from_secs(2));
                    if due {
                        rescan = false;
                        last_rescan = Instant::now();
                        let argb = state.argb_leds;
                        if c.refresh().and_then(|_| c.size_empty_zones(argb)).and_then(|_| c.set_custom_mode()).is_err() {
                            out.openrgb = None;
                            openrgb_note = "lost connection to OpenRGB".into();
                        } else {
                            last_frame = now - Duration::from_secs(3600);
                        }
                    }
                }
                if rescan {
                    rescan = false;
                    next_km7 = Instant::now();
                    next_hub = Instant::now();
                    next_mouse = Instant::now();
                }

                // ---- draw: every frame when animated; static colours are re-sent every 10 s
                // (any device may have its own animated effect)
                let only_cpu = state.active_looks().all(|l| !l.sync && matches!(l.effect, Effect::Cpu | Effect::Static));
                let frame_every = if !state.animated() {
                    Duration::from_secs(10)
                } else if only_cpu {
                    Duration::from_millis(250)
                } else {
                    Duration::from_millis(33)
                };
                // The audio capture thread only runs while a music effect is shown somewhere.
                let want_audio = state.needs_audio();
                if want_audio && audio.is_none() {
                    audio = Some(AudioMeter::start());
                } else if !want_audio && audio.is_some() {
                    audio = None;
                }
                if last_frame.elapsed() >= frame_every {
                    last_frame = Instant::now();
                    // Animation clock runs at the chosen speed (and keeps its place when changed).
                    let now = Instant::now();
                    let dt = now.duration_since(last_tick).as_secs_f32().min(0.25);
                    last_tick = now;
                    anim_t += dt * state.speed as f32 / 100.0;
                    let t = anim_t;
                    let mut inp = Inputs::default();
                    if state.uses(|e| e == Effect::Cpu) {
                        inp.cpu = cpu.sample();
                    }
                    if let Some(a) = &audio {
                        inp.audio = a.levels();
                        // Beat: bass jumps above 0.7 after having dropped below 0.4 -> next colour.
                        let bass = inp.audio.bass;
                        let speed = state.speed as f32 / 100.0;
                        // Music clock for beat-synced effects: crawls in quiet parts, races with the bass…
                        music_t += dt * speed * (0.12 + 2.4 * bass.powf(1.4) + 0.5 * inp.audio.level);
                        if beat_armed && bass > 0.7 {
                            beat_armed = false;
                            beat_hue = (beat_hue + 0.381_966).rem_euclid(1.0); // golden-ratio step
                            music_t += 0.22 * speed; // …and jumps forward on every beat
                        } else if bass < 0.4 {
                            beat_armed = true;
                        }
                    }
                    inp.beat_hue = beat_hue;
                    inp.music_t = music_t;
                    let had_openrgb = out.openrgb.is_some();
                    out.render(&state, t, &inp);
                    if had_openrgb && out.openrgb.is_none() {
                        openrgb_note = "lost connection to OpenRGB".into();
                        next_connect = Instant::now() + Duration::from_secs(2);
                    }
                }

                // ---- publish status to the UI when it changes
                let devices = out.device_list();
                let mut status = match devices.len() {
                    0 => "no devices".to_string(),
                    1 => "1 device".to_string(),
                    n => format!("{n} devices"),
                };
                // e.g. "4 devices · keyboard, mouse need admin"
                let admin: Vec<&str> = [(!km7_note.is_empty(), "keyboard"), (!mouse_note.is_empty(), "mouse")]
                    .into_iter()
                    .filter_map(|(need, what)| need.then_some(what))
                    .collect();
                if !admin.is_empty() {
                    let verb = if admin.len() == 1 { "needs" } else { "need" };
                    status = format!("{status} · {} {verb} admin", admin.join(", "));
                }
                if !openrgb_note.is_empty() {
                    status = format!("{status} · {openrgb_note}");
                }
                if published.as_ref() != Some(&(status.clone(), devices.clone())) {
                    *shared.status.lock().unwrap() = status.clone();
                    *shared.devices.lock().unwrap() = devices.clone();
                    published = Some((status, devices));
                    notify();
                }

                // ---- wait for the next frame or a command
                let wait = frame_every.saturating_sub(last_frame.elapsed()).max(Duration::from_millis(5));
                let wait = if out.km7.is_none() || out.mouse.is_none() || out.hub.is_none() || out.openrgb.is_none() { wait.min(Duration::from_secs(1)) } else { wait };
                let mut handle = |cmd: Cmd| -> bool {
                    match cmd {
                        Cmd::Set(s) => {
                            state = s;
                            last_frame = Instant::now() - Duration::from_secs(3600);
                        }
                        Cmd::Rescan => rescan = true,
                        Cmd::Quit => return false,
                    }
                    true
                };
                match rx.recv_timeout(wait) {
                    Ok(cmd) => {
                        if !handle(cmd) {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                let mut quit = false;
                while let Ok(cmd) = rx.try_recv() {
                    quit |= !handle(cmd);
                }
                if quit {
                    break;
                }
            }
        })
        .expect("spawn worker");
    tx
}

pub fn scale(rgb: u32, f: f32) -> u32 {
    let f = f.clamp(0.0, 1.0);
    let ch = |s: u32| (((rgb >> s) & 0xFF) as f32 * f + 0.5) as u32;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub fn hsv(h: f32, s: f32, v: f32) -> u32 {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let i = h.floor() as i32;
    let f = h - i as f32;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    let c = |x: f32| (x * 255.0 + 0.5) as u32;
    (c(r) << 16) | (c(g) << 8) | c(b)
}

const AURORA: [u32; 4] = [0x00FFA0, 0x20FF40, 0x8040FF, 0x0080FF];
const OCEAN: [u32; 4] = [0x0010FF, 0x0080FF, 0x00E0FF, 0x0030A0];
const SUNSET: [u32; 4] = [0xFF3000, 0xFF7000, 0xFF0060, 0x8000FF];

fn lerp_rgb(a: u32, b: u32, f: f32) -> u32 {
    let ch = |sh: u32| {
        let (x, y) = (((a >> sh) & 0xFF) as f32, ((b >> sh) & 0xFF) as f32);
        ((x + (y - x) * f) + 0.5) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Smooth cyclic gradient through `pal` at position `u` (wraps every 1.0).
fn palette(pal: &[u32], u: f32) -> u32 {
    let x = u.rem_euclid(1.0) * pal.len() as f32;
    let k = x.floor() as usize % pal.len();
    let f = x - x.floor();
    let f = f * f * (3.0 - 2.0 * f);
    lerp_rgb(pal[k], pal[(k + 1) % pal.len()], f)
}

/// Deterministic pseudo-random value in 0..1 for an integer pair.
fn hash(a: u32, b: u32) -> f32 {
    let mut h = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Smooth 1-D value noise in 0..1 (one random value per whole `t`, eased between).
fn noise(seed: u32, t: f32) -> f32 {
    let k = t.floor();
    let f = t - k;
    let f = f * f * (3.0 - 2.0 * f);
    let k = k as i64 as u32;
    hash(seed, k) + (hash(seed, k.wrapping_add(1)) - hash(seed, k)) * f
}

/// Live inputs some effects react to.
#[derive(Clone, Copy, Default)]
pub struct Inputs {
    pub cpu: f32,
    pub audio: Levels,
    /// Hue offset that jumps on every detected beat (0..1).
    pub beat_hue: f32,
    /// Animation clock that moves with the music (for beat-synced effects).
    pub music_t: f32,
}

/// Rotate the hue of an RGB colour by `off` (0..1), keeping saturation and value.
fn hue_shift(rgb: u32, off: f32) -> u32 {
    let (r, g, b) = (((rgb >> 16) & 0xFF) as f32 / 255.0, ((rgb >> 8) & 0xFF) as f32 / 255.0, (rgb & 0xFF) as f32 / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let d = mx - mn;
    if d <= 0.0 || mx <= 0.0 {
        return rgb; // grey/white has no hue to rotate
    }
    let h = if mx == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } / 6.0;
    hsv(h + off, d / mx, mx)
}

/// Colour of LED `i` of `n` on device number `dev` at time `t`, for look `s`.
pub fn pixel(s: &Look, t: f32, inp: &Inputs, dev: usize, i: usize, n: usize) -> u32 {
    let cpu_load = inp.cpu;
    let Levels { level, bass, treble } = inp.audio;
    let mut b = s.brightness as f32 / 100.0;
    // Beat sync: same movement, driven by the music clock, plus a brightness pulse on the bass.
    let synced = s.sync && s.effect.can_sync();
    let t = if synced { inp.music_t } else { t };
    if synced {
        b *= 0.45 + 0.55 * bass;
    }
    let pos = i as f32 / n.max(12) as f32; // 0..1 along the device
    let seed = (dev as u32).wrapping_mul(1009).wrapping_add(i as u32);
    match s.effect {
        Effect::Static => scale(s.color, b),
        Effect::Breathe => {
            let phase = (1.0 - (t * std::f32::consts::TAU / 4.0).cos()) / 2.0;
            scale(s.color, b * (0.06 + 0.94 * phase))
        }
        Effect::Rainbow => hsv(t * 0.12 + dev as f32 * 0.17 + pos, 1.0, b),
        // 0% load = green (hue 1/3), 100% = red (hue 0)
        Effect::Cpu => hsv((1.0 - cpu_load) / 3.0, 1.0, b),
        Effect::Cycle => hsv(t * 0.06, 1.0, b),
        Effect::Wave => {
            let w = 0.5 + 0.5 * (std::f32::consts::TAU * (pos * 1.5 - t * 0.5)).sin();
            scale(s.color, b * (0.12 + 0.88 * w * w))
        }
        Effect::Comet => {
            let n = n.max(1) as f32;
            let head = (t * 0.4 + dev as f32 * 0.21).rem_euclid(1.0) * n;
            let behind = (head - i as f32).rem_euclid(n); // distance behind the head
            let tail = (-behind / (n * 0.18).max(2.0)).exp();
            scale(s.color, b * (0.04 + 0.96 * tail))
        }
        Effect::Twinkle => {
            let spark = ((noise(seed, t * 1.3) - 0.62) / 0.38).clamp(0.0, 1.0);
            let base = scale(s.color, 0.14);
            let peak = lerp_rgb(s.color, 0xFFFFFF, 0.45);
            scale(lerp_rgb(base, peak, spark), b)
        }
        Effect::Fire => {
            let flick = noise(seed, t * 7.0) * 0.6 + noise(seed ^ 0x55, t * 2.3) * 0.4;
            let hue = 0.005 + 0.075 * flick; // deep red .. orange-yellow
            hsv(hue, 1.0, b * (0.3 + 0.7 * flick))
        }
        Effect::Aurora => {
            let drift = noise(dev as u32 + 77, t * 0.25) * 0.35;
            let glow = 0.55 + 0.45 * noise(seed, t * 0.6);
            scale(palette(&AURORA, pos * 0.6 + t * 0.04 + drift), b * glow)
        }
        Effect::Ocean => {
            let swell = 0.6 + 0.4 * (std::f32::consts::TAU * (pos - t * 0.15)).sin().abs();
            scale(palette(&OCEAN, pos * 0.8 + t * 0.07), b * swell)
        }
        Effect::Sunset => scale(palette(&SUNSET, pos * 0.5 + t * 0.03 + dev as f32 * 0.1), b),
        Effect::Music => {
            // Each device is a VU meter: lit up to the loudness, colours drift with the treble,
            // everything punches with the bass. Single-LED devices just pulse.
            let hue = inp.beat_hue + t * 0.02 + treble * 0.22 + dev as f32 * 0.11;
            if n <= 2 {
                return hsv(hue, 1.0, b * (0.12 + 0.88 * bass));
            }
            let along = i as f32 / (n - 1) as f32;
            let lit = along <= level * 1.08;
            let v = if lit { 0.35 + 0.65 * bass } else { 0.04 + 0.22 * bass };
            hsv(hue + along * 0.33, 1.0, b * v)
        }
        Effect::Beat => {
            // Starts from your colour and jumps to a new one on every beat; hits with the bass,
            // strong beats flash towards white. White/grey has no hue, so it starts white and
            // then jumps through full colours from the first beat on.
            let col = if hue_shift(s.color, 0.5) == s.color && inp.beat_hue > 0.0 {
                hsv(inp.beat_hue, 1.0, 1.0)
            } else {
                hue_shift(s.color, inp.beat_hue)
            };
            let punch = bass * bass;
            let flash = ((bass - 0.8) * 4.0).clamp(0.0, 0.6);
            scale(lerp_rgb(col, 0xFFFFFF, flash), b * (0.05 + 0.95 * punch))
        }
    }
}

/// One representative colour for the global look (window accent, tray icon).
pub fn preview(s: &State) -> u32 {
    preview_look(&s.look())
}

/// One representative colour for a look.
pub fn preview_look(s: &Look) -> u32 {
    match s.effect {
        e if e.uses_color() => s.color,
        Effect::Rainbow => 0xC060FF,
        Effect::Cpu => 0x40D060,
        Effect::Cycle => 0x00C8FF,
        Effect::Fire => 0xFF4A00,
        Effect::Aurora => AURORA[0],
        Effect::Music => 0xFF2D95,
        Effect::Ocean => OCEAN[1],
        _ => SUNSET[2],
    }
}

pub fn render_openrgb(c: &mut Client, s: &State, t: f32, inp: &Inputs, first_dev: usize) -> io::Result<()> {
    for di in 0..c.devices.len() {
        let look = s.resolve(&c.devices[di].key);
        c.update_device(di, |i, n| look.map_or(0, |l| pixel(&l, t, inp, first_dev + di, i, n)))?;
    }
    Ok(())
}

struct CpuMeter {
    last: (u64, u64),
    level: f32,
}

impl CpuMeter {
    fn new() -> Self {
        CpuMeter { last: Self::times(), level: 0.0 }
    }
    fn times() -> (u64, u64) {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetSystemTimes;
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (z, z, z);
        unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        let v = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        (v(idle), v(kernel) + v(user)) // kernel time includes idle
    }
    fn sample(&mut self) -> f32 {
        let now = Self::times();
        let (di, dt) = (now.0.wrapping_sub(self.last.0), now.1.wrapping_sub(self.last.1));
        self.last = now;
        if dt > 0 {
            let load = 1.0 - di as f32 / dt as f32;
            self.level += (load.clamp(0.0, 1.0) - self.level) * 0.35;
        }
        self.level
    }
}
