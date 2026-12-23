//! Pictures of the real windows over a fake monitor, so that someone can look at the UI.
//! Writes BMP files into `MC_SCREENSHOTS`; does nothing when that is not set.

#![cfg(windows)]

mod common;

use std::path::Path;
use std::ptr::null_mut;
use std::sync::Arc;

use common::{scratch, World};
use monitor_control::presets::FILE_NAME;
use monitor_control::win::Ui;
use serde_json::json;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// `PW_RENDERFULLCONTENT`
const FULL_CONTENT: u32 = 2;

fn capture(window: HWND, path: &Path) {
    unsafe {
        RedrawWindow(window, std::ptr::null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(window, &mut rect);
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let screen = GetDC(null_mut());
        let memory = CreateCompatibleDC(screen);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(memory, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old = SelectObject(memory, bitmap);
        PrintWindow(window, memory, FULL_CONTENT);
        GdiFlush();
        let length = (width * height * 4) as usize;
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), length);
        let mut file = b"BM".to_vec();
        for field in [54 + length as u32, 0, 54, 40, width as u32, (-height) as u32] {
            file.extend(field.to_le_bytes());
        }
        file.extend(1u16.to_le_bytes());
        file.extend(32u16.to_le_bytes());
        file.extend([0u8; 24]);
        file.extend(pixels);
        std::fs::write(path, file).unwrap();
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
    }
}

fn settle(ui: &Ui) {
    loop {
        let shared = ui.app.borrow().shared.clone();
        while shared.work_one() {}
        if !shared.has_events() {
            break;
        }
        ui.app.borrow_mut().pump();
        ui.sync();
    }
    ui.sync();
    ui.pump_messages();
    std::thread::sleep(std::time::Duration::from_millis(300));
    ui.pump_messages();
}

#[test]
fn screenshots() {
    let Some(folder) = std::env::var_os("MC_SCREENSHOTS") else { return };
    let folder = Path::new(&folder);
    std::fs::create_dir_all(folder).unwrap();
    let codes = json!({"16": [70, 100], "18": [70, 100], "98": [40, 100], "22": [50, 100], "24": [50, 100],
        "26": [50, 100], "135": [50, 100], "12": [70, 140], "108": [50, 100], "110": [50, 100],
        "112": [50, 100], "20": [5, 11], "141": [2, 2]});
    let monitors = json!([
        {"device_id": "\\\\?\\DISPLAY#MSI3BC6#1", "connected": true, "codes": codes,
         "mode_reads": {}, "rgb_mode": 7, "temperature_mode": 6},
        {"device_id": "\\\\?\\DISPLAY#GSM59F1#2", "connected": true,
         "codes": {"16": [35, 100], "18": [75, 100]}, "mode_reads": {}, "rgb_mode": 11, "temperature_mode": 8},
    ]);
    let world = Arc::new(World::new(&monitors));
    let store = scratch("screenshots").join(FILE_NAME);
    let preset = r#"{"values": {"16": 30}, "mode": 7}"#;
    let saved: Vec<String> =
        ["Film", "Reading", "Night shift", "x&y"].iter().map(|n| format!("\"{n}\": {preset}")).collect();
    std::fs::write(&store, format!("{{\"MSI3BC6\": {{{}}}}}", saved.join(", "))).unwrap();

    let ui = Ui::new(world.clone(), store, Some(Box::new(|_, _, _| true)));
    ui.show();
    ui.pump_messages();
    capture(ui.main_window(), &folder.join("1-looking.bmp"));
    settle(&ui);
    capture(ui.main_window(), &folder.join("2-panel.bmp"));
    ui.app.borrow_mut().toggle_more();
    settle(&ui);
    capture(ui.main_window(), &folder.join("3-more-settings.bmp"));
    // the panel shrinks again: nothing of the longer one may be left behind
    ui.app.borrow_mut().toggle_more();
    settle(&ui);
    capture(ui.main_window(), &folder.join("4-closed-again.bmp"));

    // a preset whose brightness does not take, so that the note wraps onto a second line
    world.fake(&[json!("ignore"), json!(0), json!(16), json!(true)]);
    world.fake(&[json!("ignore"), json!(0), json!(20), json!(true)]);
    ui.app.borrow_mut().apply(0);
    settle(&ui);
    capture(ui.main_window(), &folder.join("5-did-not-take.bmp"));

    // the second monitor has less to show, chosen the way a user does
    unsafe {
        let picker = GetDlgItem(ui.main_window(), 100);
        SendMessageW(picker, CB_SETCURSEL, 1, 0);
        SendMessageW(ui.main_window(), WM_COMMAND, 100 | (CBN_SELENDOK as usize) << 16, picker as isize);
    }
    settle(&ui);
    capture(ui.main_window(), &folder.join("6-second-monitor.bmp"));

    ui.app.borrow_mut().toggle_flyout();
    settle(&ui);
    capture(ui.flyout_window().unwrap(), &folder.join("7-popup.bmp"));
}
