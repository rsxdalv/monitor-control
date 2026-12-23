//! What the app does, without any windows: a method for method port of `monitor_control.pyw`.
//!
//! [`App`] lives on the UI thread. It queues slow monitor work on [`Shared`], which one worker
//! thread runs; the answers come back through [`App::pump`]. The UI draws [`App::body`] and
//! [`App::flyout`] and is told what moved through [`App::take_changes`].

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::ddc::{hardware_id, Ddc, Monitor, Reply};
use crate::presets;
use crate::pyjson::{insert, wstr, Json, Wstr};

const PREFERRED: &str = "MSI3BC6";
const BRIGHTNESS: u8 = 0x10;
pub const TEMPERATURE: u8 = 0x0C;
pub const MUTE: u8 = 0x8D;
/// The monitor's own colour mode.
pub const MODE: u8 = 0x14;
const STANDARD: u32 = 0x05;

pub const SLIDERS: [(u8, &str); 6] = [
    (0x10, "Brightness"),
    (0x12, "Contrast"),
    (0x62, "Volume (monitor jack)"),
    (0x16, "Red"),
    (0x18, "Green"),
    (0x1A, "Blue"),
];
/// Under "More settings"; a monitor shows only the ones it answers.
pub const MORE: [(u8, &str); 5] = [
    (0x87, "Sharpness"),
    (TEMPERATURE, "Colour temperature"),
    (0x6C, "Black level red"),
    (0x6E, "Black level green"),
    (0x70, "Black level blue"),
];
pub const QUICK: [(&str, u32); 4] = [("Night", 15), ("Indoor", 45), ("Day", 80), ("Max", 100)];
/// Going past the brightness range: custom mode with these Red/Green/Blue levels.
const EXTRA_DIM: (u32, u32) = (0, 25);
const BOOST: (u32, u32) = (100, 100);
/// What a saved preset holds: the first five must answer, the rest are kept if the monitor has them.
const CORE: [u8; 5] = [0x10, 0x12, 0x16, 0x18, 0x1A];
const PICTURE: [u8; 9] = [0x10, 0x12, 0x16, 0x18, 0x1A, 0x87, 0x6C, 0x6E, 0x70];
const RGB: [u8; 3] = [0x16, 0x18, 0x1A];

pub const MODE_HINT: &str = "Moving Red, Green or Blue switches to Custom, which can look dimmer.";
pub const TEMPERATURE_HINT: &str = "Colour temperature also changes the colour mode.";

fn display_name(hardware_id: &str) -> &str {
    match hardware_id {
        "MSI3BC6" => "MSI G242L E14",
        "GSM59F1" => "LG UltraWide",
        other => other,
    }
}

/// Writing any Red/Green/Blue level moves the monitor into its custom mode. As read back.
fn custom_mode(monitor: &Monitor) -> u32 {
    if monitor.hardware_id == "MSI3BC6" {
        7
    } else {
        0x0B
    }
}

/// The MSI reads back a different number than the one written: (read, write), measured.
fn mode_writes(monitor: &Monitor) -> &'static [(u32, u32)] {
    if monitor.hardware_id == "MSI3BC6" {
        &[(77, 1), (6, 4), (5, 5), (10, 6), (1, 7), (4, 8), (11, 10), (7, 11)]
    } else {
        &[]
    }
}

fn mode_step(monitor: &Monitor, mode: u32) -> (u8, u32) {
    let written = mode_writes(monitor).iter().find(|(read, _)| *read == mode);
    (MODE, written.map_or(mode, |(_, write)| *write))
}

/// The replies for every code the panel shows.
#[derive(Clone)]
pub struct Values(Vec<(u8, Reply)>);

impl Values {
    fn read(monitor: &Monitor) -> Values {
        let codes = SLIDERS.iter().chain(&MORE).map(|(code, _)| *code).chain([MODE, MUTE]);
        Values(codes.map(|code| (code, monitor.get(code))).collect())
    }

    pub fn get(&self, code: u8) -> Reply {
        self.0.iter().find(|(c, _)| *c == code).and_then(|(_, reply)| *reply)
    }

    fn set(&mut self, code: u8, reply: (u32, u32)) {
        if let Some(entry) = self.0.iter_mut().find(|(c, _)| *c == code) {
            entry.1 = Some(reply);
        }
    }
}

#[derive(PartialEq, Eq)]
enum Key {
    Scan,
    Load,
    Set(u8),
    Mode,
    Change,
    Save,
    Apply,
    Flyout,
    FlyoutSet(String),
}

enum Job {
    Scan,
    Load(Monitor),
    Set(Monitor, u8, u32),
    CheckMode(Monitor),
    Change(Monitor, Vec<(u8, u32)>),
    Save(Monitor, Wstr),
    Apply(Monitor, String, Json),
    Flyout(u64),
    FlyoutSet(Monitor, u32),
}

enum Event {
    ShowList,
    Built(Monitor, Values, String),
    ShowMode(Monitor, u32),
    Saved(Monitor, Wstr, Vec<(u8, Reply)>, Values),
    FillFlyout(u64, Vec<(Monitor, Reply)>),
}

/// The state both threads touch. A newer job with the same key replaces the waiting one
/// but keeps its place in the queue.
pub struct Shared {
    ddc: Arc<dyn Ddc>,
    monitors: Mutex<Vec<Monitor>>,
    jobs: Mutex<VecDeque<(Key, Job)>>,
    ready: Condvar,
    events: Mutex<VecDeque<Event>>,
    next_uid: AtomicU64,
}

impl Shared {
    fn submit(&self, key: Key, job: Job) {
        let mut jobs = self.jobs.lock().unwrap();
        match jobs.iter_mut().find(|(k, _)| *k == key) {
            Some(waiting) => waiting.1 = job,
            None => jobs.push_back((key, job)),
        }
        self.ready.notify_one();
    }

    /// The worker thread: sleeps until there is work, and calls `notify` after each job.
    pub fn work_forever(&self, notify: impl Fn()) {
        loop {
            let job = {
                let mut jobs = self.jobs.lock().unwrap();
                loop {
                    match jobs.pop_front() {
                        Some((_, job)) => break job,
                        None => jobs = self.ready.wait(jobs).unwrap(),
                    }
                }
            };
            self.run(job);
            notify();
        }
    }

    /// Runs the oldest job on this thread, if there is one (the tests drive the app this way).
    pub fn work_one(&self) -> bool {
        let job = self.jobs.lock().unwrap().pop_front();
        job.map(|(_, job)| self.run(job)).is_some()
    }

    pub fn has_events(&self) -> bool {
        !self.events.lock().unwrap().is_empty()
    }

    fn post(&self, event: Event) {
        self.events.lock().unwrap().push_back(event);
    }

    fn monitors(&self) -> Vec<Monitor> {
        self.monitors.lock().unwrap().clone()
    }

    /// Closes the old handles and looks again, the preferred monitor first.
    fn rescan(&self) -> Vec<Monitor> {
        for monitor in self.monitors() {
            monitor.close();
        }
        let mut found: Vec<Monitor> = self
            .ddc
            .enumerate()
            .into_iter()
            .map(|(handle, device_id)| {
                let uid = self.next_uid.fetch_add(1, Ordering::Relaxed);
                Monitor::new(uid, handle, hardware_id(&device_id), self.ddc.clone())
            })
            .collect();
        found.sort_by_key(|m| m.hardware_id != PREFERRED);
        *self.monitors.lock().unwrap() = found.clone();
        found
    }

    fn run(&self, job: Job) {
        let sleep = |ms| self.ddc.sleep_ms(ms);
        match job {
            Job::Scan => {
                self.rescan();
                self.post(Event::ShowList);
            }
            Job::Load(monitor) => {
                let values = Values::read(&monitor);
                self.post(Event::Built(monitor, values, String::new()));
            }
            Job::Set(monitor, code, value) => {
                monitor.set(code, value);
            }
            Job::CheckMode(monitor) => {
                sleep(200);
                if let Some((mode, _)) = monitor.get(MODE) {
                    self.post(Event::ShowMode(monitor, mode));
                }
            }
            Job::Change(monitor, steps) => {
                for (code, value) in steps {
                    monitor.set(code, value);
                    sleep(if code == MODE { 800 } else { 50 });
                }
                sleep(500);
                let values = Values::read(&monitor);
                self.post(Event::Built(monitor, values, String::new()));
            }
            Job::Save(monitor, name) => {
                sleep(200); // let a just-moved slider settle
                let current = PICTURE.iter().map(|&code| (code, monitor.get(code))).collect();
                let values = Values::read(&monitor);
                self.post(Event::Saved(monitor, name, current, values));
            }
            Job::Apply(monitor, name, preset) => self.apply(monitor, name, &preset),
            Job::Flyout(id) => {
                let read = |monitors: Vec<Monitor>| -> Vec<(Monitor, Reply)> {
                    monitors.into_iter().map(|m| (m.clone(), m.get(BRIGHTNESS))).collect()
                };
                let mut readings = read(self.monitors());
                // handles go stale after a monitor sleeps
                if !readings.iter().all(|(_, reply)| reply.is_some()) {
                    readings = read(self.rescan());
                    self.post(Event::ShowList);
                }
                self.post(Event::FillFlyout(id, readings));
            }
            Job::FlyoutSet(monitor, value) => {
                monitor.set(BRIGHTNESS, value);
            }
        }
    }

    fn apply(&self, monitor: Monitor, name: String, preset: &Json) {
        let sleep = |ms| self.ddc.sleep_ms(ms);
        // A hand-edited preset that makes no sense stops here, before or between writes.
        let Some(entries) = preset.get_str("values").and_then(Json::as_object) else { return };
        let mut wanted: Vec<(i64, &Json)> = Vec::new();
        for (key, value) in entries {
            let Some(code) = py_int_str(&String::from_utf16_lossy(key)) else { return };
            match wanted.iter_mut().find(|(c, _)| *c == code) {
                Some(entry) => entry.1 = value,
                None => wanted.push((code, value)),
            }
        }
        let saved_mode = preset.get_str("mode").filter(|mode| **mode != Json::Null);
        if let Some(mode) = saved_mode {
            // mode first: it decides whether the Red/Green/Blue levels apply at all
            let written = mode_writes(&monitor).iter().find(|(read, _)| py_equals(mode, *read));
            let value = match written {
                Some((_, write)) => *write,
                None => match py_dword(mode) {
                    Some(value) => value,
                    None => return,
                },
            };
            monitor.set(MODE, value);
            sleep(800);
            if !py_equals(mode, custom_mode(&monitor)) {
                wanted.retain(|(code, _)| !RGB.iter().any(|&c| i64::from(c) == *code));
            }
        }
        for &(code, value) in &wanted {
            let Some(value) = py_dword(value) else { return };
            monitor.set(code as u8, value);
            sleep(50);
        }
        sleep(500);
        let values = Values::read(&monitor);
        let mut missed: Vec<&str> = Vec::new();
        for &(code, label) in SLIDERS.iter().chain(&MORE) {
            if let Some((_, value)) = wanted.iter().find(|(c, _)| *c == i64::from(code)) {
                if !values.get(code).is_some_and(|(now, _)| py_equals(value, now)) {
                    missed.push(label);
                }
            }
        }
        if let Some(mode) = saved_mode {
            if !values.get(MODE).is_some_and(|(now, _)| py_equals(mode, now)) {
                missed.push("colour mode");
            }
        }
        let note = if missed.is_empty() {
            format!("Applied '{name}'.")
        } else {
            format!("Applied '{name}', but these did not take: {}.", missed.join(", "))
        };
        self.post(Event::Built(monitor, values, note));
    }
}

/// Python's `str.isspace`, which also counts the four separator controls.
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// `int("...")` for a preset's keys.
fn py_int_str(text: &str) -> Option<i64> {
    let text = text.trim_matches(py_space);
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let well_formed = !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__");
    if !well_formed || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return None;
    }
    text.replace('_', "").parse().ok()
}

/// `int(value)` followed by ctypes squeezing it into a DWORD.
fn py_dword(value: &Json) -> Option<u32> {
    match value {
        Json::Bool(b) => Some(u32::from(*b)),
        Json::Int(digits) => {
            let magnitude = digits
                .trim_start_matches('-')
                .bytes()
                .fold(0u32, |n, b| n.wrapping_mul(10).wrapping_add(u32::from(b - b'0')));
            Some(if digits.starts_with('-') { magnitude.wrapping_neg() } else { magnitude })
        }
        Json::Float(f) if f.is_finite() => Some((f.trunc() % 4294967296.0) as i64 as u32),
        Json::Str(s) => py_int_str(&String::from_utf16_lossy(s)).map(|n| n as u32),
        _ => None,
    }
}

/// `value == number`
fn py_equals(value: &Json, number: u32) -> bool {
    match value {
        Json::Bool(b) => u32::from(*b) == number,
        Json::Int(digits) => digits.parse() == Ok(number),
        Json::Float(f) => *f == f64::from(number),
        _ => false,
    }
}

#[derive(Clone)]
pub enum Item {
    Slider {
        code: u8,
        label: &'static str,
        value: u32,
        max: u32,
    },
    /// `choices` are read-back values, in the order they are written.
    Mode {
        choices: Vec<u32>,
        names: Vec<String>,
        text: String,
        standard: bool,
    },
    Caption(&'static str),
    Quick,
    Extremes,
    More {
        open: bool,
    },
    Mute {
        checked: bool,
    },
    Presets(Presets),
}

#[derive(Clone)]
pub enum Presets {
    Unreadable(String),
    Saved { names: Vec<Wstr>, note: String },
}

/// The text beside a slider.
pub fn slider_text(code: u8, value: u32) -> String {
    if code == TEMPERATURE {
        format!("{} K", 3000 + 50 * u64::from(value))
    } else {
        value.to_string()
    }
}

#[derive(Clone)]
pub struct Panel {
    pub monitor: Monitor,
    values: Values,
    pub items: Vec<Item>,
}

#[derive(Clone)]
pub enum Body {
    Message(String),
    Panel(Panel),
}

#[derive(Clone)]
pub enum FlyoutRow {
    NoAnswer(String),
    Slider { monitor: Monitor, name: String, value: u32, max: u32 },
}

#[derive(Clone)]
pub struct Flyout {
    id: u64,
    /// `None` until the monitors have answered; nothing is shown before that.
    pub rows: Option<Vec<FlyoutRow>>,
}

/// What the UI has to redraw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Picker,
    Body,
    Mode,
    Slider(u8),
    Note,
    FlyoutFill,
    FlyoutClose,
    ShowPanel,
}

/// An action waiting for the user to say yes.
pub struct Confirm {
    pub title: &'static str,
    pub text: String,
    action: Pending,
}

enum Pending {
    Save(Monitor, Wstr),
    Delete(Monitor, Wstr),
}

pub struct App {
    pub shared: Arc<Shared>,
    store: PathBuf,
    /// The monitor names in the picker.
    pub picker: Vec<String>,
    pub selected: usize,
    /// Survives a rescan that finds nothing.
    pub picker_text: String,
    pub body: Body,
    pub flyout: Option<Flyout>,
    current: Option<Monitor>,
    show_more: bool,
    /// {hardware_id: settings to restore on "Back to standard"}
    before_extreme: HashMap<String, Vec<(u8, u32)>>,
    flyout_closed: Option<u64>,
    flyouts: u64,
    changes: Vec<Change>,
}

impl App {
    pub fn new(ddc: Arc<dyn Ddc>, store: PathBuf) -> App {
        let shared = Arc::new(Shared {
            ddc,
            monitors: Mutex::new(Vec::new()),
            jobs: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            events: Mutex::new(VecDeque::new()),
            next_uid: AtomicU64::new(1),
        });
        let mut app = App {
            shared,
            store,
            picker: Vec::new(),
            selected: 0,
            picker_text: String::new(),
            body: Body::Message(String::new()),
            flyout: None,
            current: None,
            show_more: false,
            before_extreme: HashMap::new(),
            flyout_closed: None,
            flyouts: 0,
            changes: Vec::new(),
        };
        app.scan();
        app
    }

    pub fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }

    /// Acts on everything the worker has finished.
    pub fn pump(&mut self) {
        loop {
            let event = self.shared.events.lock().unwrap().pop_front();
            match event {
                Some(Event::ShowList) => self.show_list(),
                Some(Event::Built(monitor, values, note)) => self.build(monitor, values, note),
                Some(Event::ShowMode(monitor, mode)) => self.show_mode(&monitor, mode),
                Some(Event::Saved(monitor, name, current, values)) => {
                    self.saved(monitor, name, current, values)
                }
                Some(Event::FillFlyout(id, readings)) => self.fill_flyout(id, readings),
                None => break,
            }
        }
    }

    fn message(&mut self, text: &str) {
        self.body = Body::Message(text.into());
        self.changes.push(Change::Body);
    }

    pub fn scan(&mut self) {
        self.message("Looking for monitors...");
        self.shared.submit(Key::Scan, Job::Scan);
    }

    fn show_list(&mut self) {
        let monitors = self.shared.monitors();
        self.picker = monitors.iter().map(|m| display_name(&m.hardware_id).to_string()).collect();
        self.changes.push(Change::Picker);
        if self.picker.is_empty() {
            self.message("No monitors found.");
            return;
        }
        self.selected = 0;
        self.picker_text = self.picker[0].clone();
        self.select(0);
    }

    /// The user chose a monitor in the picker.
    pub fn pick_monitor(&mut self, index: usize) {
        if let Some(name) = self.picker.get(index) {
            self.picker_text = name.clone();
            self.selected = index;
            self.select(index);
        }
    }

    fn select(&mut self, index: usize) {
        let Some(monitor) = self.shared.monitors().get(index).cloned() else { return };
        self.current = Some(monitor.clone());
        self.message("Reading settings...");
        self.shared.submit(Key::Load, Job::Load(monitor));
    }

    fn is_current(&self, monitor: &Monitor) -> bool {
        self.current.as_ref().is_some_and(|c| c.uid == monitor.uid)
    }

    fn panel(&mut self) -> Option<&mut Panel> {
        match &mut self.body {
            Body::Panel(panel) => Some(panel),
            Body::Message(_) => None,
        }
    }

    fn item(&mut self, wanted: impl Fn(&Item) -> bool) -> Option<&mut Item> {
        self.panel()?.items.iter_mut().find(|item| wanted(item))
    }

    fn write(&mut self, code: u8, value: u32) {
        let Some(monitor) = self.current.clone() else { return };
        self.shared.submit(Key::Set(code), Job::Set(monitor.clone(), code, value));
        if RGB.contains(&code) || code == TEMPERATURE {
            self.shared.submit(Key::Mode, Job::CheckMode(monitor));
        }
    }

    fn show_mode(&mut self, monitor: &Monitor, mode: u32) {
        if !self.is_current(monitor) {
            return;
        }
        let changed = mode != STANDARD || self.before_extreme.contains_key(&monitor.hardware_id);
        if let Some(Item::Mode { text, standard, .. }) = self.item(|i| matches!(i, Item::Mode { .. })) {
            *text = mode_text(monitor, mode);
            *standard = changed;
            self.changes.push(Change::Mode);
        }
    }

    fn change(&mut self, monitor: Monitor, steps: Vec<(u8, u32)>) {
        self.shared.submit(Key::Change, Job::Change(monitor, steps));
    }

    /// The user chose an entry in the colour mode box, which shows it at once.
    pub fn pick_mode(&mut self, index: usize) {
        let Some(monitor) = self.panel().map(|p| p.monitor.clone()) else { return };
        if let Some(Item::Mode { choices, names, text, .. }) = self.item(|i| matches!(i, Item::Mode { .. })) {
            if let Some(&mode) = choices.get(index) {
                text.clone_from(&names[index]);
                let step = mode_step(&monitor, mode);
                self.change(monitor, vec![step]);
            }
        }
    }

    fn extreme(&mut self, (brightness, level): (u32, u32)) {
        if self.item(|i| matches!(i, Item::Extremes)).is_none() {
            return;
        }
        let Some(panel) = self.panel() else { return };
        let (monitor, values) = (panel.monitor.clone(), panel.values.clone());
        let before = [BRIGHTNESS].into_iter().chain(RGB);
        self.before_extreme.entry(monitor.hardware_id.clone()).or_insert_with(|| {
            before.filter_map(|code| values.get(code).map(|(now, _)| (code, now))).collect()
        });
        let mut steps = vec![mode_step(&monitor, custom_mode(&monitor))];
        steps.extend(RGB.map(|code| (code, level)));
        steps.push((BRIGHTNESS, brightness));
        self.change(monitor, steps);
    }

    pub fn extra_dim(&mut self) {
        self.extreme(EXTRA_DIM);
    }

    pub fn boost(&mut self) {
        self.extreme(BOOST);
    }

    /// "Colours 50": colours only, brightness stays.
    pub fn neutral(&mut self) {
        if self.item(|i| matches!(i, Item::Extremes)).is_none() {
            return;
        }
        let Some(monitor) = self.panel().map(|p| p.monitor.clone()) else { return };
        let mut steps = vec![mode_step(&monitor, custom_mode(&monitor))];
        steps.extend(RGB.map(|code| (code, 50)));
        self.change(monitor, steps);
    }

    /// "Back to standard"; does nothing while the button is greyed out.
    pub fn back_to_standard(&mut self) {
        let enabled =
            matches!(self.item(|i| matches!(i, Item::Mode { .. })), Some(Item::Mode { standard: true, .. }));
        if !enabled {
            return;
        }
        let Some(monitor) = self.panel().map(|p| p.monitor.clone()) else { return };
        let mut steps = self.before_extreme.remove(&monitor.hardware_id).unwrap_or_default();
        // restoring Red/Green/Blue switches to custom, so the standard mode goes last
        steps.push((MODE, STANDARD));
        self.change(monitor, steps);
    }

    fn build(&mut self, monitor: Monitor, values: Values, note: String) {
        if !self.is_current(&monitor) {
            return;
        }
        if values.0.iter().all(|(_, reply)| reply.is_none()) {
            self.message("No answer. Turn on DDC/CI in the monitor's own menu, then Refresh.");
            return;
        }
        let mut items = Vec::new();
        for (code, label) in SLIDERS {
            if code == RGB[0] {
                if let Some((mode, _)) = values.get(MODE) {
                    self.add_mode(&mut items, &monitor, mode);
                }
            }
            add_slider(&mut items, &values, code, label);
        }
        let has_brightness = items.iter().any(|i| matches!(i, Item::Slider { code: BRIGHTNESS, .. }));
        if has_brightness {
            items.push(Item::Quick);
        }
        if values.get(MODE).is_some()
            && [BRIGHTNESS].into_iter().chain(RGB).all(|code| values.get(code).is_some())
        {
            items.push(Item::Extremes);
        }
        items.push(Item::More { open: self.show_more });
        if self.show_more {
            for (code, label) in MORE {
                add_slider(&mut items, &values, code, label);
            }
            if values.get(TEMPERATURE).is_some() {
                items.push(Item::Caption(TEMPERATURE_HINT));
            }
            if let Some((muted, _)) = values.get(MUTE) {
                items.push(Item::Mute { checked: muted == 1 });
            }
        }
        items.push(Item::Presets(self.presets(&monitor, note)));
        self.body = Body::Panel(Panel { monitor, values, items });
        self.changes.push(Change::Body);
    }

    fn add_mode(&self, items: &mut Vec<Item>, monitor: &Monitor, mode: u32) {
        let mut writes = mode_writes(monitor).to_vec();
        writes.sort_by_key(|(_, write)| *write);
        items.push(Item::Mode {
            choices: writes.iter().map(|(read, _)| *read).collect(),
            names: writes.iter().map(|(read, _)| mode_text(monitor, *read)).collect(),
            text: mode_text(monitor, mode),
            standard: mode != STANDARD || self.before_extreme.contains_key(&monitor.hardware_id),
        });
        items.push(Item::Caption(MODE_HINT));
    }

    /// The names saved for this monitor, or `None` if the file cannot be used.
    fn saved_names(&self, monitor: &Monitor) -> Option<Vec<Wstr>> {
        let all = presets::load(&self.store).ok()?;
        match all.get_str(&monitor.hardware_id) {
            None => Some(Vec::new()),
            Some(saved) => Some(saved.as_object()?.iter().map(|(name, _)| name.clone()).collect()),
        }
    }

    fn presets(&self, monitor: &Monitor, note: String) -> Presets {
        let Some(names) = self.saved_names(monitor) else {
            return Presets::Unreadable(format!("Could not read {}; fix or delete it.", presets::FILE_NAME));
        };
        let hint = if names.is_empty() {
            "Set things how you like, name it, save."
        } else {
            "Right-click a preset to delete it."
        };
        let note = if note.is_empty() { hint.into() } else { note };
        Presets::Saved { names, note }
    }

    pub fn toggle_more(&mut self) {
        let Some(panel) = self.panel() else { return };
        let (monitor, values) = (panel.monitor.clone(), panel.values.clone());
        self.show_more = !self.show_more;
        self.build(monitor, values, String::new());
    }

    /// The mute checkbox was clicked.
    pub fn mute(&mut self, mute: bool) {
        let Some(panel) = self.panel() else { return };
        let Some((_, max)) = panel.values.get(MUTE) else { return };
        let value = if mute { 1 } else { 2 };
        panel.values.set(MUTE, (value, max));
        let Some(Item::Mute { checked }) = self.item(|i| matches!(i, Item::Mute { .. })) else { return };
        *checked = mute;
        self.write(MUTE, value);
    }

    /// A slider was dragged to `new`.
    pub fn slider_moved(&mut self, wanted: u8, new: u32) {
        let Some(panel) = self.panel() else { return };
        let mut moved = None;
        for item in &mut panel.items {
            if let Item::Slider { code, value, max, .. } = item {
                if *code == wanted && *value != new {
                    *value = new;
                    moved = Some(*max);
                }
            }
        }
        if let Some(max) = moved {
            panel.values.set(wanted, (new, max));
            self.write(wanted, new);
        }
        self.changes.push(Change::Slider(wanted));
    }

    /// Moves a slider from code (a button or the mouse wheel), kept inside its range.
    fn set_slider(&mut self, wanted: u8, target: impl Fn(i64) -> i64) {
        let found = self.item(|i| matches!(i, Item::Slider { code, .. } if *code == wanted));
        if let Some(Item::Slider { value, max, .. }) = found {
            let new = target(i64::from(*value)).clamp(0, i64::from(*max)) as u32;
            self.slider_moved(wanted, new);
        }
    }

    pub fn wheel(&mut self, code: u8, up: bool) {
        self.set_slider(code, |last| last + if up { 5 } else { -5 });
    }

    /// Night / Indoor / Day / Max.
    pub fn quick(&mut self, index: usize) {
        if let Some(&(_, percent)) = QUICK.get(index) {
            self.set_slider(BRIGHTNESS, |_| i64::from(percent));
        }
    }

    fn note(&mut self, text: String) {
        if let Some(Item::Presets(Presets::Saved { note, .. })) = self.item(|i| matches!(i, Item::Presets(_)))
        {
            *note = text;
            self.changes.push(Change::Note);
        }
    }

    fn preset_name(&mut self, index: usize) -> Option<(Monitor, Wstr)> {
        let monitor = self.panel()?.monitor.clone();
        match self.item(|i| matches!(i, Item::Presets(_)))? {
            Item::Presets(Presets::Saved { names, .. }) => Some((monitor, names.get(index)?.clone())),
            _ => None,
        }
    }

    /// "Save current" (or Enter in the name box). Asks first before replacing a preset.
    pub fn save(&mut self, entry: &str) -> Option<Confirm> {
        let monitor = self.panel()?.monitor.clone();
        let name: String = entry.trim_matches(py_space).chars().take(18).collect();
        if name.is_empty() {
            self.note("Type a name first.".into());
            return None;
        }
        let key = wstr(&name);
        if self.saved_names(&monitor)?.contains(&key) {
            return Some(Confirm {
                title: "Replace preset",
                text: format!("Replace '{name}' with the current settings?"),
                action: Pending::Save(monitor, key),
            });
        }
        self.shared.submit(Key::Save, Job::Save(monitor, key));
        None
    }

    /// A preset button was right-clicked.
    pub fn delete(&mut self, index: usize) -> Option<Confirm> {
        let (monitor, name) = self.preset_name(index)?;
        Some(Confirm {
            title: "Delete preset",
            text: format!("Delete '{}'?", String::from_utf16_lossy(&name)),
            action: Pending::Delete(monitor, name),
        })
    }

    pub fn confirmed(&mut self, confirm: Confirm) {
        match confirm.action {
            Pending::Save(monitor, name) => self.shared.submit(Key::Save, Job::Save(monitor, name)),
            Pending::Delete(monitor, name) => self.delete_now(&monitor, &name),
        }
    }

    fn delete_now(&mut self, monitor: &Monitor, name: &[u16]) {
        let Ok(Json::Object(mut all)) = presets::load(&self.store) else { return };
        let id = wstr(&monitor.hardware_id);
        if let Some((_, Json::Object(saved))) = all.iter_mut().find(|(k, _)| *k == id) {
            saved.retain(|(k, _)| k != name);
        }
        if presets::save(&self.store, &Json::Object(all)).is_ok() {
            self.select(self.selected);
        }
    }

    fn saved(&mut self, monitor: Monitor, name: Wstr, current: Vec<(u8, Reply)>, values: Values) {
        let answered = |wanted: &u8| current.iter().any(|(c, r)| c == wanted && r.is_some());
        if !CORE.iter().all(answered) {
            self.build(monitor, values, "The monitor did not answer, so nothing was saved.".into());
            return;
        }
        let note = match self.store_preset(&monitor, &name, &current, values.get(MODE)) {
            Ok(()) => format!("Saved '{}'.", String::from_utf16_lossy(&name)),
            Err(presets::Unreadable) => format!("Could not write {}; nothing was saved.", presets::FILE_NAME),
        };
        self.build(monitor, values, note);
    }

    fn store_preset(
        &self,
        monitor: &Monitor,
        name: &[u16],
        current: &[(u8, Reply)],
        mode: Reply,
    ) -> Result<(), presets::Unreadable> {
        let Json::Object(mut all) = presets::load(&self.store)? else { return Err(presets::Unreadable) };
        let id = wstr(&monitor.hardware_id);
        if !all.iter().any(|(k, _)| *k == id) {
            all.push((id.clone(), Json::Object(Vec::new())));
        }
        let Some((_, Json::Object(saved))) = all.iter_mut().find(|(k, _)| *k == id) else {
            return Err(presets::Unreadable);
        };
        let values = current
            .iter()
            .filter_map(|(code, reply)| Some((wstr(&code.to_string()), Json::int((*reply)?.0))))
            .collect();
        let preset = Json::Object(vec![
            (wstr("values"), Json::Object(values)),
            (wstr("mode"), mode.map_or(Json::Null, |(mode, _)| Json::int(mode))),
        ]);
        insert(saved, name.to_vec(), preset);
        presets::save(&self.store, &Json::Object(all)).map_err(|_| presets::Unreadable)
    }

    /// A preset button was clicked.
    pub fn apply(&mut self, index: usize) {
        let Some((monitor, name)) = self.preset_name(index) else { return };
        let Ok(all) = presets::load(&self.store) else { return };
        let Some(preset) = all.get_str(&monitor.hardware_id).and_then(|saved| saved.get(&name)) else {
            return;
        };
        let name = String::from_utf16_lossy(&name);
        self.note(format!("Applying '{name}'..."));
        self.shared.submit(Key::Apply, Job::Apply(monitor, name, preset.clone()));
    }

    // --- tray -------------------------------------------------------------

    pub fn show_panel(&mut self) {
        self.close_flyout();
        self.changes.push(Change::ShowPanel);
        // the tray popup may have changed the brightness meanwhile
        if !self.shared.monitors().is_empty() {
            self.select(self.selected);
        }
    }

    pub fn close_flyout(&mut self) {
        if self.flyout.take().is_some() {
            self.flyout_closed = Some(self.shared.ddc.now_ms());
            self.changes.push(Change::FlyoutClose);
        }
    }

    pub fn toggle_flyout(&mut self) {
        if self.flyout.is_some() {
            self.close_flyout();
            return;
        }
        let now = self.shared.ddc.now_ms();
        if self.flyout_closed.is_some_and(|closed| now - closed < 400) {
            return; // this click is what just closed it
        }
        self.flyouts += 1;
        self.flyout = Some(Flyout { id: self.flyouts, rows: None });
        self.shared.submit(Key::Flyout, Job::Flyout(self.flyouts));
    }

    fn fill_flyout(&mut self, id: u64, readings: Vec<(Monitor, Reply)>) {
        let Some(flyout) = self.flyout.as_mut().filter(|f| f.id == id) else { return };
        let rows = readings.into_iter().map(|(monitor, reply)| {
            let name = display_name(&monitor.hardware_id).to_string();
            match reply {
                None => FlyoutRow::NoAnswer(format!("{name}: no answer")),
                Some((value, max)) => FlyoutRow::Slider { monitor, name, value: value.min(max), max },
            }
        });
        flyout.rows = Some(rows.collect());
        self.changes.push(Change::FlyoutFill);
    }

    /// The popup slider on `row` was dragged to `raw`. Returns whether it moved.
    pub fn flyout_set(&mut self, row: usize, raw: f64) -> bool {
        let Some(rows) = self.flyout.as_mut().and_then(|f| f.rows.as_mut()) else { return false };
        let Some(FlyoutRow::Slider { monitor, value, max, .. }) = rows.get_mut(row) else {
            return false;
        };
        let new = raw.round_ties_even().clamp(0.0, f64::from(*max)) as u32;
        if new == *value {
            return false;
        }
        *value = new;
        let key = Key::FlyoutSet(monitor.hardware_id.clone());
        self.shared.submit(key, Job::FlyoutSet(monitor.clone(), new));
        true
    }

    pub fn flyout_wheel(&mut self, row: usize, up: bool) -> bool {
        let rows = self.flyout.as_ref().and_then(|f| f.rows.as_ref());
        match rows.and_then(|rows| rows.get(row)) {
            Some(FlyoutRow::Slider { value, .. }) => {
                let target = f64::from(*value) + if up { 5.0 } else { -5.0 };
                self.flyout_set(row, target)
            }
            _ => false,
        }
    }
}

fn mode_text(monitor: &Monitor, mode: u32) -> String {
    if mode == custom_mode(monitor) {
        "Custom".into()
    } else if mode == STANDARD {
        "Standard".into()
    } else if let Some((_, write)) = mode_writes(monitor).iter().find(|(read, _)| *read == mode) {
        format!("Mode {write}")
    } else {
        format!("Other ({mode})")
    }
}

fn add_slider(items: &mut Vec<Item>, values: &Values, code: u8, label: &'static str) {
    if let Some((value, max)) = values.get(code).filter(|(_, max)| *max != 0) {
        items.push(Item::Slider { code, label, value, max });
    }
}
