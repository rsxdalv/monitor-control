//! The native Windows shell around [`crate::app::App`].

pub mod ddc;
mod flyout;
pub mod tray;
mod ui;

pub use ui::Ui;

/// A null-terminated UTF-16 string.
pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
