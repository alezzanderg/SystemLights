# SystemLights

A tiny RGB lighting controller for Windows, written in Rust with raw Win32 (no GUI framework, no browser engine, no .NET).
It lives in the system tray and drives every device OpenRGB supports (ASUS Aura, Corsair, HYTE and more) through the OpenRGB SDK.

| | SystemLights | Vendor apps it replaces (measured on this PC) |
|---|---|---|
| RAM | ~2 MB private / ~10 MB working set | ~925 MB (iCUE, HYTE Nexus, Armoury Crate + services) |
| Executable | ~350 KB | hundreds of MB |
| CPU while animating | near zero | — |

## How it works

```
SystemLights (tray, ~2 MB)  ──TCP 127.0.0.1:6742──►  OpenRGB --server (headless)  ──USB/SMBus──►  your hardware
```

SystemLights starts OpenRGB headless (`--server`, no window) automatically if it isn't already running.

## Native drivers (no OpenRGB needed)

| Device | USB | Notes |
|---|---|---|
| iBUYPOWER Chimera KM7 keyboard (Redragon OEM) | `3402:0301` | 24 LEDs, HID feature reports on the vendor collection (`0xFF00`, 33 bytes). Its driver (G-SPY `VKbms.sys`) only lets administrators open it, so SystemLights must run elevated. |

## Setup

1. Install OpenRGB: <https://openrgb.org> (or `winget install CalcProgrammer1.OpenRGB`).
2. Close and disable the vendor lighting apps (HYTE Nexus, iCUE, Armoury Crate). Otherwise they fight over the LEDs.
3. Build, then run `scripts\install.ps1` **as administrator**. It copies the exe to `C:\Program Files\SystemLights`
   and registers a logon task with highest privileges, so the keyboard works from boot.
   `scripts\hyte-nexus.ps1 -Disable` / `-Enable` turns HYTE Nexus off/on (it locks the same devices).

## Tray menu

Color presets + custom color picker · Effects: Static, Breathing, Rainbow wave, CPU load (green → red) ·
Brightness · Lights off · Devices list / rescan · Start with Windows · Exit

## Command line

```
systemlights list
systemlights color ff0000        # or: systemlights red
systemlights effect rainbow      # static | breathe | rainbow | cpu | cycle | wave | comet
                                 # | twinkle | fire | aurora | ocean | sunset | music | beat
systemlights meter               # show live music levels (checks audio capture)
systemlights brightness 50
systemlights speed 200           # animation speed, 25 (0.25×) .. 400 (4×)
systemlights sync on             # any effect moves to the beat (same motion, music-driven pace)
systemlights device pump sync on # …or just one device
systemlights off | on
systemlights device keyboard off             # turn one device off (keeps its settings)
systemlights device pump effect music        # give one device its own effect / color / brightness
systemlights device keyboard follow          # back to following the global look
```

If the tray app is running, commands are forwarded to it; otherwise they're applied directly
(`--direct` forces direct mode). Output is also written to `%APPDATA%\SystemLights\last-command.log`.

Extra settings in `settings.ini`:

| Key | Meaning |
|---|---|
| `argb_leds=40` | LEDs assumed on motherboard ARGB headers that report 0 (0 = leave them off) |
| `hub_strip1=16` / `hub_strip2=30` | LEDs on Mini Hub ports 3 / 4 (overrides HYTE's layout; the AIO pump is on port 4 here) |
Settings are saved in `%APPDATA%\SystemLights\settings.ini` (add `openrgb=C:\path\to\OpenRGB.exe` for a custom location).

## Build

```
cargo build --release
```
