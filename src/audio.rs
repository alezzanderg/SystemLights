//! Music meter: captures what the PC is playing (WASAPI loopback on the default output device)
//! and turns it into three smoothed 0..1 levels: overall loudness, bass and treble.
//! No FFT and no extra libraries: two one-pole filters split the signal, an automatic gain
//! adapts to the volume, and an attack/release envelope makes it look good on LEDs.
//! The capture thread only exists while a music effect is selected.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL};

const CLSID_MM_DEVICE_ENUMERATOR: GUID =
    GUID { data1: 0xBCDE0395, data2: 0xE52F, data3: 0x467C, data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E] };
const IID_IMM_DEVICE_ENUMERATOR: GUID =
    GUID { data1: 0xA95664D2, data2: 0x9614, data3: 0x4F35, data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6] };
const IID_IAUDIO_CLIENT: GUID =
    GUID { data1: 0x1CB9AD4C, data2: 0xDBFA, data3: 0x4C32, data4: [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2] };
const IID_IAUDIO_CAPTURE_CLIENT: GUID =
    GUID { data1: 0xC8ADBD64, data2: 0xE71E, data3: 0x48A0, data4: [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17] };
const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;

#[derive(Clone, Copy, Default)]
pub struct Levels {
    pub level: f32,
    pub bass: f32,
    pub treble: f32,
}

pub struct AudioMeter {
    stop: Arc<AtomicBool>,
    vals: Arc<[AtomicU32; 3]>,
    live: Arc<AtomicBool>,
}

impl AudioMeter {
    pub fn start() -> AudioMeter {
        let stop = Arc::new(AtomicBool::new(false));
        let vals: Arc<[AtomicU32; 3]> = Arc::new([AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)]);
        let live = Arc::new(AtomicBool::new(false));
        let (s, v, l) = (stop.clone(), vals.clone(), live.clone());
        let _ = std::thread::Builder::new().name("audio".into()).stack_size(128 * 1024).spawn(move || unsafe {
            CoInitializeEx(null(), 0); // COINIT_MULTITHREADED
            while !s.load(Ordering::Relaxed) {
                let r = capture(&s, &v, &l);
                l.store(false, Ordering::Relaxed);
                if r.is_err() {
                    // No output device / device changed: try again shortly.
                    for k in 0..3 {
                        v[k].store(0, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
            CoUninitialize();
        });
        AudioMeter { stop, vals, live }
    }

    /// True while audio is actually being captured.
    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    pub fn levels(&self) -> Levels {
        let g = |k: usize| f32::from_bits(self.vals[k].load(Ordering::Relaxed));
        Levels { level: g(0), bass: g(1), treble: g(2) }
    }
}

impl Drop for AudioMeter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ---- minimal COM plumbing (windows-sys has no interface wrappers)

/// Fetch method `idx` from a COM object's vtable.
unsafe fn method<F: Copy>(obj: *mut c_void, idx: usize) -> F {
    let vtbl = *(obj as *const *const *const c_void);
    std::mem::transmute_copy(&*vtbl.add(idx))
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        method::<unsafe extern "system" fn(*mut c_void) -> u32>(obj, 2)(obj);
    }
}

/// Releases everything when the capture session ends, however it ends.
struct Session {
    objs: [*mut c_void; 4], // enumerator, device, audio client, capture client
    fmt: *mut c_void,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if !self.objs[2].is_null() {
                method::<unsafe extern "system" fn(*mut c_void) -> i32>(self.objs[2], 11)(self.objs[2]); // Stop
            }
            for o in self.objs.iter().rev() {
                release(*o);
            }
            if !self.fmt.is_null() {
                CoTaskMemFree(self.fmt);
            }
        }
    }
}

fn ok(hr: i32) -> Result<(), ()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(())
    }
}

struct Band {
    peak: f32,
    env: f32,
}

impl Band {
    /// Auto-gain + attack/release envelope for one band's RMS value.
    fn update(&mut self, rms: f32) -> f32 {
        self.peak = (self.peak * 0.996).max(rms).max(0.004);
        let norm = (rms / self.peak.max(0.012)).min(1.0);
        self.env = if norm > self.env { self.env + (norm - self.env) * 0.7 } else { self.env * 0.9 };
        self.env
    }
}

unsafe fn capture(stop: &AtomicBool, vals: &[AtomicU32; 3], live: &AtomicBool) -> Result<(), ()> {
    let mut ses = Session { objs: [null_mut(); 4], fmt: null_mut() };
    ok(CoCreateInstance(&CLSID_MM_DEVICE_ENUMERATOR, null_mut(), CLSCTX_ALL, &IID_IMM_DEVICE_ENUMERATOR, &mut ses.objs[0]))?;
    // IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eConsole, &device)
    type GetDefault = unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
    ok(method::<GetDefault>(ses.objs[0], 4)(ses.objs[0], 0, 0, &mut ses.objs[1]))?;
    // IMMDevice::Activate(IID_IAudioClient, CLSCTX_ALL, NULL, &client)
    type Activate = unsafe extern "system" fn(*mut c_void, *const GUID, u32, *const c_void, *mut *mut c_void) -> i32;
    ok(method::<Activate>(ses.objs[1], 3)(ses.objs[1], &IID_IAUDIO_CLIENT, CLSCTX_ALL, null(), &mut ses.objs[2]))?;
    let ac = ses.objs[2];
    // IAudioClient::GetMixFormat
    type GetMix = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    ok(method::<GetMix>(ac, 8)(ac, &mut ses.fmt))?;
    // IAudioClient::Initialize(shared, loopback, 200 ms, 0, fmt, NULL)
    type Init = unsafe extern "system" fn(*mut c_void, i32, u32, i64, i64, *const c_void, *const GUID) -> i32;
    ok(method::<Init>(ac, 3)(ac, 0, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, ses.fmt, null()))?;
    type GetService = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    ok(method::<GetService>(ac, 14)(ac, &IID_IAUDIO_CAPTURE_CLIENT, &mut ses.objs[3]))?;
    let cap = ses.objs[3];
    ok(method::<unsafe extern "system" fn(*mut c_void) -> i32>(ac, 10)(ac))?; // Start

    // WAVEFORMATEX: tag@0 channels@2 rate@4 bits@14; extensible SubFormat.data1 @24
    let f = ses.fmt as *const u8;
    let tag = (f as *const u16).read_unaligned();
    let channels = (f.add(2) as *const u16).read_unaligned().max(1) as usize;
    let rate = (f.add(4) as *const u32).read_unaligned().max(8000) as f32;
    let bits = (f.add(14) as *const u16).read_unaligned();
    let is_float = tag == 3 || (tag == 0xFFFE && (f.add(24) as *const u32).read_unaligned() == 3);
    if !(is_float && bits == 32) && bits != 16 {
        return Err(()); // unusual format; not worth supporting
    }

    type NextSize = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type GetBuffer = unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32, *mut u64, *mut u64) -> i32;
    type ReleaseBuffer = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    let a_low = 1.0 - (-std::f32::consts::TAU * 160.0 / rate).exp(); // bass < ~160 Hz
    let a_mid = 1.0 - (-std::f32::consts::TAU * 2500.0 / rate).exp(); // treble > ~2.5 kHz
    let (mut lp_low, mut lp_mid) = (0.0f32, 0.0f32);
    let mut bands = [Band { peak: 0.0, env: 0.0 }, Band { peak: 0.0, env: 0.0 }, Band { peak: 0.0, env: 0.0 }];
    live.store(true, Ordering::Relaxed);

    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(15));
        let (mut sum, mut sum_low, mut sum_high, mut count) = (0.0f32, 0.0f32, 0.0f32, 0u32);
        loop {
            let mut next = 0u32;
            ok(method::<NextSize>(cap, 5)(cap, &mut next))?;
            if next == 0 {
                break;
            }
            let (mut data, mut frames, mut flags) = (null_mut(), 0u32, 0u32);
            ok(method::<GetBuffer>(cap, 3)(cap, &mut data, &mut frames, &mut flags, null_mut(), null_mut()))?;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT != 0 || data.is_null();
            for fi in 0..frames as usize {
                let mut x = 0.0f32;
                if !silent {
                    for ch in 0..channels {
                        let k = fi * channels + ch;
                        x += if bits == 32 {
                            (data as *const f32).add(k).read_unaligned()
                        } else {
                            (data as *const i16).add(k).read_unaligned() as f32 / 32768.0
                        };
                    }
                    x /= channels as f32;
                }
                lp_low += a_low * (x - lp_low);
                lp_mid += a_mid * (x - lp_mid);
                let high = x - lp_mid;
                sum += x * x;
                sum_low += lp_low * lp_low;
                sum_high += high * high;
            }
            count += frames;
            ok(method::<ReleaseBuffer>(cap, 4)(cap, frames))?;
        }
        // Nothing playing means no packets at all: treat as silence so the lights settle.
        let rms = |s: f32| if count > 0 { (s / count as f32).sqrt() } else { 0.0 };
        let out = [bands[0].update(rms(sum)), bands[1].update(rms(sum_low)), bands[2].update(rms(sum_high))];
        for k in 0..3 {
            vals[k].store(out[k].to_bits(), Ordering::Relaxed);
        }
    }
    Ok(())
}
