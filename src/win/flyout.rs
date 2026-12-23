//! The Windows 11 style brightness popup (`flyout.py`), painted by hand.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::ui::{attach, attached, create, register, Ui};
use super::wide;
use crate::app::{App, FlyoutRow};
use crate::draw;

const CLASS: &str = "MonitorControlFlyout";
/// The brightness glyph in Windows' icon fonts.
const BRIGHTNESS: &str = "\u{e706}";
const WM_MOUSELEAVE: u32 = 0x02A3;

pub(crate) struct Window {
    hwnd: HWND,
    text_font: HFONT,
    icon_font: HFONT,
    hover: Option<usize>,
    drag: Option<usize>,
}

impl Window {
    pub(crate) fn handle(&self) -> HWND {
        self.hwnd
    }
}

/// Where one monitor's label and slider sit, in client pixels.
struct Row {
    label: RECT,
    slider: Option<RECT>,
}

struct Layout {
    rows: Vec<Row>,
    width: i32,
    height: i32,
}

fn px(ui: &Ui, at_96_dpi: f64) -> i32 {
    (at_96_dpi * ui.scale()).round_ties_even() as i32
}

fn font(ui: &Ui, face: &str, points: f64) -> HFONT {
    let mut info: LOGFONTW = unsafe { std::mem::zeroed() };
    info.lfHeight = -px(ui, points * 96.0 / 72.0);
    info.lfWeight = FW_NORMAL as i32;
    info.lfCharSet = DEFAULT_CHARSET;
    info.lfQuality = CLEARTYPE_QUALITY;
    let name = wide(face);
    info.lfFaceName[..name.len()].copy_from_slice(&name);
    unsafe { CreateFontIndirectW(&info) }
}

unsafe extern "system" fn any_family(
    _: *const LOGFONTW,
    _: *const TEXTMETRICW,
    _: u32,
    found: LPARAM,
) -> i32 {
    *(found as *mut bool) = true;
    0
}

fn installed(face: &str) -> bool {
    let mut info: LOGFONTW = unsafe { std::mem::zeroed() };
    info.lfCharSet = DEFAULT_CHARSET;
    let name = wide(face);
    info.lfFaceName[..name.len()].copy_from_slice(&name);
    let mut found = false;
    unsafe {
        let dc = GetDC(null_mut());
        EnumFontFamiliesExW(dc, &info, Some(any_family), &raw mut found as LPARAM, 0);
        ReleaseDC(null_mut(), dc);
    }
    found
}

fn rows(ui: &Ui) -> Option<Vec<FlyoutRow>> {
    let app = ui.app.try_borrow().ok()?;
    app.flyout.as_ref()?.rows.clone()
}

fn layout(ui: &Ui, window: HWND, text_font: HFONT, rows: &[FlyoutRow]) -> Layout {
    let (pad_x, pad_y) = (px(ui, 16.0), px(ui, 12.0));
    let measure = |text: &str| unsafe {
        let units: Vec<u16> = text.encode_utf16().collect();
        let dc = GetDC(window);
        let old = SelectObject(dc, text_font);
        let mut size = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
        SelectObject(dc, old);
        ReleaseDC(window, dc);
        size
    };
    let line = measure("0").cy + px(ui, 4.0);
    let mut content = 0;
    let mut y = pad_y;
    let mut placed = Vec::new();
    for row in rows {
        let (text, is_slider) = match row {
            FlyoutRow::NoAnswer(text) => (text, false),
            FlyoutRow::Slider { name, .. } => (name, true),
        };
        let width = measure(text).cx;
        content = content.max(width);
        if is_slider {
            y += px(ui, 4.0);
        }
        let label = RECT { left: pad_x, top: y, right: pad_x + width, bottom: y + line };
        y += line;
        let slider = is_slider.then(|| {
            y += px(ui, 2.0);
            let canvas = RECT { left: pad_x, top: y, right: pad_x + px(ui, 328.0), bottom: y + px(ui, 32.0) };
            content = content.max(px(ui, 328.0));
            y = canvas.bottom + px(ui, 6.0);
            canvas
        });
        placed.push(Row { label, slider });
    }
    if rows.is_empty() {
        // Tk gives an empty window this size
        return Layout { rows: placed, width: px(ui, 200.0), height: px(ui, 200.0) };
    }
    Layout { rows: placed, width: content + 2 * pad_x, height: y + pad_y }
}

/// Creates the popup above the pointer, once the monitors have answered.
pub(super) fn show(ui: &Ui) {
    let Some(rows) = rows(ui) else { return };
    close(ui);
    register(CLASS, Some(proc), 0);
    let hwnd = create(CLASS, "", WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_TOPMOST);
    let icon_face = if installed("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
    let window = Window {
        hwnd,
        text_font: font(ui, "Segoe UI", 9.0),
        icon_font: font(ui, icon_face, 12.0),
        hover: None,
        drag: None,
    };
    let size = layout(ui, hwnd, window.text_font, &rows);
    *ui.flyout.borrow_mut() = Some(window);
    attach(hwnd, ui);
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info);
        let work = info.rcWork;
        let x = work.left.max((point.x - size.width / 2).min(work.right - size.width - 12));
        let y = work.bottom - size.height - 12;
        // ask Windows 11 for rounded corners and a thin border; older Windows ignores it
        let border = u32::from_le_bytes([draw::EDGE[0], draw::EDGE[1], draw::EDGE[2], 0]);
        for (attribute, value) in [(33u32, 2u32), (34, border)] {
            DwmSetWindowAttribute(hwnd, attribute as _, (&raw const value).cast(), 4);
        }
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, size.width, size.height, SWP_SHOWWINDOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
}

pub(super) fn close(ui: &Ui) {
    let window = ui.flyout.borrow_mut().take();
    if let Some(window) = window {
        attach(window.hwnd, null());
        unsafe {
            DestroyWindow(window.hwnd);
            DeleteObject(window.text_font);
            DeleteObject(window.icon_font);
        }
    }
}

/// A top-down 32 bit picture that both GDI and plain code can draw on.
struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
}

fn packed(colour: [u8; 3]) -> u32 {
    u32::from_be_bytes([0, colour[0], colour[1], colour[2]])
}

impl Canvas<'_> {
    fn blend(&mut self, x: i32, y: i32, colour: [u8; 3], cover: f64) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || cover <= 0.0 {
            return;
        }
        let pixel = &mut self.pixels[(y * self.width + x) as usize];
        let old = pixel.to_be_bytes();
        let cover = cover.min(1.0);
        let mix =
            |i: usize| (f64::from(colour[i]) * cover + f64::from(old[i + 1]) * (1.0 - cover)).round() as u8;
        *pixel = packed([mix(0), mix(1), mix(2)]);
    }

    /// A horizontal line with round ends, smoothed.
    fn line(&mut self, from: f64, to: f64, y: f64, thickness: f64, colour: [u8; 3]) {
        let radius = thickness / 2.0;
        for py in (y - radius - 1.0) as i32..=(y + radius + 1.0) as i32 {
            for px in (from - radius - 1.0) as i32..=(to + radius + 1.0) as i32 {
                let (cx, cy) = (f64::from(px) + 0.5, f64::from(py) + 0.5);
                let distance = (cx - cx.clamp(from, to)).hypot(cy - y);
                self.blend(px, py, colour, radius + 0.5 - distance);
            }
        }
    }
}

fn paint(ui: &Ui, window: HWND, target: HDC) {
    let Some((text_font, icon_font, hover, drag)) =
        ui.flyout.borrow().as_ref().map(|w| (w.text_font, w.icon_font, w.hover, w.drag))
    else {
        return;
    };
    let rows = rows(ui).unwrap_or_default();
    let size = layout(ui, window, text_font, &rows);
    let k = ui.scale();
    unsafe {
        let memory = CreateCompatibleDC(target);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = size.width;
        info.bmiHeader.biHeight = -size.height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(memory, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(memory);
            return;
        }
        let old_bitmap = SelectObject(memory, bitmap);
        let length = (size.width * size.height) as usize;
        let mut canvas = Canvas {
            pixels: std::slice::from_raw_parts_mut(bits.cast::<u32>(), length),
            width: size.width,
            height: size.height,
        };
        canvas.pixels.fill(packed(draw::BG));

        let knob_size = px(ui, 22.0);
        for (i, (row, place)) in rows.iter().zip(&size.rows).enumerate() {
            let (FlyoutRow::Slider { value, max, .. }, Some(area)) = (row, place.slider) else { continue };
            let left = f64::from(area.left) + 34.0 * k;
            let right = f64::from(area.left) + (328.0 - 40.0) * k;
            let middle = f64::from(area.top) + 16.0 * k;
            let x = left + (right - left) * f64::from(*value) / f64::from((*max).max(1));
            canvas.line(left, right, middle, 4.0 * k, draw::TRACK);
            canvas.line(left, x, middle, 4.0 * k, draw::ACCENT);
            let large = hover == Some(i) || drag == Some(i);
            let knob = draw::knob(knob_size as u32, if large { 7.0 * k } else { 5.5 * k });
            let origin_x = (x - f64::from(knob_size) / 2.0).round() as i32;
            let origin_y = (middle - f64::from(knob_size) / 2.0).round() as i32;
            for (at, colour) in knob.iter().enumerate() {
                let (dx, dy) = (at as i32 % knob_size, at as i32 / knob_size);
                canvas.blend(origin_x + dx, origin_y + dy, *colour, 1.0);
            }
        }

        SetBkMode(memory, TRANSPARENT as i32);
        SetTextColor(memory, packed_bgr(draw::TEXT));
        let text = |text: &str, font: HFONT, mut rect: RECT, align: u32| {
            SelectObject(memory, font);
            let units: Vec<u16> = text.encode_utf16().collect();
            let flags = align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_NOCLIP;
            DrawTextW(memory, units.as_ptr(), units.len() as i32, &mut rect, flags);
        };
        let previous_font = SelectObject(memory, text_font);
        for (row, place) in rows.iter().zip(&size.rows) {
            match row {
                FlyoutRow::NoAnswer(line) => text(line, text_font, place.label, DT_LEFT),
                FlyoutRow::Slider { name, value, .. } => {
                    text(name, text_font, place.label, DT_LEFT);
                    let Some(area) = place.slider else { continue };
                    let centre = area.left + px(ui, 10.0);
                    let icon = RECT { left: centre - px(ui, 12.0), right: centre + px(ui, 12.0), ..area };
                    text(BRIGHTNESS, icon_font, icon, DT_CENTER);
                    let number =
                        RECT { left: area.right - px(ui, 40.0), right: area.right - px(ui, 2.0), ..area };
                    text(&value.to_string(), text_font, number, DT_RIGHT);
                }
            }
        }
        SelectObject(memory, previous_font);
        BitBlt(target, 0, 0, size.width, size.height, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old_bitmap);
        DeleteObject(bitmap);
        DeleteDC(memory);
    }
}

fn packed_bgr(colour: [u8; 3]) -> u32 {
    u32::from_le_bytes([colour[0], colour[1], colour[2], 0])
}

fn inside(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

pub(super) fn slider_origin(ui: &Ui, row: usize) -> Option<(i32, i32)> {
    let window = ui.flyout.borrow().as_ref()?.hwnd;
    let font = ui.flyout.borrow().as_ref()?.text_font;
    let size = layout(ui, window, font, &rows(ui)?);
    size.rows.get(row)?.slider.map(|area| (area.left, area.top))
}

/// The row whose slider (or, with `labels`, label) is at this point.
fn row_at(ui: &Ui, window: HWND, x: i32, y: i32, labels: bool) -> Option<usize> {
    let font = ui.flyout.borrow().as_ref()?.text_font;
    let size = layout(ui, window, font, &rows(ui)?);
    size.rows.iter().position(|row| {
        row.slider.is_some_and(|area| inside(&area, x, y) || labels && inside(&row.label, x, y))
    })
}

fn redraw(window: HWND) {
    unsafe {
        InvalidateRect(window, null(), 0);
    }
}

fn drag_to(ui: &Ui, window: HWND, row: usize, x: i32) {
    let Some(font) = ui.flyout.borrow().as_ref().map(|w| w.text_font) else { return };
    let Some(rows) = rows(ui) else { return };
    let size = layout(ui, window, font, &rows);
    let (Some(FlyoutRow::Slider { max, .. }), Some(area)) =
        (rows.get(row), size.rows.get(row).and_then(|r| r.slider))
    else {
        return;
    };
    let k = ui.scale();
    let (left, right) = (34.0 * k, (328.0 - 40.0) * k);
    let raw = (f64::from(x - area.left) - left) / (right - left) * f64::from(*max);
    let mut moved = false;
    ui.act(|app| moved = app.flyout_set(row, raw));
    if moved {
        redraw(window);
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    (i32::from(lparam as u16 as i16), i32::from((lparam >> 16) as u16 as i16))
}

fn update(ui: &Ui, change: impl FnOnce(&mut Window)) {
    if let Some(window) = ui.flyout.borrow_mut().as_mut() {
        change(window);
    }
}

unsafe extern "system" fn proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(ui) = attached(window) else { return DefWindowProcW(window, message, wparam, lparam) };
    match message {
        WM_PAINT => {
            let mut info: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(window, &mut info);
            paint(ui, window, dc);
            EndPaint(window, &info);
            return 0;
        }
        WM_PRINTCLIENT => {
            paint(ui, window, wparam as HDC);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            if let Some(row) = row_at(ui, window, x, y, false) {
                SetCapture(window);
                update(ui, |w| w.drag = Some(row));
                drag_to(ui, window, row, x);
                redraw(window);
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let drag = ui.flyout.borrow().as_ref().and_then(|w| w.drag);
            if let Some(row) = drag {
                drag_to(ui, window, row, x);
            } else {
                let hover = row_at(ui, window, x, y, false);
                let mut changed = false;
                update(ui, |w| {
                    changed = w.hover != hover;
                    w.hover = hover;
                });
                if changed {
                    redraw(window);
                }
                TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                });
            }
            return 0;
        }
        WM_LBUTTONUP => {
            update(ui, |w| w.drag = None);
            ReleaseCapture();
            redraw(window);
            return 0;
        }
        WM_MOUSELEAVE => {
            update(ui, |w| w.hover = None);
            redraw(window);
            return 0;
        }
        WM_MOUSEWHEEL => {
            let (x, y) = point(lparam);
            let mut at = POINT { x, y };
            ScreenToClient(window, &mut at);
            if let Some(row) = row_at(ui, window, at.x, at.y, true) {
                let up = (wparam >> 16) as u16 as i16 > 0;
                let mut moved = false;
                ui.act(|app| moved = app.flyout_wheel(row, up));
                if moved {
                    redraw(window);
                }
            }
            return 0;
        }
        WM_SETCURSOR => {
            let mut at = POINT { x: 0, y: 0 };
            GetCursorPos(&mut at);
            ScreenToClient(window, &mut at);
            if row_at(ui, window, at.x, at.y, false).is_some() {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
        }
        WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
            ui.act(App::close_flyout);
            return 0;
        }
        // close once another program takes over
        WM_ACTIVATEAPP if wparam == 0 => {
            ui.act(App::close_flyout);
        }
        _ => {}
    }
    DefWindowProcW(window, message, wparam, lparam)
}
