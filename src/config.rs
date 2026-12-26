//! Lighting state, persisted to %APPDATA%\SystemLights\settings.ini

use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    Static,
    Breathe,
    Rainbow,
    Cpu,
    Cycle,
    Wave,
    Comet,
    Twinkle,
    Fire,
    Aurora,
    Ocean,
    Sunset,
    Music,
    Beat,
}

/// (effect, settings/CLI key, menu label, short label for the window)
pub const EFFECTS: [(Effect, &str, &str, &str); 14] = [
    (Effect::Static, "static", "Static", "Static"),
    (Effect::Breathe, "breathe", "Breathing", "Breathe"),
    (Effect::Rainbow, "rainbow", "Rainbow wave", "Rainbow"),
    (Effect::Cpu, "cpu", "CPU load (green → red)", "CPU"),
    (Effect::Cycle, "cycle", "Colour cycle", "Cycle"),
    (Effect::Wave, "wave", "Wave (your colour)", "Wave"),
    (Effect::Comet, "comet", "Comet (your colour)", "Comet"),
    (Effect::Twinkle, "twinkle", "Twinkle (your colour)", "Twinkle"),
    (Effect::Fire, "fire", "Fire", "Fire"),
    (Effect::Aurora, "aurora", "Aurora", "Aurora"),
    (Effect::Ocean, "ocean", "Ocean", "Ocean"),
    (Effect::Sunset, "sunset", "Sunset", "Sunset"),
    (Effect::Music, "music", "Music (VU meter)", "Music"),
    (Effect::Beat, "beat", "Beat (your colour)", "Beat"),
];

pub const PRESETS: [(&str, u32); 9] = [
    ("Red", 0xFF0000),
    ("Orange", 0xFF6000),
    ("Yellow", 0xFFD000),
    ("Green", 0x00FF00),
    ("Cyan", 0x00FFFF),
    ("Blue", 0x0000FF),
    ("Purple", 0x8000FF),
    ("Pink", 0xFF00A0),
    ("White", 0xFFFFFF),
];

pub const BRIGHTNESS: [u8; 5] = [100, 75, 50, 25, 10];

impl Effect {
    pub fn key(self) -> &'static str {
        EFFECTS.iter().find(|e| e.0 == self).unwrap().1
    }
    pub fn label(self) -> &'static str {
        EFFECTS.iter().find(|e| e.0 == self).unwrap().2
    }
    pub fn short(self) -> &'static str {
        EFFECTS.iter().find(|e| e.0 == self).unwrap().3
    }
    pub fn parse(s: &str) -> Option<Effect> {
        let s = s.to_ascii_lowercase();
        let s = match s.as_str() {
            "breathing" => "breathe",
            "stars" | "sparkle" => "twinkle",
            "flame" => "fire",
            "audio" | "vu" => "music",
            "bass" => "beat",
            other => other,
        };
        EFFECTS.iter().find(|e| e.1 == s).map(|e| e.0)
    }
    /// Does this effect use the user's chosen colour (vs. its own palette)?
    pub fn uses_color(self) -> bool {
        matches!(self, Effect::Static | Effect::Breathe | Effect::Wave | Effect::Comet | Effect::Twinkle | Effect::Beat)
    }
    /// Does this effect listen to what the PC is playing?
    pub fn uses_audio(self) -> bool {
        matches!(self, Effect::Music | Effect::Beat)
    }
    /// Can this effect be synced to the beat? (Music/Beat already are; CPU follows the CPU.)
    pub fn can_sync(self) -> bool {
        !matches!(self, Effect::Music | Effect::Beat | Effect::Cpu)
    }
}

/// What a device shows: effect, colour, brightness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub effect: Effect,
    pub color: u32,
    pub brightness: u8,
    /// Move the effect to the music: its animation speeds up on every beat.
    pub sync: bool,
}

impl Look {
    /// Same rules for the global look and a device's own look.
    fn edit(&mut self, c: &Change) {
        match *c {
            Change::Color(rgb) | Change::DeviceColor(_, rgb) => {
                self.color = rgb & 0xFFFFFF;
                // Picking a colour while a palette effect runs switches to a colour effect.
                if !self.effect.uses_color() {
                    self.effect = Effect::Static;
                }
            }
            Change::Effect(e) | Change::DeviceEffect(_, e) => self.effect = e,
            Change::Brightness(b) | Change::DeviceBrightness(_, b) => self.brightness = b.clamp(1, 100),
            Change::Sync(on) | Change::DeviceSync(_, on) => self.sync = on,
            _ => {}
        }
    }
}

/// Per-device settings. A device either follows the global look or has its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceCfg {
    pub disabled: bool,
    pub own: Option<Look>,
}

#[derive(Clone, Debug)]
pub struct State {
    pub effect: Effect,
    pub color: u32, // 0xRRGGBB
    pub brightness: u8,
    pub sync: bool,
    /// Animation speed in percent: 25 (0.25×) .. 400 (4×).
    pub speed: u16,
    pub on: bool,
    pub openrgb_path: String,
    /// LEDs to assume on unconfigured motherboard ARGB headers (0 = leave them alone).
    pub argb_leds: usize,
    /// LEDs on the iBUYPOWER Mini Hub strip ports 3 and 4 (None = use HYTE's layout).
    pub hub_strip1: Option<usize>,
    pub hub_strip2: Option<usize>,
    /// Per-device overrides, by device key (see engine::DevInfo::key). Missing = follow, on.
    pub devices: std::collections::BTreeMap<String, DeviceCfg>,
}

impl Default for State {
    fn default() -> Self {
        State {
            effect: Effect::Static,
            color: 0x8000FF,
            brightness: 100,
            sync: false,
            speed: 100,
            on: true,
            openrgb_path: String::new(),
            argb_leds: 40,
            hub_strip1: None,
            hub_strip2: None,
            devices: Default::default(),
        }
    }
}

pub enum Change {
    Color(u32),
    Effect(Effect),
    Brightness(u8),
    Speed(u16),
    On(bool),
    /// Turn one device on/off (keeps its settings).
    DeviceEnabled(String, bool),
    /// Drop a device's own look: it follows the global one again.
    DeviceFollow(String),
    DeviceColor(String, u32),
    DeviceEffect(String, Effect),
    DeviceBrightness(String, u8),
    /// Sync the (global / a device's) effect to the beat.
    Sync(bool),
    DeviceSync(String, bool),
}

pub const SPEED_MIN: u16 = 25;
pub const SPEED_MAX: u16 = 400;
/// Speeds offered in the tray menu: (percent, label)
pub const SPEEDS: [(u16, &str); 5] = [(25, "Very slow"), (50, "Slow"), (100, "Normal"), (200, "Fast"), (400, "Very fast")];

/// "1×", "0.5×", "2.5×"…
pub fn speed_label(pct: u16) -> String {
    let x = pct as f32 / 100.0;
    let s = format!("{x:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s}×")
}

impl State {
    pub fn apply(&mut self, c: &Change) {
        match c {
            Change::Color(_) | Change::Effect(_) | Change::Brightness(_) | Change::Sync(_) => {
                let mut l = self.look();
                l.edit(c);
                self.set_look(l);
                self.on = true;
            }
            Change::Speed(s) => self.speed = (*s).clamp(SPEED_MIN, SPEED_MAX),
            Change::On(on) => self.on = *on,
            Change::DeviceEnabled(key, en) => {
                self.devices.entry(key.clone()).or_default().disabled = !en;
                if *en {
                    self.on = true;
                }
            }
            Change::DeviceFollow(key) => {
                if let Some(d) = self.devices.get_mut(key) {
                    d.own = None;
                }
            }
            Change::DeviceColor(key, _)
            | Change::DeviceEffect(key, _)
            | Change::DeviceBrightness(key, _)
            | Change::DeviceSync(key, _) => {
                let global = self.look();
                let d = self.devices.entry(key.clone()).or_default();
                let mut l = d.own.unwrap_or(global);
                l.edit(c);
                d.own = Some(l);
                d.disabled = false; // editing a device turns it on
                self.on = true;
            }
        }
        // Don't keep entries that say nothing.
        self.devices.retain(|_, d| *d != DeviceCfg::default());
    }

    /// The global look.
    pub fn look(&self) -> Look {
        Look { effect: self.effect, color: self.color, brightness: self.brightness, sync: self.sync }
    }

    fn set_look(&mut self, l: Look) {
        self.effect = l.effect;
        self.color = l.color;
        self.brightness = l.brightness;
        self.sync = l.sync;
    }

    pub fn device(&self, key: &str) -> DeviceCfg {
        self.devices.get(key).cloned().unwrap_or_default()
    }

    /// What device `key` should show right now (None = dark).
    pub fn resolve(&self, key: &str) -> Option<Look> {
        if !self.on {
            return None;
        }
        match self.devices.get(key) {
            Some(d) if d.disabled => None,
            Some(d) => Some(d.own.unwrap_or(self.look())),
            None => Some(self.look()),
        }
    }

    /// Looks in use right now (global + every device's own).
    pub fn active_looks(&self) -> impl Iterator<Item = Look> + '_ {
        let global = self.on.then_some(self.look());
        let own = self.devices.values().filter(|d| self.on && !d.disabled).filter_map(|d| d.own);
        global.into_iter().chain(own)
    }

    pub fn active_effects(&self) -> impl Iterator<Item = Effect> + '_ {
        self.active_looks().map(|l| l.effect)
    }

    /// Anything moving? (a beat-synced static colour pulses, so it counts)
    pub fn animated(&self) -> bool {
        self.active_looks().any(|l| l.effect != Effect::Static || l.sync)
    }

    pub fn uses(&self, f: impl Fn(Effect) -> bool) -> bool {
        self.active_effects().any(f)
    }

    /// Does anything need the audio capture?
    pub fn needs_audio(&self) -> bool {
        self.active_looks().any(|l| l.effect.uses_audio() || (l.sync && l.effect.can_sync()))
    }

    pub fn describe(&self) -> String {
        if !self.on {
            return "Off".into();
        }
        match self.effect {
            e if e.uses_color() => format!("{} #{:06X} {}%", e.short(), self.color, self.brightness),
            e => format!("{} {}%", e.label(), self.brightness),
        }
    }
}

pub fn parse_color(s: &str) -> Option<u32> {
    if let Some(p) = PRESETS.iter().find(|p| p.0.eq_ignore_ascii_case(s)) {
        return Some(p.1);
    }
    let h = s.trim_start_matches('#');
    if h.len() == 6 {
        u32::from_str_radix(h, 16).ok()
    } else {
        None
    }
}

fn parse_on_off(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        _ => Err(format!("expected on/off, got '{v}'")),
    }
}

/// Parse a command like `color ff0000`, `effect rainbow`, `brightness 50`, `off`, `on`.
pub fn parse_command(args: &[&str]) -> Result<Change, String> {
    let arg = |i: usize| args.get(i).copied().ok_or_else(|| format!("'{}' needs a value", args[0]));
    match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("color") | Some("colour") => {
            let v = arg(1)?;
            parse_color(v).map(Change::Color).ok_or_else(|| format!("bad color '{v}' (use RRGGBB or a name)"))
        }
        Some("effect") => {
            let v = arg(1)?;
            Effect::parse(v).map(Change::Effect).ok_or_else(|| format!("unknown effect '{v}'"))
        }
        Some("brightness") => {
            let v = arg(1)?;
            v.trim_end_matches('%').parse::<u8>().map(Change::Brightness).map_err(|_| format!("bad brightness '{v}'"))
        }
        Some("speed") => {
            let v = arg(1)?;
            v.trim_end_matches('%').parse::<u16>().map(Change::Speed).map_err(|_| format!("bad speed '{v}' (25-400)"))
        }
        Some("sync") => Ok(Change::Sync(parse_on_off(arg(1)?)?)),
        Some("on") => Ok(Change::On(true)),
        Some("off") => Ok(Change::On(false)),
        // device <key> on|off|follow|color X|effect E|brightness N
        Some("device") => {
            let key = arg(1)?.to_ascii_lowercase();
            let what = args.get(2).map(|s| s.to_ascii_lowercase()).ok_or("device needs: on|off|follow|color|effect|brightness")?;
            let val = || args.get(3).copied().ok_or_else(|| format!("'device {key} {what}' needs a value"));
            match what.as_str() {
                "on" => Ok(Change::DeviceEnabled(key, true)),
                "off" => Ok(Change::DeviceEnabled(key, false)),
                "follow" | "all" | "reset" => Ok(Change::DeviceFollow(key)),
                "color" | "colour" => {
                    let v = val()?;
                    parse_color(v).map(|c| Change::DeviceColor(key, c)).ok_or_else(|| format!("bad color '{v}'"))
                }
                "effect" => {
                    let v = val()?;
                    Effect::parse(v).map(|e| Change::DeviceEffect(key, e)).ok_or_else(|| format!("unknown effect '{v}'"))
                }
                "brightness" => {
                    let v = val()?;
                    v.trim_end_matches('%').parse().map(|b| Change::DeviceBrightness(key, b)).map_err(|_| format!("bad brightness '{v}'"))
                }
                "sync" => {
                    let on = parse_on_off(val()?)?;
                    Ok(Change::DeviceSync(key, on))
                }
                other => Err(format!("unknown device action '{other}'")),
            }
        }
        // shortcuts: `systemlights red`, `systemlights rainbow`
        Some(s) => {
            if let Some(c) = parse_color(s) {
                Ok(Change::Color(c))
            } else if let Some(e) = Effect::parse(s) {
                Ok(Change::Effect(e))
            } else {
                Err(format!("unknown command '{s}'"))
            }
        }
        None => Err("no command".into()),
    }
}

fn path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("SystemLights").join("settings.ini"))
}

pub fn load() -> State {
    match path().and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(text) => parse_settings(&text),
        None => State::default(),
    }
}

pub fn parse_settings(text: &str) -> State {
    let mut s = State::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "effect" => s.effect = Effect::parse(v).unwrap_or(s.effect),
            "color" => s.color = parse_color(v).unwrap_or(s.color),
            "brightness" => s.brightness = v.parse::<u8>().map(|b| b.clamp(1, 100)).unwrap_or(s.brightness),
            "speed" => s.speed = v.parse::<u16>().map(|x| x.clamp(SPEED_MIN, SPEED_MAX)).unwrap_or(s.speed),
            "sync" => s.sync = v == "true",
            "on" => s.on = v != "false",
            "openrgb" => s.openrgb_path = v.to_string(),
            "argb_leds" => s.argb_leds = v.parse::<usize>().map(|n| n.min(500)).unwrap_or(s.argb_leds),
            "hub_strip1" => s.hub_strip1 = v.parse().ok(),
            "hub_strip2" => s.hub_strip2 = v.parse().ok(),
            // device.<key>=on|off[,effect,RRGGBB,brightness]
            k if k.starts_with("device.") => {
                let key = k["device.".len()..].to_string();
                let mut parts = v.split(',').map(str::trim);
                let mut d = DeviceCfg { disabled: parts.next() == Some("off"), own: None };
                if let (Some(e), Some(c), Some(b)) = (parts.next(), parts.next(), parts.next()) {
                    if let (Some(effect), Some(color), Ok(brightness)) = (Effect::parse(e), parse_color(c), b.parse::<u8>()) {
                        let sync = parts.next() == Some("sync");
                        d.own = Some(Look { effect, color, brightness: brightness.clamp(1, 100), sync });
                    }
                }
                if d != DeviceCfg::default() {
                    s.devices.insert(key, d);
                }
            }
            _ => {}
        }
    }
    s
}

pub fn save(s: &State) {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, settings_text(s));
}

pub fn settings_text(s: &State) -> String {
    let mut text = format!(
        "effect={}\ncolor={:06X}\nbrightness={}\nsync={}\nspeed={}\non={}\nopenrgb={}\nargb_leds={}\n",
        s.effect.key(),
        s.color,
        s.brightness,
        s.sync,
        s.speed,
        s.on,
        s.openrgb_path,
        s.argb_leds
    );
    if let Some(n) = s.hub_strip1 {
        text += &format!("hub_strip1={n}\n");
    }
    if let Some(n) = s.hub_strip2 {
        text += &format!("hub_strip2={n}\n");
    }
    for (key, d) in &s.devices {
        let state = if d.disabled { "off" } else { "on" };
        match d.own {
            Some(l) => {
                let sync = if l.sync { ",sync" } else { "" };
                text += &format!("device.{key}={state},{},{:06X},{}{sync}\n", l.effect.key(), l.color, l.brightness)
            }
            None => text += &format!("device.{key}={state}\n"),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(s: &mut State, line: &str) {
        let args: Vec<&str> = line.split_whitespace().collect();
        s.apply(&parse_command(&args).unwrap());
    }

    #[test]
    fn devices_follow_the_global_look_by_default() {
        let mut s = State::default();
        cmd(&mut s, "color red");
        assert_eq!(s.resolve("keyboard").unwrap().color, 0xFF0000);
        assert_eq!(s.resolve("pump").unwrap().color, 0xFF0000);
    }

    #[test]
    fn a_device_can_be_turned_off_alone() {
        let mut s = State::default();
        cmd(&mut s, "device ram-1 off");
        assert!(s.resolve("ram-1").is_none());
        assert!(s.resolve("ram-2").is_some());
        cmd(&mut s, "device ram-1 on");
        assert!(s.resolve("ram-1").is_some());
        assert!(s.devices.is_empty(), "an 'on, follows all' entry is dropped");
    }

    #[test]
    fn own_look_starts_from_global_and_survives_global_changes() {
        let mut s = State::default();
        cmd(&mut s, "color blue");
        cmd(&mut s, "brightness 80");
        cmd(&mut s, "device keyboard color white");
        let k = s.resolve("keyboard").unwrap();
        assert_eq!((k.color, k.brightness, k.effect), (0xFFFFFF, 80, Effect::Static));
        cmd(&mut s, "effect fire"); // global changes don't touch the keyboard
        assert_eq!(s.resolve("keyboard").unwrap().effect, Effect::Static);
        assert_eq!(s.resolve("mouse").unwrap().effect, Effect::Fire);
        cmd(&mut s, "device keyboard follow");
        assert_eq!(s.resolve("keyboard").unwrap().effect, Effect::Fire);
    }

    #[test]
    fn master_switch_turns_everything_off() {
        let mut s = State::default();
        cmd(&mut s, "device pump effect music");
        cmd(&mut s, "off");
        assert!(s.resolve("pump").is_none() && s.resolve("keyboard").is_none());
        assert!(!s.animated() && !s.uses(|e| e.uses_audio()), "no animation or audio while off");
    }

    #[test]
    fn editing_a_disabled_device_turns_it_on() {
        let mut s = State::default();
        cmd(&mut s, "device mouse off");
        cmd(&mut s, "device mouse color green");
        assert_eq!(s.resolve("mouse").unwrap().color, 0x00FF00);
    }

    #[test]
    fn per_device_effects_drive_animation_and_audio() {
        let mut s = State::default(); // global static
        assert!(!s.animated());
        cmd(&mut s, "device pump effect beat");
        assert!(s.animated() && s.uses(|e| e.uses_audio()));
        cmd(&mut s, "device pump off");
        assert!(!s.animated(), "a disabled device's effect doesn't count");
    }

    #[test]
    fn settings_round_trip() {
        let mut s = State::default();
        cmd(&mut s, "speed 200");
        cmd(&mut s, "device ram-2 off");
        cmd(&mut s, "device keyboard effect rainbow");
        cmd(&mut s, "device keyboard brightness 40");
        let back = parse_settings(&settings_text(&s));
        assert_eq!(back.speed, 200);
        assert_eq!(back.devices, s.devices);
        assert!(back.resolve("ram-2").is_none());
        assert_eq!(back.resolve("keyboard").unwrap().effect, Effect::Rainbow);
        assert_eq!(back.resolve("keyboard").unwrap().brightness, 40);
    }

    #[test]
    fn beat_sync_needs_audio_and_round_trips() {
        let mut s = State::default();
        cmd(&mut s, "effect comet");
        assert!(!s.needs_audio());
        cmd(&mut s, "sync on");
        assert!(s.needs_audio() && s.resolve("mouse").unwrap().sync);
        cmd(&mut s, "device pump effect fire");
        cmd(&mut s, "device pump sync off");
        assert!(!s.resolve("pump").unwrap().sync && s.resolve("keyboard").unwrap().sync);
        let back = parse_settings(&settings_text(&s));
        assert!(back.sync && back.devices == s.devices);
        // a synced static colour pulses, so the engine must keep drawing frames
        let mut t = State::default();
        cmd(&mut t, "sync on");
        assert!(t.animated());
    }

    #[test]
    fn bad_commands_are_rejected() {
        assert!(parse_command(&["device", "keyboard"]).is_err());
        assert!(parse_command(&["device", "keyboard", "color", "notacolor"]).is_err());
        assert!(parse_command(&["device", "keyboard", "dance"]).is_err());
    }
}
