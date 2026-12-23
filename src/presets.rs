//! `~/.monitor_control_presets.json`: {hardware_id: {name: {"values": {code: value}, "mode": n}}}

use std::{fs, io, path::Path, path::PathBuf};

use crate::pyjson::{self, Json};

pub const FILE_NAME: &str = ".monitor_control_presets.json";

/// The same folder Python's `pathlib.Path.home()` picks on Windows.
pub fn store_path(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let home = match env("USERPROFILE") {
        Some(profile) => PathBuf::from(profile),
        None => {
            let mut home = env("HOMEDRIVE").unwrap_or_default();
            home.push(env("HOMEPATH")?);
            PathBuf::from(home)
        }
    };
    Some(home.join(FILE_NAME))
}

/// The file is there but is not a set of presets that can be used.
#[derive(Debug)]
pub struct Unreadable;

/// A missing file is an empty set of presets; a damaged one is an error.
pub fn load(store: &Path) -> Result<Json, Unreadable> {
    let bytes = match fs::read(store) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Json::Object(Vec::new())),
        Err(_) => return Err(Unreadable),
    };
    let text = String::from_utf8(bytes).map_err(|_| Unreadable)?;
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    match pyjson::loads(&text) {
        Ok(presets @ Json::Object(_)) => Ok(presets),
        _ => Err(Unreadable),
    }
}

/// Written beside the store and renamed over it, so a crash cannot leave half a file.
pub fn save(store: &Path, presets: &Json) -> io::Result<()> {
    let partial = store.with_extension("tmp");
    // Python writes in text mode on Windows, so the line ends are CR LF.
    fs::write(&partial, pyjson::dumps(presets).replace('\n', "\r\n"))?;
    fs::rename(&partial, store)
}
