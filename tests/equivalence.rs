//! Replays the scenarios that `tests/reference/generate.py` ran against the Python app, and
//! demands the same bytes: monitor calls, sleeps, dialogs, preset file and screen text.
//!
//! `MC_REFERENCE_DIR` points at the generator's output. Without it these tests are skipped,
//! unless `MC_REQUIRE_REFERENCE` is set (as it is in CI), in which case they fail.

mod common;
#[cfg(windows)]
mod windows_driver;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{scratch, World};
use monitor_control::app::{slider_text, App, Body, Change, FlyoutRow, Item, Presets, QUICK};
use monitor_control::{draw, presets, pyjson};
use serde_json::{json, Value};

fn reference() -> Option<PathBuf> {
    match std::env::var_os("MC_REFERENCE_DIR") {
        Some(dir) => Some(dir.into()),
        None => {
            assert!(std::env::var_os("MC_REQUIRE_REFERENCE").is_none(), "MC_REFERENCE_DIR is not set");
            eprintln!("skipped: MC_REFERENCE_DIR is not set");
            None
        }
    }
}

fn files(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == extension))
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no .{extension} files in {folder:?}");
    found
}

/// One way of performing the actions on the Rust app.
pub trait Driver {
    fn act(&mut self, action: &[Value]);
    /// What is on screen, one JSON array per line, in the Python harness's vocabulary.
    fn view(&mut self) -> Vec<Value>;
}

pub struct Scenario {
    pub name: String,
    pub tray: bool,
    pub world: Arc<World>,
    pub store: PathBuf,
    pub actions: Vec<Value>,
    expected: String,
    last_file: Option<Vec<u8>>,
}

fn load(path: &Path, driver: &str) -> Scenario {
    let scenario: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let name = scenario["name"].as_str().unwrap().to_string();
    let store = scratch(&format!("{driver}-{name}")).join(presets::FILE_NAME);
    let _ = fs::remove_file(&store);
    if let Some(text) = scenario["file"].as_str() {
        fs::write(&store, text).unwrap();
    }
    Scenario {
        tray: scenario["tray"].as_bool().unwrap(),
        world: Arc::new(World::new(&scenario["monitors"])),
        last_file: fs::read(&store).ok(),
        store,
        actions: scenario["actions"].as_array().unwrap().clone(),
        expected: fs::read_to_string(path.with_extension("trace")).unwrap(),
        name,
    }
}

fn record(scenario: &mut Scenario, driver: &mut dyn Driver, action: &Value) {
    scenario.world.log(format!("> {action}"));
    let now = fs::read(&scenario.store).ok();
    if now != scenario.last_file {
        let shown = match &now {
            Some(bytes) => bytes.iter().map(|b| format!("{b:02x}")).collect(),
            None => "gone".to_string(),
        };
        scenario.world.log(format!("file {shown}"));
        scenario.last_file = now;
    }
    for line in driver.view() {
        scenario.world.log(format!("  {line}"));
    }
}

fn differences(scenario: &Scenario) -> Option<String> {
    let actual = scenario.world.trace();
    if actual == scenario.expected {
        return None;
    }
    let expected: Vec<&str> = scenario.expected.lines().collect();
    let actual: Vec<&str> = actual.lines().collect();
    let at =
        expected.iter().zip(&actual).position(|(a, b)| a != b).unwrap_or(expected.len().min(actual.len()));
    let around = |lines: &[&str]| lines[at.saturating_sub(12)..(at + 6).min(lines.len())].join("\n");
    Some(format!(
        "{}: first difference at line {}\n--- python\n{}\n--- rust\n{}",
        scenario.name,
        at + 1,
        around(&expected),
        around(&actual)
    ))
}

/// Runs every recorded scenario through the drivers `make` builds.
pub fn replay(driver_name: &str, make: impl Fn(&Scenario) -> Box<dyn Driver>) {
    let Some(reference) = reference() else { return };
    let mut failures = Vec::new();
    let (mut scenarios, mut actions, mut calls) = (0, 0, 0);
    for path in files(&reference.join("scenarios"), "json") {
        // MC_ONLY=name replays just the scenarios whose file name contains it
        if std::env::var("MC_ONLY").is_ok_and(|only| !path.to_string_lossy().contains(&only)) {
            continue;
        }
        let mut scenario = load(&path, driver_name);
        if std::env::var_os("MC_VERBOSE").is_some() {
            eprintln!("{driver_name}: {}", scenario.name);
        }
        let mut driver = make(&scenario);
        record(&mut scenario, driver.as_mut(), &json!(["start"]));
        for action in scenario.actions.clone() {
            driver.act(action.as_array().unwrap());
            record(&mut scenario, driver.as_mut(), &action);
        }
        scenarios += 1;
        actions += scenario.actions.len();
        let trace = scenario.world.trace();
        calls += trace.lines().filter(|l| l.starts_with("get ") || l.starts_with("set ")).count();
        failures.extend(differences(&scenario));
        drop(driver);
        let _ = fs::remove_dir_all(scenario.store.parent().unwrap());
    }
    println!("{driver_name}: {scenarios} scenarios, {actions} actions, {calls} monitor calls compared");
    assert!(
        failures.is_empty(),
        "{} of {scenarios} scenarios differ from Python\n\n{}",
        failures.len(),
        failures.iter().take(3).cloned().collect::<Vec<_>>().join("\n\n")
    );
}

// --- the controller on its own ------------------------------------------

struct Headless {
    app: App,
    world: Arc<World>,
    store: PathBuf,
    visible: bool,
}

impl Headless {
    fn answer(&mut self, question: Option<monitor_control::app::Confirm>, yes: &Value) {
        if let Some(question) = question {
            self.world.log(format!("ask {}", json!([question.title, question.text])));
            if yes.as_bool().unwrap() {
                self.app.confirmed(question);
            }
        }
    }

    fn items(&self) -> &[Item] {
        match &self.app.body {
            Body::Panel(panel) => &panel.items,
            Body::Message(_) => &[],
        }
    }

    fn click(&mut self, text: &str) {
        let has = |wanted: fn(&Item) -> bool| self.items().iter().any(wanted);
        if text == "Refresh" {
            self.app.scan();
        } else if let Some(index) = QUICK.iter().position(|(name, _)| *name == text) {
            if has(|i| matches!(i, Item::Quick)) {
                self.app.quick(index);
            }
        } else {
            match text {
                "Extra dim" => self.app.extra_dim(),
                "Colours 50" => self.app.neutral(),
                "Boost" => self.app.boost(),
                "Back to standard" => self.app.back_to_standard(),
                "More settings" => self.app.toggle_more(),
                "Mute monitor audio" => {
                    let checked = self.items().iter().find_map(|i| match i {
                        Item::Mute { checked } => Some(*checked),
                        _ => None,
                    });
                    if let Some(checked) = checked {
                        self.app.mute(!checked);
                    }
                }
                other => panic!("unknown button {other}"),
            }
        }
    }
}

fn index(value: &Value) -> usize {
    value.as_u64().unwrap() as usize
}

/// `["fake", "file" | "file_hex", ...]`
pub fn write_store(store: &Path, args: &[Value]) -> bool {
    match args[0].as_str().unwrap() {
        "file" => match args[1].as_str() {
            Some(text) => fs::write(store, text).unwrap(),
            None => drop(fs::remove_file(store)),
        },
        "file_hex" => {
            let hex = args[1].as_str().unwrap();
            let bytes: Vec<u8> =
                (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
            fs::write(store, bytes).unwrap();
        }
        _ => return false,
    }
    true
}

impl Driver for Headless {
    fn act(&mut self, action: &[Value]) {
        let args = &action[1..];
        match action[0].as_str().unwrap() {
            "run" => loop {
                while self.app.shared.work_one() {}
                if !self.app.shared.has_events() {
                    break;
                }
                self.app.pump();
            },
            "work" => {
                self.app.shared.work_one();
            }
            "pump" => self.app.pump(),
            "pick_monitor" => self.app.pick_monitor(index(&args[0])),
            "slider" => {
                let code = index(&args[0]) as u8;
                let max = self.items().iter().find_map(|i| match i {
                    Item::Slider { code: c, max, .. } if *c == code => Some(*max),
                    _ => None,
                });
                if let Some(max) = max {
                    self.app.slider_moved(code, (index(&args[1]) as u32).min(max));
                }
            }
            "wheel" => self.app.wheel(index(&args[0]) as u8, args[1].as_i64().unwrap() > 0),
            "click" => self.click(args[0].as_str().unwrap()),
            "pick_mode" => self.app.pick_mode(index(&args[0])),
            "save" => {
                let question = self.app.save(args[0].as_str().unwrap());
                self.answer(question, &args[1]);
            }
            "preset" => self.app.apply(index(&args[0])),
            "delete" => {
                let question = self.app.delete(index(&args[0]));
                self.answer(question, &args[1]);
            }
            "tray_left" => {
                self.app.pump();
                self.app.toggle_flyout();
            }
            "tray_open" => {
                self.app.pump();
                self.app.show_panel();
            }
            "close" => self.visible = false,
            "focus_lost" | "escape" => self.app.close_flyout(),
            "flyout_x" => {
                let row = index(&args[0]);
                let rows = self.app.flyout.as_ref().and_then(|f| f.rows.as_ref());
                if let Some(FlyoutRow::Slider { max, .. }) = rows.and_then(|r| r.get(row)) {
                    // the track runs from 34 to 288 on the 328 wide slider
                    let raw = (args[1].as_f64().unwrap() - 34.0) / 254.0 * f64::from(*max);
                    self.app.flyout_set(row, raw);
                }
            }
            "flyout_wheel" => {
                self.app.flyout_wheel(index(&args[0]), args[1].as_i64().unwrap() > 0);
            }
            "wait" => self.world.wait(args[0].as_u64().unwrap()),
            "fake" => {
                if !write_store(&self.store, args) {
                    self.world.fake(args);
                }
            }
            other => panic!("unknown action {other}"),
        }
        if self.app.take_changes().contains(&Change::ShowPanel) {
            self.visible = true;
        }
    }

    fn view(&mut self) -> Vec<Value> {
        let mut lines =
            vec![json!(["window", u8::from(self.visible)]), json!(["picker", self.app.picker_text])];
        let button = |text: &str| json!(["button", text, 1]);
        let label = |text: &str| json!(["label", text]);
        if let Body::Message(text) = &self.app.body {
            lines.push(label(text));
        }
        for item in self.items() {
            match item {
                Item::Slider { code, label: name, value, max } => {
                    lines.push(label(name));
                    lines.push(label(&slider_text(*code, *value)));
                    lines.push(json!(["slider", value.min(max), max]));
                }
                Item::Mode { choices, names, text, standard } => {
                    lines.push(label("Colour mode"));
                    lines.push(json!(["combo", text, u8::from(!choices.is_empty()), names]));
                    lines.push(json!(["button", "Back to standard", u8::from(*standard)]));
                }
                Item::Caption(text) => lines.push(label(text)),
                Item::Quick => lines.extend(QUICK.iter().map(|(name, _)| button(name))),
                Item::Extremes => lines.extend(["Extra dim", "Colours 50", "Boost"].map(button)),
                Item::More { open } => {
                    let arrow = if *open { '\u{25be}' } else { '\u{25b8}' };
                    lines.push(button(&format!("{arrow}  More settings")));
                }
                Item::Mute { checked } => {
                    lines.push(json!(["check", "Mute monitor audio", u8::from(*checked)]));
                }
                Item::Presets(found) => {
                    lines.push(json!(["group", "My presets"]));
                    match found {
                        Presets::Unreadable(text) => lines.push(label(text)),
                        Presets::Saved { names, note } => {
                            lines.extend(names.iter().map(|n| button(&String::from_utf16_lossy(n))));
                            lines.push(json!(["entry"]));
                            lines.push(button("Save current"));
                            lines.push(label(note));
                        }
                    }
                }
            }
        }
        lines.extend(flyout_view(&self.app));
        lines
    }
}

pub fn flyout_view(app: &App) -> Vec<Value> {
    let Some(flyout) = &app.flyout else { return vec![json!(["flyout", 0])] };
    let mut lines = vec![json!(["flyout", 1])];
    for row in flyout.rows.iter().flatten() {
        lines.push(match row {
            FlyoutRow::NoAnswer(text) => json!(["row", text]),
            FlyoutRow::Slider { name, value, max, .. } => json!(["row", name, value, max]),
        });
    }
    lines
}

#[test]
fn controller_matches_python() {
    replay("controller", |scenario| {
        Box::new(Headless {
            app: App::new(scenario.world.clone(), scenario.store.clone()),
            world: scenario.world.clone(),
            store: scenario.store.clone(),
            visible: !scenario.tray,
        })
    });
}

#[cfg(windows)]
#[test]
fn windows_controls_match_python() {
    replay("windows", |scenario| Box::new(windows_driver::Windows::new(scenario)));
}

/// What `load_presets` followed by `save_presets` makes of some two thousand documents.
#[test]
fn preset_files_match_python() {
    let Some(reference) = reference() else { return };
    let store = scratch("json").join(presets::FILE_NAME);
    let cases = files(&reference.join("json"), "in");
    let mut accepted = 0;
    for path in &cases {
        let document = fs::read(path).unwrap();
        let text = std::str::from_utf8(&document).map(|t| t.replace("\r\n", "\n").replace('\r', "\n"));
        let loaded = text.ok().and_then(|t| pyjson::loads(&t).ok());
        match fs::read(path.with_extension("out")) {
            Ok(expected) => {
                let value = loaded.unwrap_or_else(|| panic!("{path:?} must load"));
                presets::save(&store, &value).unwrap();
                assert_eq!(fs::read(&store).unwrap(), expected, "{path:?}");
                // and the app itself takes it when it is an object, leaving it unchanged on disk
                assert_eq!(presets::load(&store).is_ok(), value.as_object().is_some(), "{path:?}");
                accepted += 1;
            }
            Err(_) => assert!(loaded.is_none(), "{path:?} must be rejected, as Python rejects it"),
        }
    }
    println!("{} documents, {accepted} of them readable", cases.len());
    let _ = fs::remove_dir_all(store.parent().unwrap());
}

#[test]
fn bitmaps_match_python() {
    let Some(reference) = reference() else { return };
    let mut compared = 0;
    for path in files(&reference.join("draw"), "bin") {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let parts: Vec<&str> = name.split('_').collect();
        let size: u32 = parts[1].parse().unwrap();
        let ours = match parts[0] {
            "icon" => draw::sun_icon(size),
            _ => draw::knob(size, parts[2].parse::<f64>().unwrap() / 1000.0).concat(),
        };
        assert!(ours == fs::read(&path).unwrap(), "{name} differs");
        compared += 1;
    }
    println!("{compared} bitmaps identical");
}
