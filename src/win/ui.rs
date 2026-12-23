//! The main panel: plain Win32 controls, laid out the way the Tk grid did it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, DrawTextW, GetDC, GetDeviceCaps, GetMonitorInfoW, GetSysColor,
    GetSysColorBrush, GetTextExtentPoint32W, MonitorFromWindow, RedrawWindow, ReleaseDC, SelectObject,
    SetBkColor, SetTextColor, COLOR_BTNFACE, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, HFONT, LOGPIXELSX,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, BST_CHECKED, BST_UNCHECKED, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES,
    INITCOMMONCONTROLSEX, TBM_SETLINESIZE, TBM_SETPAGESIZE, TBM_SETPOS, TBM_SETRANGEMAX, TBM_SETRANGEMIN,
    TBS_BOTH, TBS_HORZ, TBS_NOTICKS, TB_ENDTRACK, TB_THUMBPOSITION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus, VK_RETURN};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{flyout, tray, wide};
use crate::app::{slider_text, App, Body, Change, Item, Presets, QUICK};
use crate::ddc::Ddc;

const CLASS: &str = "MonitorControlPanel";
const TITLE: &str = "Monitor Control";

// Not in windows-sys.
const SS_RIGHT: u32 = 0x2;
const SS_NOPREFIX: u32 = 0x80;
const TBM_GETPOS: u32 = WM_USER;

const WM_APP_RESULTS: u32 = WM_APP + 11;
const WM_APP_SYNC: u32 = WM_APP + 12;
const WM_APP_DELETE: u32 = WM_APP + 13;

pub(super) const ID_PICKER: i32 = 100;
const ID_REFRESH: i32 = 101;
const ID_ONTOP: i32 = 102;
const ID_STATIC: i32 = 200;
const ID_GREY: i32 = 201;
const ID_MODE: i32 = 300;
const ID_STANDARD: i32 = 301;
const ID_QUICK: i32 = 310;
const ID_DIM: i32 = 320;
const ID_NEUTRAL: i32 = 321;
const ID_BOOST: i32 = 322;
const ID_MORE: i32 = 330;
const ID_MUTE: i32 = 340;
const ID_ENTRY: i32 = 350;
const ID_SAVE: i32 = 351;
const ID_NOTE: i32 = 352;
const ID_PRESET: i32 = 1000;
const ID_SLIDER: i32 = 5000;
const ID_VALUE: i32 = 5300;

type Confirmer = Box<dyn Fn(HWND, &str, &str) -> bool>;

/// Where a control sits, for the two whose size follows the note's text.
#[derive(Clone, Copy)]
struct Place {
    window: HWND,
    x: i32,
    y: i32,
    w: i32,
}

#[derive(Default)]
struct State {
    body: Vec<HWND>,
    /// The note under the presets and the frame around them.
    note: Option<(Place, Place)>,
    client_width: i32,
    /// A colour mode that is shown but is not one of the choices.
    mode_extra: Option<String>,
    mode_choices: usize,
}

pub struct Ui {
    pub app: RefCell<App>,
    state: RefCell<State>,
    main: HWND,
    tray: HWND,
    picker: Cell<HWND>,
    ontop: Cell<HWND>,
    pub(super) flyout: RefCell<Option<flyout::Window>>,
    font: HFONT,
    scale: f64,
    icon: HICON,
    taskbar_created: u32,
    confirm: Confirmer,
}

fn message_box(owner: HWND, title: &str, text: &str) -> bool {
    let owner = if unsafe { IsWindowVisible(owner) } != 0 { owner } else { null_mut() };
    let style = MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND;
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide(title).as_ptr(), style) == IDYES }
}

pub(super) fn window_text(window: HWND) -> String {
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(window) as usize + 1];
        let length = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..length as usize])
    }
}

fn send(window: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(window, message, wparam, lparam) }
}

/// Button text treats `&` as a mnemonic mark.
fn literal(text: &str) -> String {
    text.replace('&', "&&")
}

pub(super) fn register(class: &str, proc: WNDPROC, background: isize) {
    let name = wide(class);
    let mut info: WNDCLASSW = unsafe { std::mem::zeroed() };
    info.lpfnWndProc = proc;
    info.lpszClassName = name.as_ptr();
    info.hbrBackground = background as _;
    unsafe {
        info.hInstance = GetModuleHandleW(null());
        info.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        // fails harmlessly when the class is already there
        RegisterClassW(&info);
    }
}

pub(super) fn create(class: &str, title: &str, style: u32, ex_style: u32) -> HWND {
    unsafe {
        CreateWindowExW(
            ex_style,
            wide(class).as_ptr(),
            wide(title).as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    }
}

/// Stores `ui` where the window procedure can find it.
pub(super) fn attach(window: HWND, ui: *const Ui) {
    unsafe {
        SetWindowLongPtrW(window, GWLP_USERDATA, ui as isize);
    }
}

pub(super) unsafe fn attached<'a>(window: HWND) -> Option<&'a Ui> {
    (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Ui).as_ref()
}

fn message_font() -> HFONT {
    unsafe {
        let mut metrics: NONCLIENTMETRICSW = std::mem::zeroed();
        metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, metrics.cbSize, (&raw mut metrics).cast(), 0);
        CreateFontIndirectW(&metrics.lfMessageFont)
    }
}

fn display_scale() -> f64 {
    unsafe {
        let dc = GetDC(null_mut());
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32);
        ReleaseDC(null_mut(), dc);
        f64::from(dpi.max(96)) / 96.0
    }
}

impl Ui {
    /// Creates the (hidden) panel and the tray icon. The worker thread is the caller's to start,
    /// see [`Ui::start_worker`]. `confirm` replaces the yes/no dialog in tests.
    pub fn new(ddc: Arc<dyn Ddc>, store: PathBuf, confirm: Option<Confirmer>) -> Box<Ui> {
        unsafe {
            InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
            });
        }
        register(CLASS, Some(main_proc), COLOR_BTNFACE as isize + 1);
        register(tray::CLASS_NAME, Some(tray_proc), 0);
        // No WS_CLIPCHILDREN: a group box paints no interior, so the window has to erase it, or
        // whatever was there before the panel was rebuilt stays visible.
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let main = create(CLASS, TITLE, style, 0);
        let tray_window = create(tray::CLASS_NAME, tray::CLASS_NAME, WS_OVERLAPPED, 0);
        let ui = Box::new(Ui {
            app: RefCell::new(App::new(ddc, store)),
            state: RefCell::new(State::default()),
            main,
            tray: tray_window,
            picker: Cell::new(null_mut()),
            ontop: Cell::new(null_mut()),
            flyout: RefCell::new(None),
            font: message_font(),
            scale: display_scale(),
            icon: tray::sun_icon(32),
            taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
            confirm: confirm.unwrap_or_else(|| Box::new(message_box)),
        });
        attach(ui.main, &*ui);
        attach(ui.tray, &*ui);
        send(ui.main, WM_SETICON, ICON_SMALL as usize, ui.icon as isize);
        send(ui.main, WM_SETICON, ICON_BIG as usize, ui.icon as isize);
        ui.create_top_row();
        ui.sync();
        tray::add(ui.tray, ui.icon);
        ui
    }

    pub fn start_worker(&self) {
        let shared = self.app.borrow().shared.clone();
        let main = self.main as isize;
        std::thread::spawn(move || {
            shared.work_forever(|| unsafe {
                PostMessageW(main as HWND, WM_APP_RESULTS, 0, 0);
            })
        });
    }

    pub fn main_window(&self) -> HWND {
        self.main
    }

    pub fn tray_window(&self) -> HWND {
        self.tray
    }

    pub fn flyout_window(&self) -> Option<HWND> {
        self.flyout.borrow().as_ref().map(flyout::Window::handle)
    }

    /// Where the popup slider on `row` is, as (left, top) in the popup's client pixels.
    pub fn flyout_slider_origin(&self, row: usize) -> Option<(i32, i32)> {
        flyout::slider_origin(self, row)
    }

    /// Pixels per 96 DPI pixel.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// The controls under the top row, in the order they were made.
    pub fn body_controls(&self) -> Vec<HWND> {
        self.state.borrow().body.clone()
    }

    pub fn show(&self) {
        unsafe {
            let command = if IsIconic(self.main) != 0 { SW_RESTORE } else { SW_SHOWNORMAL };
            ShowWindow(self.main, command);
            SetForegroundWindow(self.main);
        }
    }

    pub fn run(&self) {
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                self.dispatch(&mut message);
            }
        }
    }

    /// Handles whatever is already queued, then returns.
    pub fn pump_messages(&self) {
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                self.dispatch(&mut message);
            }
        }
    }

    unsafe fn dispatch(&self, message: &mut MSG) {
        if message.message == WM_KEYDOWN
            && message.wParam == VK_RETURN as usize
            && GetDlgCtrlID(message.hwnd) == ID_ENTRY
        {
            self.save();
            return;
        }
        if message.message == WM_MOUSEWHEEL {
            // the wheel goes to what is under the pointer, not to what has the focus
            let target = WindowFromPoint(message.pt);
            let ours = !target.is_null() && attached_to(GetAncestor(target, GA_ROOT), self);
            if ours {
                message.hwnd = target;
            }
        }
        if IsDialogMessageW(self.main, message) == 0 {
            TranslateMessage(message);
            DispatchMessageW(message);
        }
    }

    /// Runs a controller action and redraws once the current message has been dealt with.
    pub(super) fn act(&self, action: impl FnOnce(&mut App)) {
        if let Ok(mut app) = self.app.try_borrow_mut() {
            action(&mut app);
        }
        unsafe {
            PostMessageW(self.main, WM_APP_SYNC, 0, 0);
        }
    }

    /// Draws whatever the controller says has changed.
    pub fn sync(&self) {
        let changes = self.app.borrow_mut().take_changes();
        for change in changes {
            match change {
                Change::Picker => self.render_picker(),
                Change::Body => self.render_body(),
                Change::Mode => self.render_mode(),
                Change::Slider(code) => self.render_slider(code),
                Change::Note => self.render_note(),
                Change::FlyoutFill => flyout::show(self),
                Change::FlyoutClose => flyout::close(self),
                Change::ShowPanel => self.show(),
            }
        }
    }

    fn px(&self, at_96_dpi: i32) -> i32 {
        (f64::from(at_96_dpi) * self.scale).round() as i32
    }

    fn text_size(&self, text: &str) -> (i32, i32) {
        let units: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let dc = GetDC(self.main);
            let old = SelectObject(dc, self.font);
            let mut size = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
            SelectObject(dc, old);
            ReleaseDC(self.main, dc);
            (size.cx, size.cy)
        }
    }

    fn wrapped_height(&self, text: &str, width: i32) -> i32 {
        let units = wide(text);
        unsafe {
            let dc = GetDC(self.main);
            let old = SelectObject(dc, self.font);
            let mut rect = RECT { left: 0, top: 0, right: width, bottom: 0 };
            DrawTextW(dc, units.as_ptr(), -1, &mut rect, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            ReleaseDC(self.main, dc);
            rect.bottom
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn control(&self, class: &str, text: &str, style: u32, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let window = unsafe {
            CreateWindowExW(
                if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 },
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                w,
                h,
                self.main,
                id as isize as HMENU,
                GetModuleHandleW(null()),
                null(),
            )
        };
        send(window, WM_SETFONT, self.font as usize, 0);
        window
    }

    fn button(&self, text: &str, id: i32, x: i32, y: i32, w: i32) -> HWND {
        let style = WS_TABSTOP | BS_PUSHBUTTON as u32;
        self.control("BUTTON", &literal(text), style, id, x, y, w, self.px(25))
    }

    fn label(&self, text: &str, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.control("STATIC", text, SS_NOPREFIX, id, x, y, w, h)
    }

    /// A Tk button `chars` wide, or wider if its text needs it.
    fn button_width(&self, text: &str, chars: i32) -> i32 {
        (chars * self.text_size("0").0 + self.px(14)).max(self.text_size(text).0 + self.px(20))
    }

    fn create_top_row(&self) {
        let style = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
        let width = 22 * self.text_size("0").0 + self.px(26);
        let picker =
            self.control("COMBOBOX", "", style, ID_PICKER, self.px(12), self.px(11), width, self.px(300));
        self.picker.set(picker);
        let style = WS_TABSTOP | BS_AUTOCHECKBOX as u32;
        self.ontop.set(self.control("BUTTON", "On top", style, ID_ONTOP, 0, 0, 0, 0));
        self.button("Refresh", ID_REFRESH, 0, 0, self.button_width("Refresh", 8));
    }

    fn top_row_width(&self) -> i32 {
        let picker = 22 * self.text_size("0").0 + self.px(26);
        picker + self.px(8) + self.ontop_width() + self.px(8) + self.button_width("Refresh", 8)
    }

    fn ontop_width(&self) -> i32 {
        self.text_size("On top").0 + self.px(22)
    }

    /// Sizes the window to its content and keeps the right-hand controls on the right edge.
    fn resize(&self, width: i32, height: i32) {
        let pad = self.px(12);
        unsafe {
            let refresh = GetDlgItem(self.main, ID_REFRESH);
            let refresh_width = self.button_width("Refresh", 8);
            let x = width - pad - refresh_width;
            MoveWindow(refresh, x, self.px(10), refresh_width, self.px(25), 1);
            let ontop_x = x - self.px(8) - self.ontop_width();
            MoveWindow(self.ontop.get(), ontop_x, self.px(12), self.ontop_width(), self.px(21), 1);
            let (outer_width, outer_height) = self.outer_size(width, height);
            // grown past the bottom of the screen: move up
            let work = self.work_area();
            let mut now = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(self.main, &mut now);
            let top = now.top.min(work.bottom - outer_height).max(work.top);
            let stay = if top == now.top { SWP_NOMOVE } else { 0 };
            let flags = SWP_NOZORDER | SWP_NOACTIVATE | stay;
            SetWindowPos(self.main, null_mut(), now.left, top, outer_width, outer_height, flags);
        }
        self.state.borrow_mut().client_width = width;
    }

    fn render_picker(&self) {
        let (names, selected) = {
            let app = self.app.borrow();
            (app.picker.clone(), app.selected)
        };
        if names.is_empty() {
            return; // what was shown stays, as it does in Tk
        }
        let picker = self.picker.get();
        send(picker, CB_RESETCONTENT, 0, 0);
        for name in &names {
            send(picker, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
        }
        send(picker, CB_SETCURSEL, selected, 0);
    }

    fn render_body(&self) {
        let body = self.app.borrow().body.clone();
        let visible = unsafe { IsWindowVisible(self.main) } != 0;
        let old = std::mem::take(&mut *self.state.borrow_mut());
        unsafe {
            // WM_SETREDRAW would show a hidden window, hence the check
            if visible {
                send(self.main, WM_SETREDRAW, 0, 0);
            }
            let focus = GetFocus();
            let had_focus = old.body.contains(&focus);
            for window in old.body {
                DestroyWindow(window);
            }
            if had_focus {
                SetFocus(self.main);
            }
        }
        let height = match body {
            Body::Message(text) => self.render_message(&text),
            Body::Panel(panel) => {
                let height = self.render_panel(&panel.items, false);
                if height <= self.room() {
                    height
                } else {
                    // large display scaling on a small screen: close up the rows
                    for window in std::mem::take(&mut self.state.borrow_mut().body) {
                        unsafe {
                            DestroyWindow(window);
                        }
                    }
                    self.render_panel(&panel.items, true)
                }
            }
        };
        let width = self.state.borrow().client_width;
        self.resize(width, height);
        unsafe {
            if visible {
                send(self.main, WM_SETREDRAW, 1, 0);
                RedrawWindow(self.main, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN);
            }
        }
    }

    /// The work area of the screen the panel is on.
    fn work_area(&self) -> RECT {
        unsafe {
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(self.main, MONITOR_DEFAULTTONEAREST), &mut info);
            info.rcWork
        }
    }

    /// The window size whose inside is `width` by `height`.
    fn outer_size(&self, width: i32, height: i32) -> (i32, i32) {
        let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
        unsafe {
            AdjustWindowRectEx(&mut rect, GetWindowLongW(self.main, GWL_STYLE) as u32, 0, 0);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    /// The tallest content that still fits on the screen.
    fn room(&self) -> i32 {
        let work = self.work_area();
        work.bottom - work.top - self.outer_size(0, 0).1
    }

    fn body_top(&self) -> i32 {
        self.px(10 + 25 + 12)
    }

    fn render_message(&self, text: &str) -> i32 {
        let pad = self.px(12);
        let (cw, line) = self.text_size("0");
        let width = (48 * cw).max(self.top_row_width());
        let label_width = (48 * cw).max(self.text_size(text).0);
        let width = width.max(label_width);
        let y = self.body_top();
        let x = pad + (width - label_width) / 2;
        let window = self.label(text, ID_STATIC, x, y, label_width, line);
        let mut state = self.state.borrow_mut();
        state.body.push(window);
        state.client_width = width + 2 * pad;
        y + line + pad
    }

    fn render_panel(&self, items: &[Item], compact: bool) -> i32 {
        let pad = self.px(12);
        // vertical space, and what it shrinks to when the screen is short
        let v = |roomy, tight| self.px(if compact { tight } else { roomy });
        let (cw, line) = self.text_size("0");
        let more_text = |open: bool| format!("{}  More settings", if open { '\u{25be}' } else { '\u{25b8}' });
        let quick_width = self.button_width("Indoor", 8);
        let extra_width = self.button_width("Colours 50", 12);
        let preset_width = 18 * cw + self.px(14);
        let group_pad = self.px(9);

        // column widths first
        let mut label_column = 0;
        let mut wide_parts = self.top_row_width().max(3 * (preset_width + self.px(4)) + 2 * group_pad);
        for item in items {
            match item {
                Item::Slider { label, .. } => label_column = label_column.max(self.text_size(label).0),
                Item::Mode { .. } => label_column = label_column.max(self.text_size("Colour mode").0),
                Item::More { open } => {
                    label_column = label_column.max(self.button_width(&more_text(*open), 0))
                }
                Item::Caption(text) => wide_parts = wide_parts.max(self.text_size(text).0),
                Item::Quick => wide_parts = wide_parts.max(4 * (quick_width + self.px(4))),
                Item::Extremes => wide_parts = wide_parts.max(3 * (extra_width + self.px(4))),
                _ => {}
            }
        }
        let slider_width = self.px(260);
        let value_width = (7 * cw).max(self.text_size("00000 K").0);
        let grid = label_column + slider_width + self.px(16) + value_width;
        let width = grid.max(wide_parts);
        // any spare room goes to the sliders
        let slider_width = slider_width + (width - grid);
        let slider_x = pad + label_column + self.px(8);
        let value_x = slider_x + slider_width + self.px(8);

        let mut controls = Vec::new();
        let mut state = State { client_width: width + 2 * pad, ..State::default() };
        let mut y = self.body_top();
        for item in items {
            match item {
                Item::Slider { code, label, value, max } => {
                    let row = v(32, 25);
                    let middle = y + (row - line) / 2;
                    controls.push(self.label(label, ID_STATIC, pad, middle, label_column, line));
                    let text = slider_text(*code, *value);
                    let shown = self.control(
                        "STATIC",
                        &text,
                        SS_RIGHT | SS_NOPREFIX,
                        ID_VALUE + i32::from(*code),
                        value_x,
                        middle,
                        value_width,
                        line,
                    );
                    controls.push(shown);
                    let style = WS_TABSTOP | TBS_HORZ | TBS_BOTH | TBS_NOTICKS;
                    let slider = self.control(
                        "msctls_trackbar32",
                        "",
                        style,
                        ID_SLIDER + i32::from(*code),
                        slider_x,
                        y + v(3, 1),
                        slider_width,
                        row - v(6, 2),
                    );
                    send(slider, TBM_SETRANGEMIN, 0, 0);
                    send(slider, TBM_SETRANGEMAX, 0, *max as isize);
                    send(slider, TBM_SETPAGESIZE, 0, 1);
                    send(slider, TBM_SETLINESIZE, 0, 1);
                    send(slider, TBM_SETPOS, 1, (*value).min(*max) as isize);
                    unsafe {
                        SetWindowSubclass(
                            slider,
                            Some(slider_proc),
                            usize::from(*code),
                            self as *const Ui as usize,
                        );
                    }
                    controls.push(slider);
                    y += row;
                }
                Item::Mode { choices, names, text, standard } => {
                    y += v(10, 3);
                    controls.push(self.label(
                        "Colour mode",
                        ID_STATIC,
                        pad,
                        y + (self.px(25) - line) / 2,
                        label_column,
                        line,
                    ));
                    let style = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
                    let combo = self.control(
                        "COMBOBOX",
                        "",
                        style,
                        ID_MODE,
                        slider_x,
                        y + self.px(1),
                        12 * cw + self.px(26),
                        self.px(300),
                    );
                    for name in names {
                        send(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                    }
                    controls.push(combo);
                    let button_width = self.button_width("Back to standard", 0);
                    let right = pad + width - self.px(8);
                    let button =
                        self.button("Back to standard", ID_STANDARD, right - button_width, y, button_width);
                    controls.push(button);
                    state.mode_choices = choices.len();
                    state.mode_extra = show_mode(combo, button, choices.len(), text, *standard);
                    y += v(27, 26);
                }
                Item::Caption(text) => {
                    controls.push(self.label(text, ID_GREY, pad, y, width, line));
                    y += line + v(2, 0);
                }
                Item::Quick => {
                    y += v(10, 3);
                    let mut x = pad + (width - 4 * (quick_width + self.px(4))) / 2 + self.px(2);
                    for (i, (name, _)) in QUICK.iter().enumerate() {
                        controls.push(self.button(name, ID_QUICK + i as i32, x, y, quick_width));
                        x += quick_width + self.px(4);
                    }
                    y += self.px(25);
                }
                Item::Extremes => {
                    y += v(6, 2);
                    let mut x = pad + (width - 3 * (extra_width + self.px(4))) / 2 + self.px(2);
                    for (name, id) in [("Extra dim", ID_DIM), ("Colours 50", ID_NEUTRAL), ("Boost", ID_BOOST)]
                    {
                        controls.push(self.button(name, id, x, y, extra_width));
                        x += extra_width + self.px(4);
                    }
                    y += self.px(25);
                }
                Item::More { open } => {
                    y += v(10, 3);
                    let text = more_text(*open);
                    controls.push(self.button(&text, ID_MORE, pad, y, self.button_width(&text, 0)));
                    y += self.px(25);
                }
                Item::Mute { checked } => {
                    y += v(4, 0);
                    let style = WS_TABSTOP | BS_AUTOCHECKBOX as u32;
                    let text = "Mute monitor audio";
                    let mute = self.control(
                        "BUTTON",
                        text,
                        style,
                        ID_MUTE,
                        pad,
                        y,
                        self.text_size(text).0 + self.px(24),
                        self.px(21),
                    );
                    send(mute, BM_SETCHECK, if *checked { BST_CHECKED } else { BST_UNCHECKED } as usize, 0);
                    controls.push(mute);
                    y += v(25, 21);
                }
                Item::Presets(presets) => {
                    y += v(12, 4);
                    let top = y;
                    let frame = self.control(
                        "BUTTON",
                        "My presets",
                        BS_GROUPBOX as u32,
                        ID_STATIC,
                        pad,
                        top,
                        width,
                        0,
                    );
                    controls.push(frame);
                    let left = pad + group_pad;
                    let inner = width - 2 * group_pad;
                    y += line + v(6, 2);
                    let mut note = None;
                    match presets {
                        Presets::Unreadable(text) => {
                            controls.push(self.label(text, ID_STATIC, left, y, inner, line));
                            y += line;
                        }
                        Presets::Saved { names, note: text } => {
                            for (i, name) in names.iter().enumerate() {
                                let (row, column) = (i as i32 / 3, i as i32 % 3);
                                let x = left + column * (preset_width + self.px(4)) + self.px(2);
                                let button = self.button(
                                    &String::from_utf16_lossy(name),
                                    ID_PRESET + i as i32,
                                    x,
                                    y + row * v(29, 26) + v(2, 0),
                                    preset_width,
                                );
                                unsafe {
                                    SetWindowSubclass(button, Some(preset_proc), i, self.main as usize);
                                }
                                controls.push(button);
                            }
                            y += (names.len() as i32 + 2) / 3 * v(29, 26) + v(6, 2);
                            let save_width = self.button_width("Save current", 0);
                            let entry_width = inner - save_width - self.px(8);
                            controls.push(self.control(
                                "EDIT",
                                "",
                                WS_TABSTOP | ES_AUTOHSCROLL as u32,
                                ID_ENTRY,
                                left + self.px(2),
                                y + self.px(1),
                                entry_width,
                                self.px(23),
                            ));
                            controls.push(self.button(
                                "Save current",
                                ID_SAVE,
                                left + inner - save_width,
                                y,
                                save_width,
                            ));
                            y += v(31, 27);
                            let note_width = inner.min(self.px(400));
                            let height = self.wrapped_height(text, note_width);
                            let window = self.label(text, ID_NOTE, left, y, note_width, height);
                            controls.push(window);
                            note = Some(Place { window, x: left, y, w: note_width });
                            y += height;
                        }
                    }
                    y += v(9, 5);
                    unsafe {
                        MoveWindow(frame, pad, top, width, y - top, 1);
                    }
                    state.note = note.map(|note| (note, Place { window: frame, x: pad, y: top, w: width }));
                }
            }
        }
        state.body = controls;
        *self.state.borrow_mut() = state;
        y + v(12, 8)
    }

    fn render_mode(&self) {
        let found = match &self.app.borrow().body {
            Body::Panel(panel) => panel.items.iter().find_map(|item| match item {
                Item::Mode { choices, text, standard, .. } => Some((choices.len(), text.clone(), *standard)),
                _ => None,
            }),
            Body::Message(_) => None,
        };
        let Some((choices, text, standard)) = found else { return };
        unsafe {
            let combo = GetDlgItem(self.main, ID_MODE);
            let button = GetDlgItem(self.main, ID_STANDARD);
            let extra = show_mode(combo, button, choices, &text, standard);
            self.state.borrow_mut().mode_extra = extra;
        }
    }

    fn render_slider(&self, code: u8) {
        let found = match &self.app.borrow().body {
            Body::Panel(panel) => panel.items.iter().find_map(|item| match item {
                Item::Slider { code: c, value, max, .. } if *c == code => Some((*value, *max)),
                _ => None,
            }),
            Body::Message(_) => None,
        };
        let Some((value, max)) = found else { return };
        unsafe {
            let label = GetDlgItem(self.main, ID_VALUE + i32::from(code));
            SetWindowTextW(label, wide(&slider_text(code, value)).as_ptr());
            let slider = GetDlgItem(self.main, ID_SLIDER + i32::from(code));
            let position = value.min(max);
            if send(slider, TBM_GETPOS, 0, 0) != position as isize {
                send(slider, TBM_SETPOS, 1, position as isize);
            }
        }
    }

    fn render_note(&self) {
        let text = match &self.app.borrow().body {
            Body::Panel(panel) => panel.items.iter().find_map(|item| match item {
                Item::Presets(Presets::Saved { note, .. }) => Some(note.clone()),
                _ => None,
            }),
            Body::Message(_) => None,
        };
        let (Some(text), Some((note, frame))) = (text, self.state.borrow().note) else { return };
        let height = self.wrapped_height(&text, note.w);
        let bottom = note.y + height + self.px(9);
        unsafe {
            SetWindowTextW(note.window, wide(&text).as_ptr());
            MoveWindow(note.window, note.x, note.y, note.w, height, 1);
            MoveWindow(frame.window, frame.x, frame.y, frame.w, bottom - frame.y, 1);
        }
        let width = self.state.borrow().client_width;
        self.resize(width, bottom + self.px(12));
    }

    fn save(&self) {
        let entry = unsafe { GetDlgItem(self.main, ID_ENTRY) };
        if entry.is_null() {
            return;
        }
        let text = window_text(entry);
        // no borrow is held while the dialog runs its own message loop
        let question = self.app.borrow_mut().save(&text);
        if let Some(question) = question {
            if (self.confirm)(self.main, question.title, &question.text) {
                self.app.borrow_mut().confirmed(question);
            }
        }
        self.act(|_| {});
    }

    fn delete(&self, index: usize) {
        let question = self.app.borrow_mut().delete(index);
        if let Some(question) = question {
            if (self.confirm)(self.main, question.title, &question.text) {
                self.app.borrow_mut().confirmed(question);
            }
        }
        self.act(|_| {});
    }

    fn command(&self, id: i32, notification: u32, control: HWND) {
        let selection = || send(control, CB_GETCURSEL, 0, 0) as usize;
        match (id, notification) {
            (ID_PICKER, CBN_SELENDOK) => {
                let index = selection();
                self.act(|app| app.pick_monitor(index));
            }
            (ID_MODE, CBN_SELENDOK) => {
                let index = selection();
                if index < self.state.borrow().mode_choices {
                    self.state.borrow_mut().mode_extra = None;
                    self.act(|app| app.pick_mode(index));
                }
            }
            // the shown-but-not-offered mode is left out of the open list
            (ID_MODE, CBN_DROPDOWN) => {
                let state = self.state.borrow();
                if state.mode_extra.is_some() {
                    send(control, CB_DELETESTRING, state.mode_choices, 0);
                }
            }
            (ID_MODE, CBN_CLOSEUP) => {
                let state = self.state.borrow();
                if let Some(extra) = &state.mode_extra {
                    if send(control, CB_GETCURSEL, 0, 0) < 0 {
                        send(control, CB_ADDSTRING, 0, wide(extra).as_ptr() as isize);
                        send(control, CB_SETCURSEL, state.mode_choices, 0);
                    }
                }
            }
            (_, BN_CLICKED) => match id {
                ID_REFRESH => self.act(App::scan),
                ID_ONTOP => unsafe {
                    let on = send(control, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let order = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    SetWindowPos(self.main, order, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                },
                ID_STANDARD => self.act(App::back_to_standard),
                ID_DIM => self.act(App::extra_dim),
                ID_NEUTRAL => self.act(App::neutral),
                ID_BOOST => self.act(App::boost),
                ID_MORE => self.act(App::toggle_more),
                ID_MUTE => {
                    let checked = send(control, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    self.act(|app| app.mute(checked));
                }
                ID_SAVE => self.save(),
                _ if (ID_QUICK..ID_QUICK + QUICK.len() as i32).contains(&id) => {
                    self.act(|app| app.quick((id - ID_QUICK) as usize))
                }
                _ if (ID_PRESET..ID_SLIDER).contains(&id) => {
                    self.act(|app| app.apply((id - ID_PRESET) as usize))
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// A trackbar was dragged, paged or moved by key. Releasing it without moving is not a move.
    fn scrolled(&self, slider: HWND, notification: u32) {
        let id = unsafe { GetDlgCtrlID(slider) };
        let released = notification == TB_ENDTRACK || notification == TB_THUMBPOSITION;
        if released || !(ID_SLIDER..ID_VALUE).contains(&id) {
            return;
        }
        let position = send(slider, TBM_GETPOS, 0, 0) as u32;
        self.act(|app| app.slider_moved((id - ID_SLIDER) as u8, position));
    }

    fn tray_message(&self, window: HWND, event: u32) {
        match event {
            WM_LBUTTONUP => {
                unsafe {
                    SetForegroundWindow(window); // lets the popup take focus
                }
                self.act(|app| {
                    app.pump();
                    app.toggle_flyout();
                });
            }
            WM_RBUTTONUP => match tray::menu(window, &["Open Monitor Control", "Quit"]) {
                1 => self.open_panel(),
                2 => self.quit(),
                _ => {}
            },
            _ => {}
        }
    }

    fn open_panel(&self) {
        self.act(|app| {
            app.pump();
            app.show_panel();
        });
    }

    fn quit(&self) {
        tray::remove(self.tray, self.icon);
        unsafe {
            PostQuitMessage(0);
        }
    }
}

/// Whether `window` belongs to this `ui`.
fn attached_to(window: HWND, ui: &Ui) -> bool {
    window == ui.main || Some(window) == ui.flyout_window()
}

/// Puts `text` in the colour mode box. Returns it if it had to be added to the list.
fn show_mode(combo: HWND, button: HWND, choices: usize, text: &str, standard: bool) -> Option<String> {
    let units = wide(text);
    while send(combo, CB_GETCOUNT, 0, 0) > choices as isize {
        send(combo, CB_DELETESTRING, choices, 0);
    }
    let found = send(combo, CB_FINDSTRINGEXACT, usize::MAX, units.as_ptr() as isize);
    let extra = found < 0;
    let index = if extra { send(combo, CB_ADDSTRING, 0, units.as_ptr() as isize) } else { found };
    send(combo, CB_SETCURSEL, index as usize, 0);
    unsafe {
        EnableWindow(combo, i32::from(choices > 0));
        EnableWindow(button, i32::from(standard));
    }
    extra.then(|| text.to_string())
}

impl Drop for Ui {
    fn drop(&mut self) {
        tray::remove(self.tray, self.icon);
        flyout::close(self);
        attach(self.main, null());
        attach(self.tray, null());
        unsafe {
            DestroyWindow(self.main);
            DestroyWindow(self.tray);
            DestroyIcon(self.icon);
            DeleteObject(self.font);
        }
    }
}

unsafe extern "system" fn main_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ui = attached(window);
    match (message, ui) {
        (WM_CTLCOLORSTATIC, _) => {
            let dc = wparam as _;
            if GetDlgCtrlID(lparam as HWND) == ID_GREY || GetDlgCtrlID(lparam as HWND) == ID_NOTE {
                SetTextColor(dc, 0x0055_5555);
            }
            SetBkColor(dc, GetSysColor(COLOR_BTNFACE));
            return GetSysColorBrush(COLOR_BTNFACE) as LRESULT;
        }
        // closing the panel keeps the tray icon
        (WM_CLOSE, _) => {
            ShowWindow(window, SW_HIDE);
            return 0;
        }
        (WM_COMMAND, Some(ui)) if lparam != 0 => {
            ui.command((wparam & 0xffff) as i32, (wparam >> 16) as u32 & 0xffff, lparam as HWND);
            return 0;
        }
        (WM_HSCROLL, Some(ui)) => {
            ui.scrolled(lparam as HWND, (wparam & 0xffff) as u32);
            return 0;
        }
        (WM_APP_RESULTS, Some(ui)) => {
            if let Ok(mut app) = ui.app.try_borrow_mut() {
                app.pump();
            }
            ui.sync();
            return 0;
        }
        (WM_APP_SYNC, Some(ui)) => {
            ui.sync();
            return 0;
        }
        (WM_APP_DELETE, Some(ui)) => {
            ui.delete(wparam);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(window, message, wparam, lparam)
}

unsafe extern "system" fn tray_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(ui) = attached(window) {
        if message == tray::WM_TRAY {
            ui.tray_message(window, lparam as u32);
        } else if message == tray::WM_SHOWPANEL {
            ui.open_panel();
        } else if message == ui.taskbar_created {
            // Explorer restarted: add the icon again
            tray::add(window, ui.icon);
        }
    }
    DefWindowProcW(window, message, wparam, lparam)
}

/// The mouse wheel moves a slider by 5.
unsafe extern "system" fn slider_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    code: usize,
    ui: usize,
) -> LRESULT {
    match message {
        WM_MOUSEWHEEL => {
            let delta = (wparam >> 16) as u16 as i16;
            let ui = &*(ui as *const Ui);
            ui.act(|app| app.wheel(code as u8, delta > 0));
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(window, Some(slider_proc), code);
        }
        _ => {}
    }
    DefSubclassProc(window, message, wparam, lparam)
}

/// Right-clicking a preset deletes it.
unsafe extern "system" fn preset_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    index: usize,
    main: usize,
) -> LRESULT {
    match message {
        WM_RBUTTONUP => {
            PostMessageW(main as HWND, WM_APP_DELETE, index, 0);
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(window, Some(preset_proc), index);
        }
        _ => {}
    }
    DefSubclassProc(window, message, wparam, lparam)
}
