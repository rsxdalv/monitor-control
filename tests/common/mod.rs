//! The same fake monitors as `tests/reference/generate.py`, behind the [`Ddc`] trait.
#![allow(dead_code)] // each test binary uses its own part

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use monitor_control::ddc::Ddc;
use serde_json::Value;

struct FakeMonitor {
    device_id: String,
    connected: bool,
    codes: HashMap<u8, (u32, u32)>,
    mode_reads: HashMap<u32, u32>,
    rgb_mode: Option<u32>,
    temperature_mode: Option<u32>,
    fail_get: HashMap<u8, i64>,
    fail_set: HashMap<u8, i64>,
    ignore: Vec<u8>,
}

struct State {
    monitors: Vec<FakeMonitor>,
    handles: HashMap<isize, usize>,
    next_handle: isize,
    trace: Vec<String>,
    clock: u64,
}

pub struct World(Mutex<State>);

fn number(value: &Value) -> u32 {
    value.as_u64().unwrap() as u32
}

impl World {
    pub fn new(monitors: &Value) -> World {
        let monitors = monitors
            .as_array()
            .unwrap()
            .iter()
            .map(|m| FakeMonitor {
                device_id: m["device_id"].as_str().unwrap().into(),
                connected: m["connected"].as_bool().unwrap(),
                codes: m["codes"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(code, r)| (code.parse().unwrap(), (number(&r[0]), number(&r[1]))))
                    .collect(),
                mode_reads: m["mode_reads"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(written, read)| (written.parse().unwrap(), number(read)))
                    .collect(),
                rgb_mode: m["rgb_mode"].as_u64().map(|v| v as u32),
                temperature_mode: m["temperature_mode"].as_u64().map(|v| v as u32),
                fail_get: HashMap::new(),
                fail_set: HashMap::new(),
                ignore: Vec::new(),
            })
            .collect();
        World(Mutex::new(State {
            monitors,
            handles: HashMap::new(),
            next_handle: 100,
            trace: Vec::new(),
            clock: 1_000_000,
        }))
    }

    pub fn log(&self, line: String) {
        self.0.lock().unwrap().trace.push(line);
    }

    pub fn trace(&self) -> String {
        self.0.lock().unwrap().trace.join("\n") + "\n"
    }

    pub fn wait(&self, ms: u64) {
        self.0.lock().unwrap().clock += ms;
    }

    /// The `["fake", ...]` actions, apart from the two that write the preset file.
    pub fn fake(&self, args: &[Value]) {
        let mut state = self.0.lock().unwrap();
        let what = args[0].as_str().unwrap();
        if what == "stale" {
            state.handles.clear();
            return;
        }
        let monitor = &mut state.monitors[args[1].as_u64().unwrap() as usize];
        if what == "connected" {
            monitor.connected = args[2].as_bool().unwrap();
            return;
        }
        let code = number(&args[2]) as u8;
        match what {
            "fail_get" => {
                monitor.fail_get.insert(code, args[3].as_i64().unwrap());
            }
            "fail_set" => {
                monitor.fail_set.insert(code, args[3].as_i64().unwrap());
            }
            "ignore" if args[3].as_bool().unwrap() => monitor.ignore.push(code),
            "ignore" => {
                if let Some(at) = monitor.ignore.iter().position(|&c| c == code) {
                    monitor.ignore.remove(at);
                }
            }
            "value" => monitor.codes.get_mut(&code).unwrap().0 = number(&args[3]),
            other => panic!("unknown fake action {other}"),
        }
    }
}

impl State {
    /// The monitor behind a handle, unless this call is set to fail.
    fn reach(&mut self, handle: isize, code: u8, setting: bool) -> Option<&mut FakeMonitor> {
        let monitor = &mut self.monitors[*self.handles.get(&handle)?];
        if !monitor.connected {
            return None;
        }
        let failures = if setting { &mut monitor.fail_set } else { &mut monitor.fail_get };
        if let Some(left) = failures.get_mut(&code).filter(|left| **left != 0) {
            if *left > 0 {
                *left -= 1;
            }
            return None;
        }
        Some(monitor)
    }
}

impl Ddc for World {
    fn enumerate(&self) -> Vec<(isize, String)> {
        let mut state = self.0.lock().unwrap();
        state.trace.push("enumerate".into());
        let mut found = Vec::new();
        for index in 0..state.monitors.len() {
            if !state.monitors[index].connected {
                continue;
            }
            let handle = state.next_handle;
            state.next_handle += 1;
            state.handles.insert(handle, index);
            found.push((handle, state.monitors[index].device_id.clone()));
        }
        found
    }

    fn get_vcp(&self, handle: isize, code: u8) -> Option<(u32, u32)> {
        let mut state = self.0.lock().unwrap();
        state.trace.push(format!("get {handle} {code:02X}"));
        state.reach(handle, code, false)?.codes.get(&code).copied()
    }

    fn set_vcp(&self, handle: isize, code: u8, mut value: u32) -> bool {
        let mut state = self.0.lock().unwrap();
        state.trace.push(format!("set {handle} {code:02X} {value}"));
        let Some(monitor) = state.reach(handle, code, true) else { return false };
        if monitor.ignore.contains(&code) || !monitor.codes.contains_key(&code) {
            return true;
        }
        if code == 0x14 {
            value = monitor.mode_reads.get(&value).copied().unwrap_or(value);
        }
        monitor.codes.get_mut(&code).unwrap().0 = value;
        let forced = match code {
            0x16 | 0x18 | 0x1A => monitor.rgb_mode,
            0x0C => monitor.temperature_mode,
            _ => None,
        };
        if let (Some(forced), Some(mode)) = (forced, monitor.codes.get_mut(&0x14)) {
            mode.0 = forced;
        }
        true
    }

    fn destroy(&self, handle: isize) {
        let mut state = self.0.lock().unwrap();
        state.trace.push(format!("destroy {handle}"));
        state.handles.remove(&handle);
    }

    fn sleep_ms(&self, ms: u64) {
        let mut state = self.0.lock().unwrap();
        state.trace.push(format!("sleep {ms}"));
        state.clock += ms;
    }

    fn now_ms(&self) -> u64 {
        self.0.lock().unwrap().clock
    }
}

/// An empty folder for one scenario's preset file.
pub fn scratch(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("monitor-control-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}
