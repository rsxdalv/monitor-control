//! Monitor Control: a small DDC/CI panel with a brightness popup in the tray.
//!
//! Everything that decides which monitor calls are made and what goes in the preset file is
//! platform independent ([`app`], [`presets`], [`pyjson`]); [`win`] is the native Windows shell.

pub mod app;
pub mod ddc;
pub mod draw;
pub mod presets;
pub mod pyjson;

#[cfg(windows)]
pub mod win;
