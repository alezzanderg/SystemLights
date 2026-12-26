//! Native driver for the iBUYPOWER Chimera KM7 mouse (Redragon OEM, USB 3402:0200).
//! 6 LEDs, 33-byte HID feature reports (report id 0x08), same admin-only G-SPY driver as the keyboard:
//!   software control on : 08 2D 00
//!   firmware effects on : 08 2D 01
//!   LED colours         : 08 1D 01 RGB*6

use crate::hid::{self, HidDev, OpenError};

pub const NAME: &str = "iBUYPOWER KM7 Mouse";
pub const LEDS: usize = 6;
const VID: u16 = 0x3402;
const PID: u16 = 0x0200;
const REPORT: usize = 33;

pub struct Km7Mouse {
    dev: HidDev,
}

impl Km7Mouse {
    pub fn open() -> Result<Km7Mouse, OpenError> {
        let m = Km7Mouse { dev: hid::open(VID, PID, REPORT as u16)? };
        if m.software_control(true) {
            Ok(m)
        } else {
            Err(OpenError::NotFound)
        }
    }

    /// true = we drive the LEDs, false = hand them back to the mouse's built-in effects.
    pub fn software_control(&self, on: bool) -> bool {
        let mut p = [0u8; REPORT];
        p[..3].copy_from_slice(&[0x08, 0x2D, if on { 0 } else { 1 }]);
        self.dev.set_feature(&p)
    }

    /// Set all 6 LEDs with `f(led, 6) -> 0xRRGGBB`.
    pub fn set(&self, mut f: impl FnMut(usize, usize) -> u32) -> bool {
        let mut p = [0u8; REPORT];
        p[..3].copy_from_slice(&[0x08, 0x1D, 0x01]);
        for led in 0..LEDS {
            let rgb = f(led, LEDS);
            let o = 3 + led * 3;
            p[o] = (rgb >> 16) as u8;
            p[o + 1] = (rgb >> 8) as u8;
            p[o + 2] = rgb as u8;
        }
        self.dev.set_feature(&p)
    }
}
