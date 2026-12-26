#![windows_subsystem = "windows"]
//! SystemLights: a tiny RGB controller for Windows.
//!   systemlights                 -> tray app
//!   systemlights <command>       -> one-shot command (forwarded to the tray app if it is running)

mod audio;
mod config;
mod engine;
mod hid;
mod km7;
mod km7mouse;
mod minihub;
mod openrgb;
mod tray;
mod ui;

use std::time::Duration;

const HELP: &str = "\
SystemLights - tiny RGB controller (via OpenRGB SDK)

Usage:
  systemlights                    start the tray app
  systemlights list               list detected devices
  systemlights color <RRGGBB|name>  e.g. color ff0000, color purple
  systemlights effect <static|breathe|rainbow|cpu>
  systemlights brightness <1-100>
  systemlights on | off
  systemlights speed <25-400>
  systemlights device <key> on | off | follow
  systemlights device <key> color <c> | effect <e> | brightness <n>
      keys: see `systemlights list` (keyboard, mouse, rear-fan, front-fans,
            led-strip, pump, ram-1, ram-2, motherboard)
  Shortcuts: systemlights red | systemlights rainbow

Color names: red orange yellow green cyan blue purple pink white";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // No arguments: tray + window.  `--tray`: tray only (used when starting with Windows).
    let tray_only = args.len() == 1 && args[0] == "--tray";
    if args.is_empty() || tray_only {
        if !single_instance() {
            if !tray_only {
                tray::send_to_running("show"); // already running: just open its window
            }
            return;
        }
        unsafe {
            use windows_sys::Win32::UI::HiDpi::{
                SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            };
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        std::process::exit(tray::run(config::load(), !tray_only));
    }
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    println!();
    if let Some(dir) = std::env::var_os("APPDATA") {
        let _ = std::fs::remove_file(std::path::PathBuf::from(dir).join(r"SystemLights\last-command.log"));
    }
    log(&format!("> systemlights {}", args.join(" ")));
    std::process::exit(cli(&args));
}

/// Print to the console (when there is one) and append to %APPDATA%\SystemLights\last-command.log,
/// since a tray (GUI-subsystem) exe can't always show console output, e.g. when run elevated.
fn log(msg: &str) {
    use std::io::Write;
    println!("{msg}");
    if let Some(dir) = std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("SystemLights")) {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("last-command.log")) {
            let _ = writeln!(f, "{msg}");
        }
    }
}

fn single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    unsafe {
        // SYSTEMLIGHTS_INSTANCE lets a test copy run next to the real one.
        let suffix = std::env::var("SYSTEMLIGHTS_INSTANCE").unwrap_or_default();
        let name = tray::wide(&format!("Local\\SystemLightsSingleInstance{suffix}"));
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

fn cli(args: &[String]) -> i32 {
    // `--direct` applies the command here instead of forwarding it to the tray app.
    let direct = args.iter().any(|a| a == "--direct");
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--direct").collect();
    if words.is_empty() {
        log(HELP);
        return 1;
    }
    match words[0].to_ascii_lowercase().as_str() {
        "help" | "-h" | "--help" | "/?" => {
            log(HELP);
            0
        }
        "meter" => {
            // Show the music levels for a few seconds (checks that audio capture works).
            let m = audio::AudioMeter::start();
            for _ in 0..12 {
                // peak of each 250 ms window
                let mut l = audio::Levels::default();
                for _ in 0..16 {
                    std::thread::sleep(Duration::from_millis(16));
                    let v = m.levels();
                    l.level = l.level.max(v.level);
                    l.bass = l.bass.max(v.bass);
                    l.treble = l.treble.max(v.treble);
                }
                let bar = |v: f32| "#".repeat((v * 20.0).round() as usize);
                log(&format!(
                    "{}  level {:<20} bass {:<20} treble {}",
                    if m.is_live() { "capturing" } else { "no audio " },
                    bar(l.level),
                    bar(l.bass),
                    bar(l.treble)
                ));
            }
            0
        }
        "list" => {
            let st = config::load();
            let out = open_outputs(&st);
            let devices = out.device_list();
            if devices.is_empty() {
                log(&format!("No lighting devices found."));
            }
            for d in devices {
                let cfg = st.device(&d.key);
                let mode = match (cfg.disabled, cfg.own) {
                    (true, _) => "off".to_string(),
                    (false, Some(l)) => format!("own: {} #{:06X} {}%", l.effect.short(), l.color, l.brightness),
                    (false, None) => "follows all".to_string(),
                };
                log(&format!("  {:<16} {:<22} {:>4} LEDs   {mode}", d.key, d.name, d.leds));
            }
            // We only looked: give the devices back to their built-in effects.
            if let Some(k) = &out.km7 {
                k.software_control(false);
            }
            if let Some(m) = &out.mouse {
                m.software_control(false);
            }
            if let Some(h) = &out.hub {
                h.release();
            }
            0
        }
        _ => {
            let change = match config::parse_command(&words) {
                Ok(c) => c,
                Err(e) => {
                    log(&format!("error: {e}\n\n{HELP}"));
                    return 1;
                }
            };
            if !direct && tray::send_to_running(&words.join(" ")) {
                log(&format!("OK (sent to the running tray app)"));
                return 0;
            }
            let mut st = config::load();
            st.apply(&change);
            config::save(&st);
            let mut out = open_outputs(&st);
            let before = out.device_list().len();
            if before == 0 {
                log(&format!("error: no lighting devices found"));
                return 2;
            }
            out.render(&st, 0.0, &engine::Inputs::default());
            let after = out.device_list();
            log(&format!("OK: {} on {} device(s)", st.describe(), after.len()));
            for d in &after {
                log(&format!("  - {}", d.name));
            }
            if after.len() < before {
                log(&format!("warning: some devices failed to update"));
            }
            if st.animated() {
                log(&format!("note: animated effects run while the tray app is open (run `systemlights` with no arguments)."));
            }
            0
        }
    }
}

fn open_outputs(st: &config::State) -> engine::Outputs {
    let km7 = match km7::Km7::open() {
        Ok(k) => Some(k),
        Err(km7::OpenError::AccessDenied) => {
            log(&format!("note: {} found, but controlling it needs administrator rights", km7::NAME));
            None
        }
        Err(km7::OpenError::NotFound) => None,
    };
    // If we already have a native device, don't wait long for OpenRGB.
    let wait = if km7.is_some() { Duration::from_secs(3) } else { Duration::from_secs(15) };
    let openrgb = openrgb::connect_or_launch(&st.openrgb_path, wait).ok().map(|mut c| {
        let _ = c.size_empty_zones(st.argb_leds);
        let _ = c.set_custom_mode();
        c
    });
    let mouse = match km7mouse::Km7Mouse::open() {
        Ok(m) => Some(m),
        Err(km7::OpenError::AccessDenied) => {
            log(&format!("note: {} found, but controlling it needs administrator rights", km7mouse::NAME));
            None
        }
        Err(km7::OpenError::NotFound) => None,
    };
    let hub = minihub::MiniHub::open();
    engine::Outputs { openrgb, km7, mouse, hub }
}
