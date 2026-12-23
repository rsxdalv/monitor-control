//! Performs the actions on the real windows, by sending them the messages a user's input would.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use monitor_control::app::{Body, Item};
use monitor_control::win::Ui;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::common::World;
use crate::{flyout_view, write_store, Driver, Scenario};

const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOWPANEL: u32 = WM_APP + 2;
const TBM_GETPOS: u32 = WM_USER;
const TBM_GETRANGEMAX: u32 = WM_USER + 2;
const TBM_SETPOS: u32 = WM_USER + 5;
const TB_THUMBTRACK: usize = 5;

pub struct Windows {
    ui: Box<Ui>,
    world: Arc<World>,
    store: PathBuf,
    answer: Rc<Cell<bool>>,
}

fn send(window: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(window, message, wparam, lparam) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn text_of(window: HWND) -> String {
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(window) as usize + 1];
        let length = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..length as usize])
    }
}

fn class_of(window: HWND) -> String {
    let mut buffer = [0u16; 64];
    let length = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..length as usize]).to_lowercase()
}

fn index(value: &Value) -> usize {
    value.as_u64().unwrap() as usize
}

fn words(low: usize, high: usize) -> usize {
    (low & 0xffff) | (high & 0xffff) << 16
}

impl Windows {
    pub fn new(scenario: &Scenario) -> Windows {
        let answer = Rc::new(Cell::new(true));
        let (world, said) = (scenario.world.clone(), answer.clone());
        let confirm = move |_: HWND, title: &str, text: &str| {
            world.log(format!("ask {}", json!([title, text])));
            said.get()
        };
        let ui = Ui::new(scenario.world.clone(), scenario.store.clone(), Some(Box::new(confirm)));
        if !scenario.tray {
            ui.show();
        }
        ui.pump_messages();
        Windows { ui, world: scenario.world.clone(), store: scenario.store.clone(), answer }
    }

    fn item(&self, id: i32) -> Option<HWND> {
        let window = unsafe { GetDlgItem(self.ui.main_window(), id) };
        (!window.is_null()).then_some(window)
    }

    fn command(&self, id: usize, notification: u32, control: HWND) {
        send(self.ui.main_window(), WM_COMMAND, words(id, notification as usize), control as isize);
    }

    fn press(&self, button: HWND) {
        if unsafe { IsWindowEnabled(button) } != 0 {
            send(button, BM_CLICK, 0, 0);
        }
    }

    fn click(&self, text: &str) {
        let refresh = self.item(101).unwrap();
        if text == "Refresh" {
            return self.press(refresh);
        }
        let found = self.ui.body_controls().into_iter().find(|&w| {
            let id = unsafe { GetDlgCtrlID(w) };
            class_of(w) == "button" && !(1000..5000).contains(&id) && text_of(w).ends_with(text)
        });
        if let Some(button) = found {
            self.press(button);
        }
    }

    /// Sends `message` to the popup at a point `x` across the slider on `row`.
    fn on_flyout(&self, row: usize, x: f64, send_it: impl Fn(HWND, i32, i32)) {
        if let (Some(window), Some((left, top))) =
            (self.ui.flyout_window(), self.ui.flyout_slider_origin(row))
        {
            let k = self.ui.scale();
            send_it(window, left + (x * k).round() as i32, top + (16.0 * k).round() as i32);
        }
    }

    fn dismiss(&self, message: u32, wparam: usize) {
        match self.ui.flyout_window() {
            Some(window) => {
                send(window, message, wparam, 0);
            }
            // not on screen yet, so there is nothing to send to
            None => self.ui.app.borrow_mut().close_flyout(),
        }
    }

    pub fn perform(&mut self, action: &[Value]) {
        let args = &action[1..];
        let ui = &self.ui;
        match action[0].as_str().unwrap() {
            "run" => loop {
                let shared = ui.app.borrow().shared.clone();
                while shared.work_one() {}
                if !shared.has_events() {
                    break;
                }
                ui.app.borrow_mut().pump();
                ui.sync();
            },
            "work" => {
                let shared = ui.app.borrow().shared.clone();
                shared.work_one();
            }
            "pump" => ui.app.borrow_mut().pump(),
            "pick_monitor" => {
                if index(&args[0]) < ui.app.borrow().picker.len() {
                    let picker = self.item(100).unwrap();
                    send(picker, CB_SETCURSEL, index(&args[0]), 0);
                    self.command(100, CBN_SELENDOK, picker);
                }
            }
            "slider" => {
                if let Some(slider) = self.item(5000 + index(&args[0]) as i32) {
                    send(slider, TBM_SETPOS, 1, index(&args[1]) as isize);
                    send(ui.main_window(), WM_HSCROLL, words(TB_THUMBTRACK, 0), slider as isize);
                }
            }
            "wheel" => {
                if let Some(slider) = self.item(5000 + index(&args[0]) as i32) {
                    let delta = 120 * args[1].as_i64().unwrap() as isize;
                    send(slider, WM_MOUSEWHEEL, words(0, delta as usize), 0);
                }
            }
            "click" => self.click(args[0].as_str().unwrap()),
            "pick_mode" => {
                let choices = match &ui.app.borrow().body {
                    Body::Panel(panel) => panel.items.iter().find_map(|i| match i {
                        Item::Mode { choices, .. } => Some(choices.len()),
                        _ => None,
                    }),
                    Body::Message(_) => None,
                };
                if let Some(combo) = self.item(300).filter(|_| index(&args[0]) < choices.unwrap_or(0)) {
                    send(combo, CB_SETCURSEL, index(&args[0]), 0);
                    self.command(300, CBN_SELENDOK, combo);
                }
            }
            "save" => {
                if let Some(entry) = self.item(350) {
                    unsafe {
                        SetWindowTextW(entry, wide(args[0].as_str().unwrap()).as_ptr());
                    }
                    self.answer.set(args[1].as_bool().unwrap());
                    self.press(self.item(351).unwrap());
                }
            }
            "preset" => {
                if let Some(button) = self.item(1000 + index(&args[0]) as i32) {
                    self.press(button);
                }
            }
            "delete" => {
                if let Some(button) = self.item(1000 + index(&args[0]) as i32) {
                    self.answer.set(args[1].as_bool().unwrap());
                    send(button, WM_RBUTTONUP, 0, 0);
                }
            }
            "tray_left" => {
                send(ui.tray_window(), WM_TRAY, 1, WM_LBUTTONUP as isize);
            }
            "tray_open" => {
                send(ui.tray_window(), WM_SHOWPANEL, 0, 0);
            }
            "close" => {
                send(ui.main_window(), WM_CLOSE, 0, 0);
            }
            "focus_lost" => self.dismiss(WM_ACTIVATEAPP, 0),
            "escape" => self.dismiss(WM_KEYDOWN, VK_ESCAPE as usize),
            "flyout_x" => self.on_flyout(index(&args[0]), args[1].as_f64().unwrap(), |window, x, y| {
                let at = words(x as usize, y as usize) as isize;
                send(window, WM_LBUTTONDOWN, 1, at);
                send(window, WM_LBUTTONUP, 0, at);
            }),
            "flyout_wheel" => {
                let delta = 120 * args[1].as_i64().unwrap() as isize;
                self.on_flyout(index(&args[0]), 100.0, |window, x, y| {
                    let mut at = POINT { x, y };
                    unsafe {
                        ClientToScreen(window, &mut at);
                    }
                    send(
                        window,
                        WM_MOUSEWHEEL,
                        words(0, delta as usize),
                        words(at.x as usize, at.y as usize) as isize,
                    );
                });
            }
            "wait" => self.world.wait(args[0].as_u64().unwrap()),
            "fake" => {
                if !write_store(&self.store, args) {
                    self.world.fake(args);
                }
            }
            other => panic!("unknown action {other}"),
        }
        self.ui.pump_messages();
        self.ui.sync();
        self.ui.pump_messages();
    }

    /// The controls' own text and state, read back from Windows.
    fn read_controls(&self) -> Vec<Value> {
        let visible = unsafe { IsWindowVisible(self.ui.main_window()) } != 0;
        let picker = text_of(self.item(100).unwrap());
        let mut lines = vec![json!(["window", u8::from(visible)]), json!(["picker", picker])];
        let modes = match &self.ui.app.borrow().body {
            Body::Panel(panel) => panel.items.iter().find_map(|i| match i {
                Item::Mode { choices, .. } => Some(choices.len()),
                _ => None,
            }),
            Body::Message(_) => None,
        };
        for window in self.ui.body_controls() {
            let enabled = u8::from(unsafe { IsWindowEnabled(window) } != 0);
            lines.push(match class_of(window).as_str() {
                "static" => json!(["label", text_of(window)]),
                "edit" => json!(["entry"]),
                "msctls_trackbar32" => {
                    json!(["slider", send(window, TBM_GETPOS, 0, 0), send(window, TBM_GETRANGEMAX, 0, 0)])
                }
                "combobox" => {
                    let values: Vec<String> = (0..modes.unwrap_or(0))
                        .map(|i| {
                            let mut buffer = [0u16; 64];
                            send(window, CB_GETLBTEXT, i, buffer.as_mut_ptr() as isize);
                            let length = buffer.iter().position(|&c| c == 0).unwrap();
                            String::from_utf16_lossy(&buffer[..length])
                        })
                        .collect();
                    json!(["combo", text_of(window), enabled, values])
                }
                "button" => {
                    let style = unsafe { GetWindowLongW(window, GWL_STYLE) } & 0x0f;
                    let text = text_of(window).replace("&&", "&");
                    match style {
                        BS_GROUPBOX => json!(["group", text]),
                        BS_AUTOCHECKBOX => {
                            json!(["check", text, u8::from(send(window, BM_GETCHECK, 0, 0) == 1)])
                        }
                        _ => json!(["button", text, enabled]),
                    }
                }
                other => panic!("unexpected control {other}"),
            });
        }
        let app = self.ui.app.borrow();
        let filled = app.flyout.as_ref().is_some_and(|f| f.rows.is_some());
        let shown = self.ui.flyout_window().is_some_and(|w| unsafe { IsWindowVisible(w) } != 0);
        assert_eq!(shown, filled, "the popup is on screen exactly when it has content");
        lines.extend(flyout_view(&app));
        lines
    }
}

impl Driver for Windows {
    fn act(&mut self, action: &[Value]) {
        self.perform(action);
    }

    fn view(&mut self) -> Vec<Value> {
        self.read_controls()
    }
}
