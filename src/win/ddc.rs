//! DDC/CI through dxva2.dll.

use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Display::{
    DestroyPhysicalMonitor, GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
    GetVCPFeatureAndVCPFeatureReply, SetVCPFeature, PHYSICAL_MONITOR,
};
use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR, MONITORINFOEXW,
};

use crate::ddc::Ddc;

/// `EDD_GET_DEVICE_INTERFACE_NAME`
const INTERFACE_NAME: u32 = 1;

pub struct Dxva2 {
    started: Instant,
}

impl Dxva2 {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Dxva2 { started: Instant::now() }
    }
}

unsafe extern "system" fn found(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, list: LPARAM) -> i32 {
    let list = &mut *(list as *mut Vec<(isize, String)>);
    let mut info: MONITORINFOEXW = std::mem::zeroed();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    GetMonitorInfoW(monitor, (&raw mut info).cast());
    let mut device: DISPLAY_DEVICEW = std::mem::zeroed();
    device.cb = size_of::<DISPLAY_DEVICEW>() as u32;
    let mut id = String::new();
    if EnumDisplayDevicesW(info.szDevice.as_ptr(), 0, &mut device, INTERFACE_NAME) != 0 {
        let length = device.DeviceID.iter().position(|&c| c == 0).unwrap_or(device.DeviceID.len());
        id = String::from_utf16_lossy(&device.DeviceID[..length]);
    }
    let mut count = 0;
    if GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count) != 0 {
        let mut physical: Vec<PHYSICAL_MONITOR> = vec![std::mem::zeroed(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(monitor, count, physical.as_mut_ptr()) != 0 {
            for one in &physical {
                list.push((one.hPhysicalMonitor as isize, id.clone()));
            }
        }
    }
    1
}

impl Ddc for Dxva2 {
    fn enumerate(&self) -> Vec<(isize, String)> {
        let mut list: Vec<(isize, String)> = Vec::new();
        unsafe {
            EnumDisplayMonitors(null_mut(), null(), Some(found), &raw mut list as LPARAM);
        }
        list
    }

    fn get_vcp(&self, handle: isize, code: u8) -> Option<(u32, u32)> {
        let (mut current, mut max) = (0, 0);
        let ok =
            unsafe { GetVCPFeatureAndVCPFeatureReply(handle as _, code, null_mut(), &mut current, &mut max) };
        (ok != 0).then_some((current, max))
    }

    fn set_vcp(&self, handle: isize, code: u8, value: u32) -> bool {
        unsafe { SetVCPFeature(handle as _, code, value) != 0 }
    }

    fn destroy(&self, handle: isize) {
        unsafe {
            DestroyPhysicalMonitor(handle as _);
        }
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}
