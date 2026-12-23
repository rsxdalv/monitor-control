//! Monitor Control. `--tray` starts with the panel hidden.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use monitor_control::presets::{store_path, FILE_NAME};
    use monitor_control::win::{ddc::Dxva2, tray, Ui};
    use std::sync::Arc;

    if tray::show_running_instance() {
        return;
    }
    let store = store_path(|name| std::env::var_os(name)).unwrap_or_else(|| FILE_NAME.into());
    let ui = Ui::new(Arc::new(Dxva2::new()), store, None);
    ui.start_worker();
    if !std::env::args_os().any(|arg| arg == "--tray") {
        ui.show();
    }
    ui.run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Monitor Control runs on Windows only.");
    std::process::exit(1);
}
