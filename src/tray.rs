//! Win32 system-tray UI. No framework: one hidden window, one tray icon, one popup menu.

use crate::config::{self, Change, Effect, State, BRIGHTNESS, EFFECTS, PRESETS, SPEEDS};
use crate::engine::{self, hsv, Cmd, Shared};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, HKEY_CURRENT_USER};
use windows_sys::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: &str = "SystemLightsTrayWindow";
const WM_TRAY: u32 = WM_APP + 1;
const WM_STATUS: u32 = WM_APP + 2;
const COPYDATA_MAGIC: usize = 0x534C_4954; // "SLIT"
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "SystemLights";

const ID_OPEN: usize = 50;
const ID_COLOR: usize = 100; // + preset index
const ID_CUSTOM: usize = 150;
const ID_EFFECT: usize = 200; // + effect index
const ID_BRIGHT: usize = 300; // + brightness index
const ID_OFF: usize = 400;
const ID_SPEED: usize = 700; // + speed index
const ID_DEVICE: usize = 800; // + device index
const ID_DEVICE_MAX: usize = 64;
const ID_RESCAN: usize = 500;
const ID_AUTOSTART: usize = 600;
const ID_EXIT: usize = 900;

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

struct App {
    hwnd: HWND,
    state: State,
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    icon: HICON,
    custom: [u32; 16],
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_w(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    let mut i = 0;
    for u in s.encode_utf16().take(n) {
        dst[i] = u;
        i += 1;
    }
    dst[i] = 0;
}

pub fn run(state: State, open_window: bool) -> i32 {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let class = wide(CLASS);
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);

        let title = wide("SystemLights");
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null());
        if hwnd.is_null() {
            return 1;
        }
        // When we run elevated, still accept commands (WM_COPYDATA) from the normal-user CLI.
        // Only lighting commands are parsed from it; anything else is ignored.
        ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, null_mut());

        let shared = Arc::new(Shared::default());
        let notify_to = hwnd as isize;
        let tx = engine::spawn(
            state.clone(),
            shared.clone(),
            Box::new(move || {
                PostMessageW(notify_to as HWND, WM_STATUS, 0, 0);
            }),
        );

        let icon = make_icon(&state);
        APP.with(|a| *a.borrow_mut() = Some(App { hwnd, state, tx, shared, icon, custom: [0xFFFFFF; 16] }));
        tray_icon(NIM_ADD);
        if open_window {
            crate::ui::show();
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        tray_icon(NIM_DELETE);
        with_app(|a| {
            let _ = a.tx.send(Cmd::Quit);
        });
        0
    }
}

/// If the tray app is already running, forward a command line to it.
pub fn send_to_running(cmd: &str) -> bool {
    unsafe {
        let hwnd = FindWindowW(wide(CLASS).as_ptr(), null());
        if hwnd.is_null() {
            return false;
        }
        let bytes = cmd.as_bytes();
        let cds = COPYDATASTRUCT { dwData: COPYDATA_MAGIC, cbData: bytes.len() as u32, lpData: bytes.as_ptr() as *mut c_void };
        SendMessageW(hwnd, WM_COPYDATA, 0, &cds as *const _ as LPARAM) == 1
    }
}

unsafe fn tray_icon(op: u32) {
    let Some((hwnd, icon, tip)) = with_app(|a| (a.hwnd, a.icon, tooltip(a))) else { return };
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon;
    copy_w(&mut nid.szTip, &tip);
    Shell_NotifyIconW(op, &nid);
}

fn tooltip(a: &App) -> String {
    format!("SystemLights — {}\n{}", a.state.describe(), a.shared.status.lock().unwrap())
}

/// Current state, status line and device list (for the window).
pub(crate) fn snapshot() -> Option<(State, String, Vec<engine::DevInfo>)> {
    with_app(|a| (a.state.clone(), a.shared.status.lock().unwrap().clone(), a.shared.devices.lock().unwrap().clone()))
}

pub(crate) fn rescan() {
    with_app(|a| a.tx.send(Cmd::Rescan));
}

unsafe fn apply(change: Change) {
    apply_change(change, true);
}

/// Apply a change from the window, menu or command line. `persist` = also save settings
/// (skipped while dragging a slider, then done once on release).
pub(crate) unsafe fn apply_change(change: Change, persist: bool) {
    let old_icon = with_app(|a| {
        a.state.apply(&change);
        if persist {
            config::save(&a.state);
        }
        let _ = a.tx.send(Cmd::Set(a.state.clone()));
        let old = a.icon;
        a.icon = make_icon(&a.state);
        old
    });
    tray_icon(NIM_MODIFY);
    if let Some(old) = old_icon {
        DestroyIcon(old);
    }
    crate::ui::refresh();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = (lp as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP {
                crate::ui::show();
            } else if ev == WM_RBUTTONUP {
                show_menu(hwnd);
            }
            0
        }
        WM_STATUS => {
            tray_icon(NIM_MODIFY);
            crate::ui::refresh();
            0
        }
        WM_COPYDATA => {
            let cds = &*(lp as *const COPYDATASTRUCT);
            if cds.dwData != COPYDATA_MAGIC || cds.lpData.is_null() {
                return 0;
            }
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let text = String::from_utf8_lossy(bytes).into_owned();
            let args: Vec<&str> = text.split_whitespace().collect();
            if args == ["show"] {
                crate::ui::show();
                return 1;
            }
            match config::parse_command(&args) {
                Ok(c) => {
                    apply(c);
                    1
                }
                Err(_) => 0,
            }
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            // Explorer restarted: put our icon back.
            tray_icon(NIM_ADD);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn append(menu: HMENU, flags: u32, id: usize, text: &str) {
    AppendMenuW(menu, flags, id, wide(text).as_ptr());
}

fn check(b: bool) -> u32 {
    if b {
        MF_CHECKED
    } else {
        0
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let Some((state, status, devices)) =
        with_app(|a| (a.state.clone(), a.shared.status.lock().unwrap().clone(), a.shared.devices.lock().unwrap().clone()))
    else {
        return;
    };
    let menu = CreatePopupMenu();
    append(menu, MF_STRING, ID_OPEN, "Open SystemLights");
    SetMenuDefaultItem(menu, ID_OPEN as u32, 0);
    append(menu, MF_STRING | MF_GRAYED, 0, &format!("{status}"));
    append(menu, MF_SEPARATOR, 0, "");

    let colors = CreatePopupMenu();
    for (i, (name, rgb)) in PRESETS.iter().enumerate() {
        append(colors, MF_STRING | check(state.color == *rgb), ID_COLOR + i, name);
    }
    append(colors, MF_SEPARATOR, 0, "");
    let custom = !PRESETS.iter().any(|p| p.1 == state.color);
    let label = if custom { format!("Custom… (#{:06X})", state.color) } else { "Custom…".into() };
    append(colors, MF_STRING | check(custom), ID_CUSTOM, &label);
    append(menu, MF_POPUP, colors as usize, "Color");

    let effects = CreatePopupMenu();
    for (i, (e, _, label, _)) in EFFECTS.iter().enumerate() {
        append(effects, MF_STRING | check(state.on && state.effect == *e), ID_EFFECT + i, label);
    }
    append(menu, MF_POPUP, effects as usize, "Effect");

    let bright = CreatePopupMenu();
    for (i, b) in BRIGHTNESS.iter().enumerate() {
        append(bright, MF_STRING | check(state.brightness == *b), ID_BRIGHT + i, &format!("{b}%"));
    }
    append(menu, MF_POPUP, bright as usize, "Brightness");
    let speed = CreatePopupMenu();
    for (i, (pct, label)) in SPEEDS.iter().enumerate() {
        let text = format!("{label}  ({})", config::speed_label(*pct));
        append(speed, MF_STRING | check(state.speed == *pct), ID_SPEED + i, &text);
    }
    append(menu, MF_POPUP, speed as usize, "Speed");
    append(menu, MF_STRING | check(!state.on), ID_OFF, "Lights off");
    append(menu, MF_SEPARATOR, 0, "");

    let devs = CreatePopupMenu();
    if devices.is_empty() {
        append(devs, MF_STRING | MF_GRAYED, 0, "(no devices found)");
    }
    // ticked = lit; click to turn that device on/off
    for (i, d) in devices.iter().enumerate().take(ID_DEVICE_MAX) {
        let cfg = state.device(&d.key);
        let suffix = if cfg.own.is_some() { "  (own look)" } else { "" };
        append(devs, MF_STRING | check(!cfg.disabled), ID_DEVICE + i, &format!("{}{suffix}", d.name));
    }
    append(devs, MF_SEPARATOR, 0, "");
    append(devs, MF_STRING, ID_RESCAN, "Rescan devices");
    append(menu, MF_POPUP, devs as usize, &format!("Devices ({})", devices.len()));
    append(menu, MF_STRING | check(autostart_enabled()), ID_AUTOSTART, "Start with Windows");
    append(menu, MF_SEPARATOR, 0, "");
    append(menu, MF_STRING, ID_EXIT, "Exit");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu); // also destroys the submenus

    match cmd {
        ID_OPEN => crate::ui::show(),
        c if (ID_COLOR..ID_COLOR + PRESETS.len()).contains(&c) => apply(Change::Color(PRESETS[c - ID_COLOR].1)),
        ID_CUSTOM => {
            if let Some(rgb) = pick_color(hwnd, state.color) {
                apply(Change::Color(rgb));
            }
        }
        c if (ID_EFFECT..ID_EFFECT + EFFECTS.len()).contains(&c) => apply(Change::Effect(EFFECTS[c - ID_EFFECT].0)),
        c if (ID_BRIGHT..ID_BRIGHT + BRIGHTNESS.len()).contains(&c) => {
            apply(Change::Brightness(BRIGHTNESS[c - ID_BRIGHT]))
        }
        c if (ID_SPEED..ID_SPEED + SPEEDS.len()).contains(&c) => apply(Change::Speed(SPEEDS[c - ID_SPEED].0)),
        ID_OFF => apply(Change::On(!state.on)),
        c if (ID_DEVICE..ID_DEVICE + devices.len().min(ID_DEVICE_MAX)).contains(&c) => {
            let key = devices[c - ID_DEVICE].key.clone();
            let enabled = !state.device(&key).disabled;
            apply(Change::DeviceEnabled(key, !enabled));
        }
        ID_RESCAN => {
            with_app(|a| a.tx.send(Cmd::Rescan));
        }
        ID_AUTOSTART => set_autostart(hwnd, !autostart_enabled()),
        ID_EXIT => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

pub(crate) unsafe fn pick_color(hwnd: HWND, current: u32) -> Option<u32> {
    let mut custom = with_app(|a| a.custom).unwrap_or([0xFFFFFF; 16]);
    let to_ref = |rgb: u32| ((rgb >> 16) & 0xFF) | (rgb & 0xFF00) | ((rgb & 0xFF) << 16); // RRGGBB <-> 00BBGGRR
    let mut cc: CHOOSECOLORW = std::mem::zeroed();
    cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
    cc.hwndOwner = hwnd;
    cc.rgbResult = to_ref(current);
    cc.lpCustColors = custom.as_mut_ptr();
    cc.Flags = CC_RGBINIT | CC_FULLOPEN;
    let ok = ChooseColorW(&mut cc) != 0;
    with_app(|a| a.custom = custom);
    ok.then(|| to_ref(cc.rgbResult))
}

/// Draw a small anti-aliased dot in the current colour (rainbow ring for the rainbow effect).
pub(crate) unsafe fn make_icon(s: &State) -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON).max(16);
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = size;
    bi.bmiHeader.biHeight = -size;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits: *mut c_void = null_mut();
    let color_bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if color_bmp.is_null() || bits.is_null() {
        return LoadIconW(null_mut(), IDI_APPLICATION);
    }
    let n = size as usize;
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, n * n);
    let c = (size as f32 - 1.0) / 2.0;
    let r = size as f32 / 2.0 - 0.5;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - c, y as f32 - c);
            let d = (dx * dx + dy * dy).sqrt();
            let mut a = (r + 0.5 - d).clamp(0.0, 1.0);
            let rgb = if !s.on {
                a *= (d - (r - 2.2)).clamp(0.0, 1.0); // hollow grey ring
                0x909090
            } else {
                match s.effect {
                    Effect::Rainbow => hsv(dy.atan2(dx) / std::f32::consts::TAU, 1.0, 1.0),
                    _ => engine::preview(s),
                }
            };
            let pm = |sh: u32| ((((rgb >> sh) & 0xFF) as f32) * a) as u32;
            px[y * n + x] = (((a * 255.0) as u32) << 24) | (pm(16) << 16) | (pm(8) << 8) | pm(0);
        }
    }
    let mask_bits = vec![0u8; n.div_ceil(16) * 2 * n];
    let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr() as *const c_void);
    let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bmp };
    let icon = CreateIconIndirect(&ii);
    DeleteObject(color_bmp);
    DeleteObject(mask);
    icon
}

// ---- Start with Windows: a logon scheduled task with highest privileges, because the
// keyboard's lighting interface is admin-only. (A plain Run key can't start elevated.)

static AUTOSTART: AtomicU32 = AtomicU32::new(2); // 0 = off, 1 = on, 2 = unknown

fn powershell(script: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn autostart_enabled() -> bool {
    let v = AUTOSTART.load(Ordering::Relaxed);
    if v != 2 {
        return v == 1;
    }
    let on = powershell("(Get-ScheduledTask -TaskName SystemLights -ErrorAction Stop).State")
        .is_some_and(|s| s != "Disabled");
    AUTOSTART.store(on as u32, Ordering::Relaxed);
    on
}

unsafe fn set_autostart(hwnd: HWND, on: bool) {
    let ok = if on {
        let Ok(exe) = std::env::current_exe() else { return };
        let exe = exe.display().to_string().replace('\'', "''");
        powershell(&format!(
            "$a = New-ScheduledTaskAction -Execute '{exe}' -Argument '--tray'; \
             $t = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME; \
             $s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries; \
             $p = New-ScheduledTaskPrincipal -UserId $env:USERNAME -RunLevel Highest -LogonType Interactive; \
             Register-ScheduledTask -TaskName SystemLights -Action $a -Trigger $t -Settings $s -Principal $p -Force | Out-Null"
        ))
        .is_some()
    } else {
        powershell("Unregister-ScheduledTask -TaskName SystemLights -Confirm:$false -ErrorAction Stop").is_some()
    };
    // Old versions used the Run key; it can't start us elevated, so drop it.
    RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr());
    AUTOSTART.store(2, Ordering::Relaxed);
    if !ok {
        let text = wide("Changing \"Start with Windows\" needs administrator rights.\n\nRun scripts\\install.ps1 as administrator, or start SystemLights as administrator and try again.");
        MessageBoxW(hwnd, text.as_ptr(), wide("SystemLights").as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}
