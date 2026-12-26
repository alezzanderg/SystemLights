//! Native driver for the iBUYPOWER Chimera KM7 keyboard (Redragon OEM, USB 3402:0301).
//! 24 LEDs, driven with 33-byte HID feature reports (report id 0x08):
//!   software control on : 08 09 F9 00
//!   firmware effects on : 08 09 F9 01
//!   LED colours         : 08 08 F8 <page 1..3> 00 00 RGB*9   (pages hold LEDs 1-9, 10-18, 19-24)

use crate::hid::{self, HidDev};
pub use crate::hid::OpenError;

pub const NAME: &str = "iBUYPOWER KM7 Keyboard";
pub const LEDS: usize = 24;
const VID: u16 = 0x3402;
const PID: u16 = 0x0301;
const REPORT: usize = 33;

pub struct Km7 {
    dev: HidDev,
}

impl Km7 {
    /// Open the keyboard and take over its LEDs.
    /// Its lighting interface is installed with an admin-only driver, so this needs elevation.
    pub fn open() -> Result<Km7, OpenError> {
        let k = Km7 { dev: hid::open(VID, PID, REPORT as u16)? };
        if k.software_control(true) {
            Ok(k)
        } else {
            Err(OpenError::NotFound)
        }
    }

    fn mode_packet(software: bool) -> [u8; REPORT] {
        let mut p = [0u8; REPORT];
        p[..4].copy_from_slice(&[0x08, 0x09, 0xF9, if software { 0 } else { 1 }]);
        p
    }

    /// true = we drive the LEDs, false = hand them back to the keyboard's built-in effects.
    pub fn software_control(&self, on: bool) -> bool {
        self.dev.set_feature(&Self::mode_packet(on))
    }

    /// Set all 24 LEDs with `f(led, 24) -> 0xRRGGBB`.
    pub fn set(&self, mut f: impl FnMut(usize, usize) -> u32) -> bool {
        for page in 0..3usize {
            let mut p = [0u8; REPORT];
            p[..4].copy_from_slice(&[0x08, 0x08, 0xF8, page as u8 + 1]);
            for slot in 0..9 {
                let led = page * 9 + slot;
                if led >= LEDS {
                    break;
                }
                let rgb = f(led, LEDS);
                let o = 6 + slot * 3;
                p[o] = (rgb >> 16) as u8;
                p[o + 1] = (rgb >> 8) as u8;
                p[o + 2] = rgb as u8;
            }
            if !self.dev.set_feature(&p) {
                return false;
            }
        }
        true
    }
}
