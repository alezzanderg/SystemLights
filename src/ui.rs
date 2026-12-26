//! Minimal settings window.
//! No framework and no controls: one window, painted into a DIB with a tiny anti-aliased
//! rasterizer (rounded rects / circles via signed distance), GDI ClearType text on top.
//! The window only exists while it is open; closing it frees everything it used.

use crate::config::{Change, Look, State, EFFECTS, PRESETS};
use crate::engine::{hsv, DevInfo};
use crate::tray::{self, wide};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "SystemLightsWindow";
const W: f32 = 340.0; // logical size at 96 DPI
const PAD: f32 = 20.0;
const TOP: f32 = 38.0; // height of the "Editing: …" bar
const EFFECT_ROWS: f32 = EFFECTS.len().div_ceil(4) as f32; // 4 per row
const SHIFT: f32 = TOP + (EFFECT_ROWS - 1.0) * 38.0; // everything below the effect grid moves by this
const SPEED_H: f32 = 52.0; // height of the speed section
const LIST_Y: f32 = 326.0 + SHIFT + SPEED_H;
const ROW: f32 = 30.0;

// palette (0xRRGGBB)
const BG: u32 = 0x141416;
const FG: u32 = 0xEDEDEF;
const MUTED: u32 = 0x8B8B93;
const TRACK: u32 = 0x2A2A2F;
const PILL: u32 = 0x1E1E22;
const PILL_ON: u32 = 0x303036;

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Power,
    Swatch(usize),
    Custom,
    Hue,
    Effect(usize),
    Bright,
    Speed,
    Rescan,
    /// Click a device row: edit only that device (click again: back to all).
    Row(usize),
    /// The small switch on a device row.
    RowSwitch(usize),
    BackToAll,
    /// Make the edited device follow the global look again.
    Reset,
    /// "Sync to beat" switch.
    Sync,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Hue,
    Bright,
    Speed,
}

struct Ui {
    hwnd: HWND,
    dpi: u32,
    drag: Drag,
    fonts: [HFONT; 3], // title, body, small
    icon: HICON,
    rows: usize,
    /// Device being edited (None = all devices).
    target: Option<String>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok().and_then(|mut u| u.as_mut().map(f)))
}

fn height(rows: usize) -> f32 {
    LIST_Y + rows.max(1) as f32 * ROW + 14.0
}

// ---------------------------------------------------------------- layout (logical units)

fn power_rect() -> (f32, f32, f32, f32) {
    (W - PAD - 42.0, 22.0, 42.0, 24.0)
}
fn target_rect() -> (f32, f32, f32, f32) {
    (PAD, 68.0, W - 2.0 * PAD, 30.0)
}
fn back_rect() -> (f32, f32, f32, f32) {
    (W - PAD - 92.0, 68.0, 82.0, 30.0)
}
fn reset_rect() -> (f32, f32, f32, f32) {
    (W - PAD - 172.0, 68.0, 70.0, 30.0)
}
fn swatch_center(i: usize) -> (f32, f32) {
    (PAD + 13.0 + i as f32 * 34.25, 112.0 + TOP)
}
fn custom_rect() -> (f32, f32, f32, f32) {
    (W - PAD - 80.0, 76.0 + TOP, 80.0, 18.0)
}
fn hue_rect() -> (f32, f32, f32, f32) {
    (PAD, 140.0 + TOP, W - 2.0 * PAD, 14.0)
}
fn pill_rect(i: usize) -> (f32, f32, f32, f32) {
    let w = (W - 2.0 * PAD - 3.0 * 6.0) / 4.0;
    let (col, row) = ((i % 4) as f32, (i / 4) as f32);
    (PAD + col * (w + 6.0), 198.0 + TOP + row * 38.0, w, 32.0)
}
fn sync_rect() -> (f32, f32, f32, f32) {
    (W - PAD - 32.0, 176.0 + TOP, 32.0, 18.0)
}
fn row_rect(i: usize) -> (f32, f32, f32, f32) {
    (PAD - 8.0, LIST_Y + i as f32 * ROW, W - 2.0 * PAD + 16.0, ROW - 2.0)
}
fn row_switch_rect(i: usize) -> (f32, f32, f32, f32) {
    let r = row_rect(i);
    (r.0 + r.2 - 8.0 - 32.0, r.1 + (r.3 - 18.0) / 2.0, 32.0, 18.0)
}
fn bright_rect() -> (f32, f32, f32, f32) {
    (PAD, 270.0 + SHIFT, W - 2.0 * PAD, 20.0)
}
fn speed_rect() -> (f32, f32, f32, f32) {
    (PAD, 270.0 + SHIFT + SPEED_H, W - 2.0 * PAD, 20.0)
}
fn rescan_rect() -> (f32, f32, f32, f32) {
    (W - PAD - 80.0, 302.0 + SHIFT + SPEED_H, 80.0, 18.0)
}

// Speed slider is logarithmic: 0.25× at the left, 1× in the middle, 4× at the right.
fn speed_to_frac(pct: u16) -> f32 {
    ((pct as f32 / 25.0).ln() / 16f32.ln()).clamp(0.0, 1.0)
}
fn frac_to_speed(f: f32) -> u16 {
    let pct = 25.0 * 16f32.powf(f.clamp(0.0, 1.0));
    // snap near the round values so 1× is easy to hit
    for snap in [25.0, 50.0, 100.0, 200.0, 400.0] {
        if (pct / snap - 1.0).abs() < 0.06 {
            return snap as u16;
        }
    }
    (pct / 5.0).round() as u16 * 5
}

fn inside(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

fn hit_test(x: f32, y: f32, rows: usize, editing: bool, has_own: bool) -> Option<Hit> {
    if inside(power_rect(), x, y) {
        return Some(Hit::Power);
    }
    if editing && inside(back_rect(), x, y) {
        return Some(Hit::BackToAll);
    }
    if editing && has_own && inside(reset_rect(), x, y) {
        return Some(Hit::Reset);
    }
    let sy = sync_rect();
    if inside((sy.0 - 120.0, sy.1 - 4.0, sy.2 + 124.0, sy.3 + 8.0), x, y) {
        return Some(Hit::Sync);
    }
    for i in 0..rows {
        let sw = row_switch_rect(i);
        if inside((sw.0 - 6.0, sw.1 - 6.0, sw.2 + 12.0, sw.3 + 12.0), x, y) {
            return Some(Hit::RowSwitch(i));
        }
        if inside(row_rect(i), x, y) {
            return Some(Hit::Row(i));
        }
    }
    for i in 0..PRESETS.len() {
        let (cx, cy) = swatch_center(i);
        if (x - cx).hypot(y - cy) <= 15.0 {
            return Some(Hit::Swatch(i));
        }
    }
    if inside(custom_rect(), x, y) {
        return Some(Hit::Custom);
    }
    let h = hue_rect();
    if inside((h.0 - 6.0, h.1 - 6.0, h.2 + 12.0, h.3 + 12.0), x, y) {
        return Some(Hit::Hue);
    }
    for i in 0..EFFECTS.len() {
        if inside(pill_rect(i), x, y) {
            return Some(Hit::Effect(i));
        }
    }
    let b = bright_rect();
    if inside((b.0 - 8.0, b.1, b.2 + 16.0, b.3), x, y) {
        return Some(Hit::Bright);
    }
    let sp = speed_rect();
    if inside((sp.0 - 8.0, sp.1, sp.2 + 16.0, sp.3), x, y) {
        return Some(Hit::Speed);
    }
    if inside(rescan_rect(), x, y) {
        return Some(Hit::Rescan);
    }
    None
}

// ---------------------------------------------------------------- tiny rasterizer

struct Canvas<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
    s: f32,
}

impl Canvas<'_> {
    fn fill(&mut self, rgb: u32) {
        self.px.fill(rgb);
    }

    fn blend(&mut self, x: i32, y: i32, rgb: u32, a: f32) {
        if a <= 0.0 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let i = (y * self.w + x) as usize;
        let d = self.px[i];
        let mix = |sh: u32| {
            let s = ((rgb >> sh) & 0xFF) as f32;
            let t = ((d >> sh) & 0xFF) as f32;
            ((t + (s - t) * a.min(1.0)) + 0.5) as u32
        };
        self.px[i] = (mix(16) << 16) | (mix(8) << 8) | mix(0);
    }

    /// Anti-aliased rounded rectangle (logical coords); `col(u)` gives the colour at u = 0..1 across.
    fn rrect_with(&mut self, r: (f32, f32, f32, f32), radius: f32, col: impl Fn(f32) -> u32) {
        let s = self.s;
        let (x, y, w, h, rad) = (r.0 * s, r.1 * s, r.2 * s, r.3 * s, radius * s);
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        for py in (y.floor() as i32)..=(y + h).ceil() as i32 {
            for px in (x.floor() as i32)..=(x + w).ceil() as i32 {
                let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                let qx = (fx - cx).abs() - (w / 2.0 - rad);
                let qy = (fy - cy).abs() - (h / 2.0 - rad);
                let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(px, py, col(((fx - x) / w).clamp(0.0, 1.0)), cov);
                }
            }
        }
    }

    fn rrect(&mut self, r: (f32, f32, f32, f32), radius: f32, rgb: u32) {
        self.rrect_with(r, radius, |_| rgb);
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, rgb: u32) {
        self.rrect((cx - r, cy - r, 2.0 * r, 2.0 * r), r, rgb);
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, rgb: u32) {
        let s = self.s;
        let (cx, cy, r, hw) = (cx * s, cy * s, r * s, width * s / 2.0);
        let ext = r + hw + 1.0;
        for py in (cy - ext) as i32..=(cy + ext) as i32 {
            for px in (cx - ext) as i32..=(cx + ext) as i32 {
                let d = ((px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) - r).abs() - hw;
                self.blend(px, py, rgb, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }
}

fn cref(rgb: u32) -> u32 {
    ((rgb >> 16) & 0xFF) | (rgb & 0xFF00) | ((rgb & 0xFF) << 16)
}

/// Hue (0..1) and saturation of an RGB colour.
fn hue_sat(rgb: u32) -> (f32, f32) {
    let (r, g, b) = (((rgb >> 16) & 0xFF) as f32 / 255.0, ((rgb >> 8) & 0xFF) as f32 / 255.0, (rgb & 0xFF) as f32 / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let d = mx - mn;
    if d <= 0.0 {
        return (0.0, 0.0);
    }
    let h = if mx == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, d / mx)
}

fn accent(on: bool, l: &Look) -> u32 {
    if on {
        crate::engine::preview_look(l)
    } else {
        MUTED
    }
}

/// The edited device's key, if it still exists (otherwise editing falls back to all devices).
fn current_target(devices: &[DevInfo]) -> Option<String> {
    with_ui(|u| u.target.clone()).flatten().filter(|k| devices.iter().any(|d| &d.key == k))
}

/// The look the controls show: the edited device's own look, or the global one.
fn shown_look(st: &State, target: &Option<String>) -> (Look, bool) {
    match target {
        Some(k) => match st.device(k).own {
            Some(l) => (l, true),
            None => (st.look(), false),
        },
        None => (st.look(), false),
    }
}

unsafe fn switch(c: &mut Canvas, r: (f32, f32, f32, f32), on: bool, acc: u32) {
    c.rrect(r, r.3 / 2.0, if on { acc } else { TRACK });
    let x = if on { r.0 + r.2 - r.3 / 2.0 } else { r.0 + r.3 / 2.0 };
    c.circle(x, r.1 + r.3 / 2.0, r.3 / 2.0 - 2.5, if on { 0xFFFFFF } else { MUTED });
}

// ---------------------------------------------------------------- painting

unsafe fn text(dc: HDC, s: f32, font: HFONT, rgb: u32, r: (f32, f32, f32, f32), flags: u32, t: &str) {
    SelectObject(dc, font as HGDIOBJ);
    SetTextColor(dc, cref(rgb));
    let mut rc = RECT {
        left: (r.0 * s) as i32,
        top: (r.1 * s) as i32,
        right: ((r.0 + r.2) * s) as i32,
        bottom: ((r.1 + r.3) * s) as i32,
    };
    let w: Vec<u16> = t.encode_utf16().collect();
    DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let Some((dpi, fonts)) = with_ui(|u| (u.dpi, u.fonts)) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let Some((st, status, devices)) = tray::snapshot() else {
        EndPaint(hwnd, &ps);
        return;
    };
    let s = dpi as f32 / 96.0;
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right.max(1), rc.bottom.max(1));

    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits: *mut c_void = null_mut();
    let bmp = CreateDIBSection(hdc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        EndPaint(hwnd, &ps);
        return;
    }
    let mem = CreateCompatibleDC(hdc);
    let old = SelectObject(mem, bmp as HGDIOBJ);
    let mut c = Canvas { px: std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize), w, h, s };
    let target = current_target(&devices);
    let (look, has_own) = shown_look(&st, &target);
    let target_cfg = target.as_ref().map(|k| st.device(k)).unwrap_or_default();
    let target_lit = st.on && !target_cfg.disabled;
    let acc = accent(target_lit, &look);

    // ---- shapes
    c.fill(BG);
    let p = power_rect();
    c.rrect(p, p.3 / 2.0, if st.on { accent(true, &st.look()) } else { TRACK });
    let knob_x = if st.on { p.0 + p.2 - p.3 / 2.0 } else { p.0 + p.3 / 2.0 };
    c.circle(knob_x, p.1 + p.3 / 2.0, p.3 / 2.0 - 3.0, if st.on { 0xFFFFFF } else { MUTED });

    // "Editing: …" bar
    let tb = target_rect();
    c.rrect(tb, 9.0, if target.is_some() { PILL_ON } else { PILL });
    if target.is_some() {
        c.circle(tb.0 + 14.0, tb.1 + tb.3 / 2.0, 4.0, acc);
    }

    for (i, (_, rgb)) in PRESETS.iter().enumerate() {
        let (cx, cy) = swatch_center(i);
        c.circle(cx, cy, 12.0, *rgb);
        if target_lit && look.color == *rgb && look.effect.uses_color() {
            c.ring(cx, cy, 15.5, 1.8, FG);
        }
    }

    let hr = hue_rect();
    c.rrect_with(hr, hr.3 / 2.0, |u| hsv(u, 1.0, 1.0));
    let (hue, sat) = hue_sat(look.color);
    if sat > 0.3 && look.effect.uses_color() {
        let x = hr.0 + 7.0 + hue * (hr.2 - 14.0);
        let y = hr.1 + hr.3 / 2.0;
        c.circle(x, y, 9.0, 0xFFFFFF);
        c.circle(x, y, 6.0, hsv(hue, 1.0, 1.0));
    }

    let can_sync = look.effect.can_sync();
    switch(&mut c, sync_rect(), look.sync && can_sync && target_lit, if can_sync { acc } else { TRACK });

    for i in 0..EFFECTS.len() {
        let r = pill_rect(i);
        let on = target_lit && look.effect == EFFECTS[i].0;
        if on {
            c.rrect(r, 9.0, acc);
            c.rrect((r.0 + 1.5, r.1 + 1.5, r.2 - 3.0, r.3 - 3.0), 7.5, PILL_ON);
        } else {
            c.rrect(r, 9.0, PILL);
        }
    }

    let br = bright_rect();
    let track = (br.0, br.1 + br.3 / 2.0 - 2.0, br.2, 4.0);
    c.rrect(track, 2.0, TRACK);
    let frac = look.brightness as f32 / 100.0;
    c.rrect((track.0, track.1, (track.2 * frac).max(4.0), track.3), 2.0, acc);
    c.circle(track.0 + track.2 * frac, track.1 + 2.0, 8.0, 0xFFFFFF);

    let sr = speed_rect();
    let strack = (sr.0, sr.1 + sr.3 / 2.0 - 2.0, sr.2, 4.0);
    c.rrect(strack, 2.0, TRACK);
    let sfrac = speed_to_frac(st.speed);
    let sacc = if st.animated() { accent(true, &st.look()) } else { MUTED };
    c.rrect((strack.0, strack.1, (strack.2 * sfrac).max(4.0), strack.3), 2.0, sacc);
    c.circle(strack.0 + strack.2 * sfrac, strack.1 + 2.0, 8.0, 0xFFFFFF);

    // device rows: highlight the edited one, dot = what it shows, switch = on/off
    for (i, d) in devices.iter().enumerate() {
        let r = row_rect(i);
        if target.as_deref() == Some(d.key.as_str()) {
            c.rrect(r, 8.0, PILL_ON);
        }
        let lit = st.resolve(&d.key);
        let dot = lit.map_or(TRACK, |l| crate::engine::preview_look(&l));
        c.circle(PAD + 4.0, r.1 + r.3 / 2.0, 4.0, dot);
        let enabled = !st.device(&d.key).disabled;
        switch(&mut c, row_switch_rect(i), enabled, if st.on { dot } else { MUTED });
    }

    // ---- text
    GdiFlush();
    SetBkMode(mem, TRANSPARENT as i32);
    let [title, body, small] = fonts;
    text(mem, s, title, FG, (PAD, 16.0, 220.0, 28.0), DT_LEFT, "SystemLights");
    text(mem, s, small, MUTED, (PAD, 44.0, W - 2.0 * PAD, 18.0), DT_LEFT, &status);
    // "Editing: …" bar
    match &target {
        Some(k) => {
            let name = devices.iter().find(|d| &d.key == k).map_or(k.as_str(), |d| d.name.as_str());
            let rr = reset_rect();
            text(mem, s, body, FG, (tb.0 + 26.0, tb.1, rr.0 - tb.0 - 30.0, tb.3), DT_LEFT, name);
            text(mem, s, small, MUTED, back_rect(), DT_RIGHT, "All devices ✕");
            if has_own {
                text(mem, s, small, FG, rr, DT_RIGHT, "Reset");
            } else {
                text(mem, s, small, MUTED, rr, DT_RIGHT, "follows all");
            }
        }
        None => {
            text(mem, s, body, FG, (tb.0 + 12.0, tb.1, 110.0, tb.3), DT_LEFT, "All devices");
            text(mem, s, small, MUTED, (tb.0, tb.1, tb.2 - 12.0, tb.3), DT_RIGHT, "click a device to edit only it");
        }
    }
    text(mem, s, small, MUTED, (PAD, 76.0 + TOP, 120.0, 18.0), DT_LEFT, "COLOR");
    text(mem, s, small, MUTED, custom_rect(), DT_RIGHT, "Custom…");
    text(mem, s, small, MUTED, (PAD, 176.0 + TOP, 120.0, 18.0), DT_LEFT, "EFFECT");
    let sr = sync_rect();
    let sync_label = if look.effect.can_sync() { "♪ SYNC TO BEAT" } else { "♪ ALREADY ON MUSIC" };
    let sync_col = if look.effect.can_sync() && look.sync { FG } else { MUTED };
    let sync_label = if look.effect == crate::config::Effect::Cpu { "♪ SYNC (N/A FOR CPU)" } else { sync_label };
    text(mem, s, small, sync_col, (sr.0 - 160.0, sr.1, 152.0, sr.3), DT_RIGHT, sync_label);
    for (i, e) in EFFECTS.iter().enumerate() {
        let on = target_lit && look.effect == e.0;
        text(mem, s, body, if on { FG } else { MUTED }, pill_rect(i), DT_CENTER, e.3);
    }
    text(mem, s, small, MUTED, (PAD, 250.0 + SHIFT, 120.0, 18.0), DT_LEFT, "BRIGHTNESS");
    text(mem, s, small, FG, (W - PAD - 60.0, 250.0 + SHIFT, 60.0, 18.0), DT_RIGHT, &format!("{}%", look.brightness));
    let sy = 250.0 + SHIFT + SPEED_H;
    let speed_title = if target.is_some() { "SPEED · ALL DEVICES" } else { "SPEED" };
    text(mem, s, small, MUTED, (PAD, sy, 200.0, 18.0), DT_LEFT, speed_title);
    text(mem, s, small, FG, (W - PAD - 60.0, sy, 60.0, 18.0), DT_RIGHT, &crate::config::speed_label(st.speed));
    text(mem, s, small, MUTED, (PAD, 302.0 + SHIFT + SPEED_H, 120.0, 18.0), DT_LEFT, "DEVICES");
    text(mem, s, small, MUTED, rescan_rect(), DT_RIGHT, "Rescan");
    if devices.is_empty() {
        text(mem, s, body, MUTED, (PAD, LIST_Y, W - 2.0 * PAD, ROW), DT_LEFT, "Looking for devices…");
    }
    for (i, d) in devices.iter().enumerate() {
        let r = row_rect(i);
        let cfg = st.device(&d.key);
        let enabled = !cfg.disabled;
        text(mem, s, body, if enabled { FG } else { MUTED }, (PAD + 16.0, r.1, 180.0, r.3), DT_LEFT, &d.name);
        let tag = if !enabled {
            "off".to_string()
        } else if let Some(l) = cfg.own {
            format!("own · {}", l.effect.short().to_lowercase())
        } else {
            format!("{} LEDs", d.leds)
        };
        let sw = row_switch_rect(i);
        text(mem, s, small, MUTED, (sw.0 - 110.0, r.1, 100.0, r.3), DT_RIGHT, &tag);
    }

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------- window

unsafe fn make_fonts(dpi: u32) -> [HFONT; 3] {
    let face = wide("Segoe UI");
    let f = |px: f32, weight: i32| {
        CreateFontW(-((px * dpi as f32 / 96.0).round() as i32), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr())
    };
    [f(20.0, 600), f(13.5, 400), f(11.5, 600)]
}

unsafe fn delete_fonts(fonts: [HFONT; 3]) {
    for f in fonts {
        DeleteObject(f as HGDIOBJ);
    }
}

unsafe fn window_size(dpi: u32, rows: usize) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    let mut r = RECT { left: 0, top: 0, right: (W * s) as i32, bottom: (height(rows) * s) as i32 };
    AdjustWindowRectExForDpi(&mut r, STYLE, 0, 0, dpi);
    (r.right - r.left, r.bottom - r.top)
}

/// Open the window (or bring it to the front).
pub unsafe fn show() {
    if let Some(hwnd) = with_ui(|u| u.hwnd) {
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
        return;
    }
    let hinst = GetModuleHandleW(null());
    let class = wide(CLASS);
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinst;
    wc.lpszClassName = class.as_ptr();
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    RegisterClassW(&wc); // fails harmlessly if already registered

    let rows = tray::snapshot().map(|s| s.2.len()).unwrap_or(1);
    let dpi = GetDpiForSystem();
    let (ww, wh) = window_size(dpi, rows);
    // Bottom-right of the work area, next to the tray.
    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
    let margin = (12.0 * dpi as f32 / 96.0) as i32;
    let (x, y) = (work.right - ww - margin, work.bottom - wh - margin);

    let hwnd = CreateWindowExW(0, class.as_ptr(), wide("SystemLights").as_ptr(), STYLE, x, y, ww, wh, null_mut(), null_mut(), hinst, null());
    if hwnd.is_null() {
        return;
    }
    let dark: i32 = 1;
    DwmSetWindowAttribute(hwnd, 20 /* DWMWA_USE_IMMERSIVE_DARK_MODE */, &dark as *const i32 as *const c_void, 4);
    let dpi = GetDpiForWindow(hwnd).max(96);
    let icon = tray::snapshot().map(|s| tray::make_icon(&s.0)).unwrap_or(null_mut());
    SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as LPARAM);
    SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as LPARAM);
    UI.with(|u| *u.borrow_mut() = Some(Ui { hwnd, dpi, drag: Drag::None, fonts: make_fonts(dpi), icon, rows, target: None }));
    if dpi != GetDpiForSystem() {
        let (ww, wh) = window_size(dpi, rows);
        SetWindowPos(hwnd, null_mut(), 0, 0, ww, wh, SWP_NOMOVE | SWP_NOZORDER);
    }
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
}

/// Repaint after the state or device list changed (no-op when the window is closed).
pub unsafe fn refresh() {
    let Some((hwnd, dpi, rows, old_icon)) = with_ui(|u| (u.hwnd, u.dpi, u.rows, u.icon)) else { return };
    if let Some((st, _, devices)) = tray::snapshot() {
        let icon = tray::make_icon(&st);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as LPARAM);
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as LPARAM);
        with_ui(|u| u.icon = icon);
        if !old_icon.is_null() {
            DestroyIcon(old_icon);
        }
        if devices.len() != rows {
            with_ui(|u| u.rows = devices.len());
            let (ww, wh) = window_size(dpi, devices.len());
            SetWindowPos(hwnd, null_mut(), 0, 0, ww, wh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    InvalidateRect(hwnd, null(), 0);
}

fn logical(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let s = with_ui(|u| u.dpi).unwrap_or(96) as f32 / 96.0;
    let _ = hwnd;
    let x = (lp & 0xFFFF) as i16 as f32 / s;
    let y = ((lp >> 16) & 0xFFFF) as i16 as f32 / s;
    (x, y)
}

/// Colour/effect/brightness edits go to the edited device, or to everything.
fn color_change(target: &Option<String>, rgb: u32) -> Change {
    match target {
        Some(k) => Change::DeviceColor(k.clone(), rgb),
        None => Change::Color(rgb),
    }
}
fn effect_change(target: &Option<String>, e: crate::config::Effect) -> Change {
    match target {
        Some(k) => Change::DeviceEffect(k.clone(), e),
        None => Change::Effect(e),
    }
}
fn sync_change(target: &Option<String>, on: bool) -> Change {
    match target {
        Some(k) => Change::DeviceSync(k.clone(), on),
        None => Change::Sync(on),
    }
}
fn brightness_change(target: &Option<String>, b: u8) -> Change {
    match target {
        Some(k) => Change::DeviceBrightness(k.clone(), b),
        None => Change::Brightness(b),
    }
}

/// (rows, editing a device?, does it have its own look?) for hit testing.
fn hit_context() -> (usize, bool, bool) {
    let Some((st, _, devices)) = tray::snapshot() else { return (0, false, false) };
    let target = current_target(&devices);
    let has_own = target.as_ref().is_some_and(|k| st.device(k).own.is_some());
    (devices.len(), target.is_some(), has_own)
}

unsafe fn drag_to(kind: Drag, x: f32, persist: bool) {
    let target = tray::snapshot().and_then(|(_, _, d)| current_target(&d));
    match kind {
        Drag::Hue => {
            let r = hue_rect();
            let u = ((x - r.0 - 7.0) / (r.2 - 14.0)).clamp(0.0, 1.0);
            tray::apply_change(color_change(&target, hsv(u, 1.0, 1.0)), persist);
        }
        Drag::Bright => {
            let r = bright_rect();
            let b = (((x - r.0) / r.2) * 100.0).round().clamp(1.0, 100.0) as u8;
            tray::apply_change(brightness_change(&target, b), persist);
        }
        Drag::Speed => {
            let r = speed_rect();
            tray::apply_change(Change::Speed(frac_to_speed((x - r.0) / r.2)), persist);
        }
        Drag::None => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SETCURSOR => {
            if (lp & 0xFFFF) as u32 == HTCLIENT {
                let mut pt = std::mem::zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                let (x, y) = logical(hwnd, ((pt.y as isize & 0xFFFF) << 16) | (pt.x as isize & 0xFFFF));
                let (rows, editing, has_own) = hit_context();
                let cur = if hit_test(x, y, rows, editing, has_own).is_some() { IDC_HAND } else { IDC_ARROW };
                SetCursor(LoadCursorW(null_mut(), cur));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = logical(hwnd, lp);
            let Some((st, _, devices)) = tray::snapshot() else { return 0 };
            let target = current_target(&devices);
            let (look, has_own) = shown_look(&st, &target);
            match hit_test(x, y, devices.len(), target.is_some(), has_own) {
                Some(Hit::Power) => tray::apply_change(Change::On(!st.on), true),
                Some(Hit::Swatch(i)) => tray::apply_change(color_change(&target, PRESETS[i].1), true),
                Some(Hit::Custom) => {
                    if let Some(rgb) = tray::pick_color(hwnd, look.color) {
                        tray::apply_change(color_change(&target, rgb), true);
                    }
                }
                Some(Hit::Effect(i)) => tray::apply_change(effect_change(&target, EFFECTS[i].0), true),
                Some(Hit::Rescan) => tray::rescan(),
                Some(Hit::Row(i)) => {
                    // select / deselect the device to edit
                    let key = devices[i].key.clone();
                    with_ui(|u| u.target = if u.target.as_deref() == Some(key.as_str()) { None } else { Some(key) });
                    InvalidateRect(hwnd, null(), 0);
                }
                Some(Hit::RowSwitch(i)) => {
                    let key = devices[i].key.clone();
                    let enabled = !st.device(&key).disabled;
                    tray::apply_change(Change::DeviceEnabled(key, !enabled), true);
                }
                Some(Hit::BackToAll) => {
                    with_ui(|u| u.target = None);
                    InvalidateRect(hwnd, null(), 0);
                }
                Some(Hit::Sync) => {
                    if look.effect.can_sync() {
                        tray::apply_change(sync_change(&target, !look.sync), true);
                    }
                }
                Some(Hit::Reset) => {
                    if let Some(k) = target {
                        tray::apply_change(Change::DeviceFollow(k), true);
                    }
                }
                Some(h @ (Hit::Hue | Hit::Bright | Hit::Speed)) => {
                    let kind = match h {
                        Hit::Hue => Drag::Hue,
                        Hit::Bright => Drag::Bright,
                        _ => Drag::Speed,
                    };
                    with_ui(|u| u.drag = kind);
                    SetCapture(hwnd);
                    drag_to(kind, x, false);
                }
                None => {}
            }
            0
        }
        WM_MOUSEMOVE => {
            let kind = with_ui(|u| u.drag).unwrap_or(Drag::None);
            if kind != Drag::None {
                drag_to(kind, logical(hwnd, lp).0, false);
            }
            0
        }
        WM_LBUTTONUP => {
            let kind = with_ui(|u| std::mem::replace(&mut u.drag, Drag::None)).unwrap_or(Drag::None);
            if kind != Drag::None {
                ReleaseCapture();
                drag_to(kind, logical(hwnd, lp).0, true); // save once, at the end of the drag
            }
            0
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            DestroyWindow(hwnd);
            0
        }
        WM_DPICHANGED => {
            let dpi = ((wp >> 16) & 0xFFFF) as u32;
            if let Some(old) = with_ui(|u| {
                u.dpi = dpi;
                std::mem::replace(&mut u.fonts, make_fonts(dpi))
            }) {
                delete_fonts(old);
            }
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_DESTROY => {
            if let Some(u) = UI.with(|u| u.borrow_mut().take()) {
                delete_fonts(u.fonts);
                if !u.icon.is_null() {
                    DestroyIcon(u.icon);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
