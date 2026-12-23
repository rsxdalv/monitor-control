//! What the recorded scenarios cannot reach: the worker thread, the single-instance check, and the
//! keyboard and focus handling of the real windows.

mod common;

use std::sync::Arc;

use common::{scratch, World};
use monitor_control::ddc::hardware_id;
use monitor_control::presets::{store_path, FILE_NAME};

#[test]
fn hardware_id_is_the_second_part_of_the_device_id() {
    assert_eq!(hardware_id(r"\\?\DISPLAY#MSI3BC6#5&2a&0&UID1#{e6f0}"), "MSI3BC6");
    assert_eq!(hardware_id("PLAINID"), "PLAINID");
    assert_eq!(hardware_id(""), "");
}

#[test]
fn the_preset_file_is_where_python_puts_it() {
    let env = |set: &'static [(&str, &str)]| {
        move |name: &str| set.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into())
    };
    let profile = env(&[("USERPROFILE", "profile"), ("HOMEDRIVE", "d"), ("HOMEPATH", "p")]);
    assert_eq!(store_path(profile), Some(std::path::Path::new("profile").join(FILE_NAME)));
    let drive = env(&[("HOMEDRIVE", "d"), ("HOMEPATH", "p")]);
    assert_eq!(store_path(drive), Some(std::path::Path::new("dp").join(FILE_NAME)));
    assert_eq!(store_path(env(&[])), None);
}

/// A hand-edited preset that makes no sense must not stop the worker (in Python it would).
#[test]
fn a_nonsense_preset_is_ignored() {
    use monitor_control::app::{App, Body};
    let store = scratch("nonsense").join(FILE_NAME);
    std::fs::write(&store, r#"{"MSI3BC6": {"a": {"mode": [1]}, "b": {"values": {"x": 1}}}}"#).unwrap();
    let world = Arc::new(World::new(&msi()));
    let mut app = App::new(world.clone(), store);
    let settle = |app: &mut App| loop {
        while app.shared.work_one() {}
        if !app.shared.has_events() {
            break;
        }
        app.pump();
    };
    settle(&mut app);
    let before = world.trace();
    app.apply(0);
    settle(&mut app);
    app.apply(1);
    settle(&mut app);
    assert_eq!(world.trace(), before, "nothing was sent to the monitor");
    app.slider_moved(0x10, 1);
    settle(&mut app);
    assert!(world.trace().ends_with("set 100 10 1\n"));
    assert!(matches!(app.body, Body::Panel(_)));
}

fn msi() -> serde_json::Value {
    serde_json::json!([{
        "device_id": "\\\\?\\DISPLAY#MSI3BC6#5&1&0&UID1#{e6f0}", "connected": true,
        "codes": {"16": [70, 100], "18": [70, 100], "22": [50, 100], "24": [50, 100],
                  "26": [50, 100], "20": [5, 11]},
        "mode_reads": {}, "rgb_mode": 7, "temperature_mode": 6,
    }])
}

#[cfg(windows)]
mod windows {
    use std::time::{Duration, Instant};

    use monitor_control::app::{Body, Item};
    use monitor_control::win::{tray, Ui};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use super::*;

    fn pump_until(ui: &Ui, what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            ui.pump_messages();
            std::thread::sleep(Duration::from_millis(5));
        }
        ui.pump_messages();
    }

    fn has_panel(ui: &Ui) -> bool {
        ui.app.try_borrow().is_ok_and(|app| matches!(app.body, Body::Panel(_)))
    }

    fn slider(ui: &Ui, code: u8) -> Option<u32> {
        let app = ui.app.borrow();
        let Body::Panel(panel) = &app.body else { return None };
        panel.items.iter().find_map(|item| match item {
            Item::Slider { code: c, value, .. } if *c == code => Some(*value),
            _ => None,
        })
    }

    /// One test, because the single-instance window is shared by the whole machine.
    #[test]
    fn worker_thread_single_instance_keys_and_focus() {
        assert!(!tray::show_running_instance(), "another copy of the app is running");
        let store = scratch("windows-behaviour").join(FILE_NAME);
        let world = Arc::new(World::new(&msi()));
        let ui = Ui::new(world.clone(), store.clone(), Some(Box::new(|_, _, _| true)));
        ui.start_worker();
        pump_until(&ui, "the panel", || has_panel(&ui));
        let visible = || unsafe { IsWindowVisible(ui.main_window()) != 0 };
        assert!(!visible(), "--tray keeps the panel hidden");

        // a second copy finds this one and asks it to open
        assert!(tray::show_running_instance());
        pump_until(&ui, "the panel to open", visible);
        pump_until(&ui, "the values", || has_panel(&ui));

        // closing hides; the app stays
        unsafe { SendMessageW(ui.main_window(), WM_CLOSE, 0, 0) };
        assert!(!visible());
        unsafe { SendMessageW(ui.tray_window(), tray::WM_SHOWPANEL, 0, 0) };
        pump_until(&ui, "reopening", || visible() && has_panel(&ui));

        // On top
        let on_top = || unsafe { GetWindowLongW(ui.main_window(), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 };
        let checkbox = unsafe { GetDlgItem(ui.main_window(), 102) };
        assert!(!on_top());
        unsafe { SendMessageW(checkbox, BM_CLICK, 0, 0) };
        assert!(on_top());
        unsafe { SendMessageW(checkbox, BM_CLICK, 0, 0) };
        assert!(!on_top());

        // Enter in the name box saves
        let entry = unsafe { GetDlgItem(ui.main_window(), 350) };
        let name: Vec<u16> = "typed\0".encode_utf16().collect();
        unsafe {
            SetWindowTextW(entry, name.as_ptr());
            PostMessageW(entry, WM_KEYDOWN, VK_RETURN as usize, 0);
        }
        let saved = || std::fs::read_to_string(&store).is_ok_and(|t| t.contains("\"typed\""));
        pump_until(&ui, "the preset to be saved", saved);
        pump_until(&ui, "the redraw", || has_panel(&ui));

        // the popup opens from the tray, closes on Escape and when another program takes over
        for (message, wparam) in [(WM_KEYDOWN, VK_ESCAPE as usize), (WM_ACTIVATEAPP, 0)] {
            std::thread::sleep(Duration::from_millis(450));
            world.wait(450);
            unsafe { SendMessageW(ui.tray_window(), tray::WM_TRAY, 1, WM_LBUTTONUP as isize) };
            pump_until(&ui, "the popup", || ui.flyout_window().is_some());
            let popup = ui.flyout_window().unwrap();
            unsafe { SendMessageW(popup, message, wparam, 0) };
            pump_until(&ui, "the popup to close", || ui.flyout_window().is_none());
        }

        // the worker picks up a slider without anyone driving it
        ui.app.borrow_mut().slider_moved(0x10, 33);
        pump_until(&ui, "the write", || world.trace().contains("set 100 10 33"));
        assert_eq!(slider(&ui, 0x10), Some(33));
    }
}
