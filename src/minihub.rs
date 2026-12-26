//! Native driver for the iBUYPOWER Mini Hub (case fan / LED-strip RGB hub, USB serial 3402:0900).
//! Serial 115200 8N1. Commands (from HYTE Nexus):
//!   FF DD 03 00|01        RGB  software control | firmware effects
//!   FF DD 05 00|01        fans software control | firmware (automatic) control
//!   FF EE 03 <port> 01 68 00 <G R B ...>   colours for port 1..4
//! Port 1 = rear fan (8 LEDs per fan), port 2 = front fans (8 per fan, padded to 157 bytes),
//! port 3/4 = LED strips (padded to 157 / 307 bytes).
//! We never set fan speeds: on open the fans are handed back to the hub's own automatic control.

use std::ptr::{null, null_mut};
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::Communication::{
    GetCommState, SetCommState, SetCommTimeouts, COMMTIMEOUTS, DCB, NOPARITY, ONESTOPBIT,
};
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, OPEN_EXISTING};

const GUID_DEVINTERFACE_COMPORT: GUID =
    GUID { data1: 0x86E0D1E0, data2: 0x8089, data3: 0x11D0, data4: [0x9C, 0xE4, 0x08, 0x00, 0x3E, 0x30, 0x1F, 0x73] };

pub struct MiniHub {
    h: HANDLE,
    /// LEDs per port 1..4
    ports: [usize; 4],
    buf: Vec<u8>,
}

unsafe impl Send for MiniHub {}

impl Drop for MiniHub {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

/// Fan/LED layout as configured in HYTE Nexus (Documents\HYTE\settings.json), or HYTE's defaults.
fn layout() -> [usize; 4] {
    let (mut f1, mut f2, mut l1, mut l2) = (1usize, 3usize, 16usize, 0usize);
    let path = std::env::var_os("USERPROFILE").map(|u| std::path::PathBuf::from(u).join(r"Documents\HYTE\settings.json"));
    if let Some(text) = path.and_then(|p| std::fs::read_to_string(p).ok()) {
        let num = |key: &str| -> Option<usize> {
            let i = text.find(&format!("\"{key}\""))? + key.len() + 2;
            let rest = text[i..].trim_start().strip_prefix(':')?.trim_start();
            rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
        };
        f1 = num("Port1Fans").unwrap_or(f1).min(1);
        f2 = num("Port2Fans").unwrap_or(f2).min(3);
        l1 = num("Port1Leds").unwrap_or(l1).min(50);
        l2 = num("Port2Leds").unwrap_or(l2).min(100 - l1);
    }
    // SystemLights' own settings (hub_strip1 / hub_strip2) win over HYTE's.
    let st = crate::config::load();
    if let Some(n) = st.hub_strip1 {
        l1 = n.min(50);
    }
    if let Some(n) = st.hub_strip2 {
        l2 = n.min(100 - l1);
    }
    [f1 * 8, f2 * 8, l1, l2]
}

/// The hub's four ports as separate devices: (key, name).
pub const PORTS: [(&str, &str); 4] = [
    ("rear-fan", "Rear fan"),
    ("front-fans", "Front fans"),
    ("led-strip", "LED strip"),
    ("pump", "CPU cooler pump"),
];

impl MiniHub {
    /// LEDs on each port.
    pub fn port_leds(&self) -> [usize; 4] {
        self.ports
    }

    pub fn open() -> Option<MiniHub> {
        let path = crate::hid::interface_paths(&GUID_DEVINTERFACE_COMPORT, "vid_3402&pid_0900").into_iter().next()?;
        unsafe {
            let h = CreateFileW(path.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, null(), OPEN_EXISTING, 0, null_mut());
            if h == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut dcb: DCB = std::mem::zeroed();
            dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
            GetCommState(h, &mut dcb);
            dcb.BaudRate = 115_200;
            dcb.ByteSize = 8;
            dcb.Parity = NOPARITY;
            dcb.StopBits = ONESTOPBIT;
            dcb._bitfield = 1; // fBinary only: no flow control
            SetCommState(h, &dcb);
            let t = COMMTIMEOUTS {
                ReadIntervalTimeout: 50,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 200,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 500,
            };
            SetCommTimeouts(h, &t);
            let hub = MiniHub { h, ports: layout(), buf: Vec::with_capacity(320) };
            // Fans: back to the hub's automatic control. RGB: we drive it.
            if !hub.write(&[0xFF, 0xDD, 0x05, 0x01]) || !hub.write(&[0xFF, 0xDD, 0x03, 0x00]) {
                return None;
            }
            Some(hub)
        }
    }

    fn write(&self, data: &[u8]) -> bool {
        let mut n = 0u32;
        unsafe {
            WriteFile(self.h, data.as_ptr(), data.len() as u32, &mut n, null_mut()) != 0
                && n as usize == data.len()
        }
    }

    /// Hand the LEDs back to the hub's built-in effect.
    pub fn release(&self) {
        self.write(&[0xFF, 0xDD, 0x03, 0x01]);
    }

    /// Set every LED with `f(port, led, leds_on_port) -> 0xRRGGBB`.
    pub fn set(&mut self, mut f: impl FnMut(usize, usize, usize) -> u32) -> bool {
        for port in 0..4 {
            let mut buf = std::mem::take(&mut self.buf);
            buf.clear();
            buf.extend_from_slice(&[0xFF, 0xEE, 0x03, port as u8 + 1, 0x01, 0x68, 0x00]);
            let n = self.ports[port];
            for led in 0..n {
                let rgb = f(port, led, n);
                buf.extend_from_slice(&[(rgb >> 8) as u8, (rgb >> 16) as u8, rgb as u8]); // G R B
            }
            match port {
                1 | 2 => buf.resize(buf.len().max(157), 0),
                3 => buf.resize(buf.len().max(307), 0),
                _ => {}
            }
            let ok = self.write(&buf);
            self.buf = buf;
            if !ok {
                return false;
            }
        }
        true
    }
}
