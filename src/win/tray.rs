//! The notification-area icon (`tray.py`) and the single-instance check.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, DestroyMenu,
    FindWindowW, GetCursorPos, GetWindowThreadProcessId, PostMessageW, SetForegroundWindow, TrackPopupMenu,
    HICON, MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

use super::wide;
use crate::draw;

/// Shared with the Python version, so that either one finds the other running.
pub const CLASS_NAME: &str = "MonitorControlTray";
pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_SHOWPANEL: u32 = WM_APP + 2;
const TIP: &str = "Monitor brightness";

/// If the app is already running, asks it to open its panel and returns true.
pub fn show_running_instance() -> bool {
    unsafe {
        let window = FindWindowW(wide(CLASS_NAME).as_ptr(), null());
        if !window.is_null() {
            // or Windows would leave the panel behind the other windows
            let mut process = 0;
            GetWindowThreadProcessId(window, &mut process);
            AllowSetForegroundWindow(process);
            PostMessageW(window, WM_SHOWPANEL, 0, 0);
        }
        !window.is_null()
    }
}

pub(super) fn sun_icon(size: u32) -> HICON {
    let data = draw::sun_icon(size);
    unsafe {
        CreateIconFromResourceEx(
            data.as_ptr(),
            data.len() as u32,
            1,
            0x0003_0000,
            size as i32,
            size as i32,
            0,
        )
    }
}

fn icon_data(window: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = 1;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = icon;
    let tip = wide(TIP);
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}

pub(super) fn add(window: HWND, icon: HICON) {
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &icon_data(window, icon));
    }
}

pub(super) fn remove(window: HWND, icon: HICON) {
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &icon_data(window, icon));
    }
}

/// The right-click menu. Returns the 1-based choice, 0 for none.
pub(super) fn menu(window: HWND, items: &[&str]) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        for (i, text) in items.iter().enumerate() {
            AppendMenuW(menu, MF_STRING, i + 1, wide(text).as_ptr());
        }
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        SetForegroundWindow(window); // so the menu closes when clicking elsewhere
        let choice =
            TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, window, null_mut());
        DestroyMenu(menu);
        PostMessageW(window, WM_NULL, 0, 0);
        choice as usize
    }
}
