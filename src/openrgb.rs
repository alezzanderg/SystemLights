//! Minimal OpenRGB SDK client (protocol version 0).
//! Spec: https://gitlab.com/CalcProgrammer1/OpenRGB/-/wikis/OpenRGB-SDK-Documentation

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"ORGB";
const REQUEST_CONTROLLER_COUNT: u32 = 0;
const REQUEST_CONTROLLER_DATA: u32 = 1;
const SET_CLIENT_NAME: u32 = 50;
const DEVICE_LIST_UPDATED: u32 = 100;
const RESIZE_ZONE: u32 = 1000;
const UPDATE_LEDS: u32 = 1050;
const SET_CUSTOM_MODE: u32 = 1100;

pub const DEFAULT_ADDR: &str = "127.0.0.1:6742";

pub struct Device {
    pub index: u32,
    /// Stable key for per-device settings, e.g. "motherboard", "ram-1".
    pub key: String,
    /// Friendly name, e.g. "RAM 1" (OpenRGB's own name for anything it doesn't classify).
    pub name: String,
    pub leds: usize,
    /// (leds_count, leds_max) per zone
    pub zones: Vec<(usize, usize)>,
}

pub struct Client {
    stream: TcpStream,
    pub devices: Vec<Device>,
    /// Set when the server told us its device list changed.
    pub list_changed: bool,
    buf: Vec<u8>,
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

impl Client {
    pub fn connect() -> io::Result<Client> {
        let addr: SocketAddr = DEFAULT_ADDR.parse().unwrap();
        let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut c = Client { stream, devices: Vec::new(), list_changed: false, buf: Vec::with_capacity(4096) };
        c.send(0, SET_CLIENT_NAME, b"SystemLights\0")?;
        c.refresh()?;
        Ok(c)
    }

    fn send(&mut self, dev: u32, id: u32, payload: &[u8]) -> io::Result<()> {
        let mut p = Vec::with_capacity(16 + payload.len());
        p.extend_from_slice(MAGIC);
        p.extend_from_slice(&dev.to_le_bytes());
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        p.extend_from_slice(payload);
        self.stream.write_all(&p)
    }

    fn recv(&mut self, want: u32) -> io::Result<Vec<u8>> {
        loop {
            let mut h = [0u8; 16];
            self.stream.read_exact(&mut h)?;
            if &h[0..4] != MAGIC {
                return Err(bad("bad packet magic"));
            }
            let id = u32::from_le_bytes(h[8..12].try_into().unwrap());
            let size = u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
            if size > 16 * 1024 * 1024 {
                return Err(bad("packet too large"));
            }
            let mut data = vec![0u8; size];
            self.stream.read_exact(&mut data)?;
            if id == want {
                return Ok(data);
            }
            if id == DEVICE_LIST_UPDATED {
                self.list_changed = true;
            }
        }
    }

    /// Re-read the list of controllers from the server.
    pub fn refresh(&mut self) -> io::Result<()> {
        self.list_changed = false;
        self.send(0, REQUEST_CONTROLLER_COUNT, &[])?;
        let d = self.recv(REQUEST_CONTROLLER_COUNT)?;
        if d.len() < 4 {
            return Err(bad("short controller count"));
        }
        let count = u32::from_le_bytes(d[0..4].try_into().unwrap());
        let mut devices = Vec::with_capacity(count as usize);
        for i in 0..count {
            // Ask for protocol version 0 layout explicitly.
            self.send(i, REQUEST_CONTROLLER_DATA, &0u32.to_le_bytes())?;
            let d = self.recv(REQUEST_CONTROLLER_DATA)?;
            let (kind, raw_name, leds, zones) = parse_controller(&d).ok_or_else(|| bad("bad controller data"))?;
            // OpenRGB device types: 0 motherboard, 1 DRAM, 2 GPU, 3 cooler, 4 LED strip.
            let (base, label) = match kind {
                0 => ("motherboard".to_string(), "Motherboard".to_string()),
                1 => ("ram".to_string(), "RAM".to_string()),
                2 => ("gpu".to_string(), "Graphics card".to_string()),
                _ => (slug(&raw_name), raw_name.clone()),
            };
            let nth = devices.iter().filter(|d: &&Device| d.key.starts_with(&base)).count() + 1;
            let numbered = kind == 1; // "RAM 1", "RAM 2" even when there's only one
            let key = if numbered || nth > 1 { format!("{base}-{nth}") } else { base };
            let name = if numbered || nth > 1 { format!("{label} {nth}") } else { label };
            devices.push(Device { index: i, key, name, leds, zones });
        }
        self.devices = devices;
        Ok(())
    }

    /// Give every empty, resizable zone (e.g. a motherboard ARGB header that nobody configured)
    /// `size` LEDs, so whatever is plugged in there (fans, cooler, strips) gets colour.
    /// Sending data for more LEDs than are physically connected is harmless.
    /// Returns true if anything was resized (the device list is then refreshed).
    pub fn size_empty_zones(&mut self, size: usize) -> io::Result<bool> {
        if size == 0 {
            return Ok(false);
        }
        let mut changed = false;
        for di in 0..self.devices.len() {
            let idx = self.devices[di].index;
            let zones = self.devices[di].zones.clone();
            for (zi, (count, max)) in zones.into_iter().enumerate() {
                if count == 0 && max > 0 {
                    let mut p = Vec::with_capacity(8);
                    p.extend_from_slice(&(zi as i32).to_le_bytes());
                    p.extend_from_slice(&(size.min(max) as i32).to_le_bytes());
                    self.send(idx, RESIZE_ZONE, &p)?;
                    changed = true;
                }
            }
        }
        if changed {
            std::thread::sleep(Duration::from_millis(100));
            self.refresh()?;
        }
        Ok(changed)
    }

    /// Put every device in its direct/custom mode so we can drive LEDs.
    pub fn set_custom_mode(&mut self) -> io::Result<()> {
        for i in 0..self.devices.len() {
            let idx = self.devices[i].index;
            self.send(idx, SET_CUSTOM_MODE, &[])?;
        }
        Ok(())
    }

    /// Set every LED of device `di` (position in `devices`) using `f(led, led_count) -> 0xRRGGBB`.
    pub fn update_device(&mut self, di: usize, mut f: impl FnMut(usize, usize) -> u32) -> io::Result<()> {
        let (idx, n) = (self.devices[di].index, self.devices[di].leds);
        if n == 0 {
            return Ok(());
        }
        let payload_len = 4 + 2 + 4 * n;
        let buf = &mut self.buf;
        buf.clear();
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&idx.to_le_bytes());
        buf.extend_from_slice(&UPDATE_LEDS.to_le_bytes());
        buf.extend_from_slice(&(payload_len as u32).to_le_bytes());
        buf.extend_from_slice(&(payload_len as u32).to_le_bytes());
        buf.extend_from_slice(&(n as u16).to_le_bytes());
        for i in 0..n {
            let rgb = f(i, n);
            // OpenRGB colour layout: 0x00BBGGRR
            let c = ((rgb >> 16) & 0xFF) | (rgb & 0xFF00) | ((rgb & 0xFF) << 16);
            buf.extend_from_slice(&c.to_le_bytes());
        }
        self.stream.write_all(&self.buf)
    }
}

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn u16(&mut self) -> Option<usize> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?) as usize)
    }
    fn u32(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?) as usize)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }
    fn string(&mut self) -> Option<String> {
        let n = self.u16()?;
        let s = self.take(n)?;
        let s = s.strip_suffix(&[0]).unwrap_or(s);
        Some(String::from_utf8_lossy(s).into_owned())
    }
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Parse a protocol-0 controller description; returns (device type, name, number of LEDs, zones).
fn parse_controller(b: &[u8]) -> Option<(u32, String, usize, Vec<(usize, usize)>)> {
    let mut r = Rd { b, p: 0 };
    r.skip(4)?; // data size
    let kind = r.u32()? as u32;
    let name = r.string()?;
    for _ in 0..4 {
        r.string()?; // description, version, serial, location
    }
    let modes = r.u16()?;
    r.skip(4)?; // active mode
    for _ in 0..modes {
        r.string()?;
        // value, flags, speed min/max, colors min/max, speed, direction, color mode
        r.skip(9 * 4)?;
        let nc = r.u16()?;
        r.skip(nc * 4)?;
    }
    let nzones = r.u16()?;
    let mut zones = Vec::with_capacity(nzones);
    for _ in 0..nzones {
        r.string()?;
        r.skip(4)?; // type
        let _min = r.u32()?;
        let max = r.u32()?;
        let count = r.u32()?;
        zones.push((count, max));
        let matrix_len = r.u16()?;
        r.skip(matrix_len)?;
    }
    let leds = r.u16()?;
    for _ in 0..leds {
        r.string()?;
        r.skip(4)?;
    }
    let colors = r.u16()?;
    Some((kind, name, colors, zones))
}

/// Locate OpenRGB.exe in the usual places.
pub fn find_openrgb(custom: &str) -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    if !custom.is_empty() {
        c.push(PathBuf::from(custom));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            c.push(dir.join("OpenRGB").join("OpenRGB.exe"));
            c.push(dir.join("OpenRGB.exe"));
        }
    }
    c.push(PathBuf::from(r"C:\Program Files\OpenRGB\OpenRGB.exe"));
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        c.push(PathBuf::from(l).join(r"Programs\OpenRGB\OpenRGB.exe"));
    }
    if let Ok(u) = std::env::var("USERPROFILE") {
        c.push(PathBuf::from(u).join(r"scoop\apps\openrgb\current\OpenRGB.exe"));
    }
    c.into_iter().find(|p| p.is_file())
}

/// Start OpenRGB headless (no GUI) with its SDK server enabled.
pub fn launch_openrgb(custom: &str) -> bool {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match find_openrgb(custom) {
        Some(p) => {
            let mut cmd = Command::new(&p);
            cmd.arg("--server").creation_flags(CREATE_NO_WINDOW);
            if let Some(d) = p.parent() {
                cmd.current_dir(d);
            }
            cmd.spawn().is_ok()
        }
        None => false,
    }
}

/// Connect, launching OpenRGB if needed, waiting up to `wait`.
pub fn connect_or_launch(custom: &str, wait: Duration) -> io::Result<Client> {
    if let Ok(c) = Client::connect() {
        return Ok(c);
    }
    if !launch_openrgb(custom) {
        return Err(io::Error::new(io::ErrorKind::NotFound, "OpenRGB is not running and OpenRGB.exe was not found"));
    }
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(mut c) = Client::connect() {
            // Device detection can take a few seconds after the server starts.
            while c.devices.is_empty() && start.elapsed() < wait {
                std::thread::sleep(Duration::from_millis(700));
                c.refresh()?;
            }
            return Ok(c);
        }
        if start.elapsed() > wait {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "OpenRGB SDK server did not start"));
        }
    }
}
