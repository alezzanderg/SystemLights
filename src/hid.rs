//! Minimal Windows HID access (SetupAPI + hid.dll): find a device and send feature reports.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData, HidD_SetFeature, HidP_GetCaps,
    HIDD_ATTRIBUTES, HIDP_CAPS,
};
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};

pub struct HidDev {
    h: HANDLE,
}

// The handle is only used from one thread at a time.
unsafe impl Send for HidDev {}

impl Drop for HidDev {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

impl HidDev {
    pub fn set_feature(&self, data: &[u8]) -> bool {
        unsafe { HidD_SetFeature(self.h, data.as_ptr() as *const c_void, data.len() as u32) != 0 }
    }
}

unsafe fn open_path(path: *const u16) -> Option<HANDLE> {
    for access in [GENERIC_READ | GENERIC_WRITE, 0] {
        let h = CreateFileW(path, access, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if h != INVALID_HANDLE_VALUE {
            return Some(h);
        }
    }
    None
}

/// Device-interface paths (NUL-terminated UTF-16) of class `guid` whose path contains `needle`.
pub fn interface_paths(guid: &windows_sys::core::GUID, needle: &str) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(guid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set as isize == -1 {
            return out;
        }
        let mut i = 0;
        loop {
            let mut ifd: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            ifd.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, null(), guid, i, &mut ifd) == 0 {
                break;
            }
            i += 1;
            let mut need = 0u32;
            SetupDiGetDeviceInterfaceDetailW(set, &ifd, null_mut(), 0, &mut need, null_mut());
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u64; (need as usize).div_ceil(8) + 1];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &ifd, detail, need, null_mut(), null_mut()) == 0 {
                continue;
            }
            let path = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let len = (0..).take_while(|&k| *path.add(k) != 0).count();
            let p = std::slice::from_raw_parts(path, len);
            if String::from_utf16_lossy(p).to_ascii_lowercase().contains(needle) {
                let mut v = p.to_vec();
                v.push(0);
                out.push(v);
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

pub enum OpenError {
    /// No such device plugged in.
    NotFound,
    /// The device is there but Windows refused access (needs administrator rights).
    AccessDenied,
}

/// Open the HID collection of `vid:pid` whose feature report is `feature_len` bytes long.
pub fn open(vid: u16, pid: u16, feature_len: u16) -> Result<HidDev, OpenError> {
    let needle = format!("vid_{vid:04x}&pid_{pid:04x}");
    unsafe {
        let mut guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(&guid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set as isize == -1 {
            return Err(OpenError::NotFound);
        }
        let mut found = None;
        let mut denied = false;
        let mut i = 0;
        loop {
            let mut ifd: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            ifd.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, null(), &guid, i, &mut ifd) == 0 {
                break;
            }
            i += 1;
            let mut need = 0u32;
            SetupDiGetDeviceInterfaceDetailW(set, &ifd, null_mut(), 0, &mut need, null_mut());
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u64; (need as usize).div_ceil(8) + 1];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &ifd, detail, need, null_mut(), null_mut()) == 0 {
                continue;
            }
            let path = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let len = (0..).take_while(|&k| *path.add(k) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(path, len)).to_ascii_lowercase();
            if !text.contains(&needle) {
                continue;
            }
            let Some(h) = open_path(path) else {
                denied = true;
                continue;
            };
            let mut attr: HIDD_ATTRIBUTES = std::mem::zeroed();
            attr.Size = std::mem::size_of::<HIDD_ATTRIBUTES>() as u32;
            let mut ok = HidD_GetAttributes(h, &mut attr) != 0 && attr.VendorID == vid && attr.ProductID == pid;
            if ok {
                let mut pp = std::mem::zeroed();
                ok = false;
                if HidD_GetPreparsedData(h, &mut pp) != 0 {
                    let mut caps: HIDP_CAPS = std::mem::zeroed();
                    if HidP_GetCaps(pp, &mut caps) >= 0 {
                        ok = caps.FeatureReportByteLength == feature_len;
                    }
                    HidD_FreePreparsedData(pp);
                }
            }
            if ok {
                found = Some(HidDev { h });
                break;
            }
            CloseHandle(h);
        }
        SetupDiDestroyDeviceInfoList(set);
        match found {
            Some(d) => Ok(d),
            None if denied => Err(OpenError::AccessDenied),
            None => Err(OpenError::NotFound),
        }
    }
}
