"""Tiny monitor control panel over DDC/CI, with a brightness popup in the tray.

Double-click to run (needs ddc.py, tray.py and flyout.py beside it). --tray starts with the panel hidden.
"""
import collections
import ctypes
import json
import os
import pathlib
import queue
import sys
import threading
import time
import tkinter as tk
from ctypes import wintypes as W
from tkinter import messagebox, ttk

import ddc
import flyout
import tray

NAMES = {"MSI3BC6": "MSI G242L E14", "GSM59F1": "LG UltraWide"}
PREFERRED = "MSI3BC6"
SLIDERS = [(0x10, "Brightness"), (0x12, "Contrast"), (0x62, "Volume (monitor jack)"),
           (0x16, "Red"), (0x18, "Green"), (0x1A, "Blue")]
TEMPERATURE, MUTE = 0x0C, 0x8D
# under "More settings"; a monitor shows only the ones it answers
MORE = [(0x87, "Sharpness"), (TEMPERATURE, "Colour temperature"),
        (0x6C, "Black level red"), (0x6E, "Black level green"), (0x70, "Black level blue")]
QUICK = [("Night", 15), ("Indoor", 45), ("Day", 80), ("Max", 100)]
# Going past the brightness range: custom mode with these Red/Green/Blue levels
EXTREMES = [("Extra dim", 0, 25), ("Boost", 100, 100)]  # (button, brightness, RGB level)
# what a saved preset holds: the first five must answer, the rest are kept if the monitor has them
CORE = [0x10, 0x12, 0x16, 0x18, 0x1A]
PICTURE = CORE + [0x87, 0x6C, 0x6E, 0x70]
RGB = [0x16, 0x18, 0x1A]
MODE = 0x14  # the monitor's own colour mode
STANDARD = 0x05
# Writing any Red/Green/Blue level moves the monitor into its custom mode (often dimmer).
CUSTOM_MODE = {"MSI3BC6": 7}  # as read back; others assumed to use 0x0B
# The MSI reads back a different number than the one written: {read: write}, measured
MODE_WRITE = {"MSI3BC6": {77: 1, 6: 4, 5: 5, 10: 6, 1: 7, 4: 8, 11: 10, 7: 11}}
# kept in the home folder so presets survive moving or replacing the app
STORE = pathlib.Path.home() / ".monitor_control_presets.json"


def load_presets():
    """{hardware_id: {name: {"values": {code: value}, "mode": n}}}"""
    try:
        return json.loads(STORE.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}


def save_presets(presets):
    partial = STORE.with_suffix(".tmp")
    partial.write_text(json.dumps(presets, indent=2), encoding="utf-8")
    os.replace(partial, STORE)


def read_values(monitor):
    return {code: monitor.get(code) for code in [c for c, _ in SLIDERS + MORE] + [MODE, MUTE]}


def custom_mode(monitor):
    return CUSTOM_MODE.get(monitor.hardware_id, 0x0B)


class Worker(threading.Thread):
    """Runs the slow DDC calls off the UI thread; a newer job with the same key wins."""

    def __init__(self):
        super().__init__(daemon=True)
        self.jobs = collections.OrderedDict()
        self.ready = threading.Condition()

    def submit(self, key, job):
        with self.ready:
            self.jobs[key] = job
            self.ready.notify()

    def run(self):
        while True:
            with self.ready:
                while not self.jobs:
                    self.ready.wait()
                _, job = self.jobs.popitem(last=False)
            job()


class App:
    def __init__(self, root):
        self.root = root
        self.results = queue.Queue()
        self.worker = Worker()
        self.worker.start()
        self.monitors = []
        self.current = None
        self.scales = {}
        self.flyout = None
        self.flyout_closed = 0
        self.show_more = False
        self.before_extreme = {}  # {hardware_id: settings to restore on "Back to standard"}

        root.title("Monitor Control")
        root.resizable(False, False)
        top = ttk.Frame(root, padding=(12, 10, 12, 0))
        top.pack(fill="x")
        self.picker = ttk.Combobox(top, state="readonly", width=22)
        self.picker.pack(side="left")
        self.picker.bind("<<ComboboxSelected>>", lambda _e: self.select(self.picker.current()))
        ttk.Button(top, text="Refresh", width=8, command=self.scan).pack(side="right")
        self.pinned = tk.BooleanVar(value=False)
        ttk.Checkbutton(top, text="On top", variable=self.pinned,
                        command=lambda: root.attributes("-topmost", self.pinned.get())).pack(side="right", padx=8)
        self.body = ttk.Frame(root, padding=12)
        self.body.pack(fill="both")

        self.scan()
        self.poll()

    def poll(self):
        while not self.results.empty():
            self.results.get()()
        self.root.after(50, self.poll)

    def message(self, text):
        for child in self.body.winfo_children():
            child.destroy()
        ttk.Label(self.body, text=text, width=48).pack()

    def scan(self):
        self.message("Looking for monitors...")

        def job():
            for monitor in self.monitors:
                monitor.close()
            self.monitors = sorted(ddc.monitors(), key=lambda m: m.hardware_id != PREFERRED)
            self.results.put(self.show_list)

        self.worker.submit("scan", job)

    def show_list(self):
        self.picker["values"] = [NAMES.get(m.hardware_id, m.hardware_id) for m in self.monitors]
        if not self.monitors:
            self.message("No monitors found.")
            return
        self.picker.current(0)
        self.select(0)

    def select(self, index):
        monitor = self.current = self.monitors[index]
        self.message("Reading settings...")

        def job():
            values = read_values(monitor)
            self.results.put(lambda: self.build(monitor, values))

        self.worker.submit("load", job)

    def write(self, code, value):
        monitor = self.current
        self.worker.submit(("set", code), lambda: monitor.set(code, value))
        if code in RGB + [TEMPERATURE]:
            def check():
                time.sleep(0.2)
                mode = monitor.get(MODE)
                if mode:
                    self.results.put(lambda: self.show_mode(monitor, mode[0]))

            self.worker.submit("mode", check)

    def show_mode(self, monitor, mode):
        if monitor is not self.current:
            return
        names = {STANDARD: "Standard", custom_mode(monitor): "Custom"}
        writes = MODE_WRITE.get(monitor.hardware_id, {})
        self.mode_box.set(names.get(mode) or (f"Mode {writes[mode]}" if mode in writes else f"Other ({mode})"))
        changed = mode != STANDARD or monitor.hardware_id in self.before_extreme
        self.standard_button.state(["!disabled" if changed else "disabled"])

    def add_mode(self, row, monitor, mode):
        ttk.Label(self.body, text="Colour mode").grid(row=row, column=0, sticky="w", pady=(10, 2))
        bar = ttk.Frame(self.body)
        bar.grid(row=row, column=1, columnspan=2, sticky="ew", padx=8, pady=(10, 2))
        writes = MODE_WRITE.get(monitor.hardware_id, {})
        choices = sorted(writes, key=writes.get)  # read-back values, in the order they are written
        names = {STANDARD: "Standard", custom_mode(monitor): "Custom"}
        self.mode_box = ttk.Combobox(bar, state="readonly" if choices else "disabled", width=12,
                                     values=[names.get(m, f"Mode {writes[m]}") for m in choices])
        self.mode_box.pack(side="left")
        self.mode_box.bind("<<ComboboxSelected>>",
                           lambda _e: self.pick_mode(monitor, choices[self.mode_box.current()]))
        self.standard_button = ttk.Button(bar, text="Back to standard", command=lambda: self.standard(monitor))
        self.standard_button.pack(side="right")
        self.show_mode(monitor, mode)
        ttk.Label(self.body, text="Moving Red, Green or Blue switches to Custom, which can look dimmer.",
                  foreground="#555").grid(row=row + 1, column=0, columnspan=3, sticky="w")
        return row + 2

    def change(self, monitor, steps):
        """Write (code, value) pairs in order, then redraw from what the monitor reports."""
        def job():
            for code, value in steps:
                monitor.set(code, value)
                time.sleep(0.8 if code == MODE else 0.05)
            time.sleep(0.5)
            values = read_values(monitor)
            self.results.put(lambda: self.build(monitor, values))

        self.worker.submit("change", job)

    def mode_step(self, monitor, mode):
        return (MODE, MODE_WRITE.get(monitor.hardware_id, {}).get(mode, mode))

    def pick_mode(self, monitor, mode):
        self.change(monitor, [self.mode_step(monitor, mode)])

    def extreme(self, monitor, brightness, level):
        if monitor.hardware_id not in self.before_extreme:
            self.before_extreme[monitor.hardware_id] = {
                code: self.values[code][0] for code in [0x10] + RGB}
        self.change(monitor, [self.mode_step(monitor, custom_mode(monitor))]
                    + [(code, level) for code in RGB] + [(0x10, brightness)])

    def neutral(self, monitor):
        self.change(monitor, [self.mode_step(monitor, custom_mode(monitor))] + [(code, 50) for code in RGB])

    def standard(self, monitor):
        before = self.before_extreme.pop(monitor.hardware_id, {})
        # restoring Red/Green/Blue switches to custom, so the standard mode goes last
        self.change(monitor, list(before.items()) + [(MODE, STANDARD)])

    def build(self, monitor, values, note=""):
        if monitor is not self.current:
            return
        if not any(values.values()):
            self.message("No answer. Turn on DDC/CI in the monitor's own menu, then Refresh.")
            return
        for child in self.body.winfo_children():
            child.destroy()
        self.scales = {}
        self.values = dict(values)
        row = 0
        for code, label in SLIDERS:
            if code == RGB[0] and values[MODE]:
                row = self.add_mode(row, monitor, values[MODE][0])
            if not values[code] or not values[code][1]:
                continue
            row = self.add_slider(row, code, label, *values[code])

        if 0x10 in self.scales:
            bar = ttk.Frame(self.body)
            bar.grid(row=row, column=0, columnspan=3, pady=(10, 0))
            for name, percent in QUICK:
                ttk.Button(bar, text=name, width=8,
                           command=lambda p=percent: self.scales[0x10](p)).pack(side="left", padx=2)
            row += 1
        if values[MODE] and all(values[code] for code in [0x10] + RGB):
            extra = ttk.Frame(self.body)
            extra.grid(row=row, column=0, columnspan=3, pady=(6, 0))
            for name, brightness, level in EXTREMES:
                ttk.Button(extra, text=name, width=12, command=lambda b=brightness, v=level:
                           self.extreme(monitor, b, v)).pack(side="left", padx=2)
                if name == "Extra dim":  # the middle button: colours only, brightness stays
                    ttk.Button(extra, text="Colours 50", width=12,
                               command=lambda: self.neutral(monitor)).pack(side="left", padx=2)
            row += 1
        row = self.add_more(row, monitor, values)
        self.add_presets(row, monitor, note)

    def add_more(self, row, monitor, values):
        def toggle():
            self.show_more = not self.show_more
            self.build(monitor, self.values)

        arrow = "\u25be" if self.show_more else "\u25b8"
        ttk.Button(self.body, text=f"{arrow}  More settings", command=toggle).grid(
            row=row, column=0, sticky="w", pady=(10, 0))
        row += 1
        if not self.show_more:
            return row
        for code, label in MORE:
            if values.get(code) and values[code][1]:
                row = self.add_slider(row, code, label, *values[code])
        if values.get(TEMPERATURE):
            ttk.Label(self.body, text="Colour temperature also changes the colour mode.",
                      foreground="#555").grid(row=row, column=0, columnspan=3, sticky="w")
            row += 1
        if values.get(MUTE):
            muted = tk.BooleanVar(value=values[MUTE][0] == 1)

            def mute():
                reply = (1 if muted.get() else 2, values[MUTE][1])
                self.values[MUTE] = reply
                self.write(MUTE, reply[0])

            ttk.Checkbutton(self.body, text="Mute monitor audio", variable=muted, command=mute).grid(
                row=row, column=0, columnspan=2, sticky="w", pady=4)
            row += 1
        return row

    def add_presets(self, row, monitor, note):
        box = ttk.LabelFrame(self.body, text="My presets", padding=8)
        box.grid(row=row, column=0, columnspan=3, sticky="ew", pady=(12, 0))
        try:
            saved = load_presets().get(monitor.hardware_id, {})
        except (OSError, ValueError):
            ttk.Label(box, text=f"Could not read {STORE.name}; fix or delete it.").pack(anchor="w")
            return

        buttons = ttk.Frame(box)
        buttons.pack(fill="x")
        for i, name in enumerate(saved):
            button = ttk.Button(buttons, text=name, width=18, command=lambda n=name: self.apply(monitor, n))
            button.grid(row=i // 3, column=i % 3, padx=2, pady=2)
            button.bind("<Button-3>", lambda _e, n=name: self.delete(monitor, n))

        entry_row = ttk.Frame(box)
        entry_row.pack(fill="x", pady=(6, 0))
        entry = ttk.Entry(entry_row)
        entry.pack(side="left", fill="x", expand=True, padx=(2, 6))
        entry.bind("<Return>", lambda _e: self.save(monitor, entry.get()))
        ttk.Button(entry_row, text="Save current", command=lambda: self.save(monitor, entry.get())).pack(side="right")

        hint = "Right-click a preset to delete it." if saved else "Set things how you like, name it, save."
        self.note = ttk.Label(box, text=note or hint, wraplength=400, foreground="#555")
        self.note.pack(anchor="w", pady=(6, 0))

    def save(self, monitor, name):
        name = name.strip()[:18]
        if not name:
            self.note["text"] = "Type a name first."
            return
        if name in load_presets().get(monitor.hardware_id, {}) and not messagebox.askyesno(
                "Replace preset", f"Replace '{name}' with the current settings?"):
            return

        def job():
            time.sleep(0.2)  # let a just-moved slider settle
            current = {code: monitor.get(code) for code in PICTURE}
            values = read_values(monitor)
            mode = values[MODE]

            def done():
                if not all(current[code] for code in CORE):
                    self.build(monitor, values, "The monitor did not answer, so nothing was saved.")
                    return
                presets = load_presets()
                presets.setdefault(monitor.hardware_id, {})[name] = {
                    "values": {str(code): reply[0] for code, reply in current.items() if reply},
                    "mode": mode[0] if mode else None}
                save_presets(presets)
                self.build(monitor, values, f"Saved '{name}'.")

            self.results.put(done)

        self.worker.submit("save", job)

    def apply(self, monitor, name):
        preset = load_presets()[monitor.hardware_id][name]
        self.note["text"] = f"Applying '{name}'..."

        def job():
            wanted = {int(code): value for code, value in preset["values"].items()}
            saved_mode = preset.get("mode")
            if saved_mode is not None:
                # mode first: it decides whether the Red/Green/Blue levels apply at all
                monitor.set(MODE, MODE_WRITE.get(monitor.hardware_id, {}).get(saved_mode, saved_mode))
                time.sleep(0.8)
                if saved_mode != custom_mode(monitor):
                    wanted = {code: value for code, value in wanted.items() if code not in RGB}
            for code, value in wanted.items():
                monitor.set(code, value)
                time.sleep(0.05)
            time.sleep(0.5)
            values = read_values(monitor)
            missed = [label for code, label in SLIDERS + MORE
                      if code in wanted and (not values[code] or values[code][0] != wanted[code])]
            if saved_mode is not None and (not values[MODE] or values[MODE][0] != saved_mode):
                missed.append("colour mode")
            note = f"Applied '{name}'."
            if missed:
                note = f"Applied '{name}', but these did not take: {', '.join(missed)}."
            self.results.put(lambda: self.build(monitor, values, note))

        self.worker.submit("apply", job)

    def delete(self, monitor, name):
        if not messagebox.askyesno("Delete preset", f"Delete '{name}'?"):
            return
        presets = load_presets()
        presets.get(monitor.hardware_id, {}).pop(name, None)
        save_presets(presets)
        self.select(self.picker.current())

    def add_slider(self, row, code, label, value, top):
        ttk.Label(self.body, text=label).grid(row=row, column=0, sticky="w", pady=4)
        text = (lambda v: f"{3000 + 50 * v} K") if code == TEMPERATURE else str
        shown = ttk.Label(self.body, text=text(value), width=7, anchor="e")
        shown.grid(row=row, column=2)
        last = [value]

        def moved(raw):
            new = round(float(raw))
            shown["text"] = text(new)
            if new != last[0]:
                last[0] = new
                self.values[code] = (new, top)
                self.write(code, new)

        scale = ttk.Scale(self.body, from_=0, to=top, length=260, value=value, command=moved)
        scale.grid(row=row, column=1, padx=8)
        scale.bind("<MouseWheel>", lambda e: scale.set(max(0, min(top, last[0] + (5 if e.delta > 0 else -5)))))
        self.scales[code] = scale.set
        return row + 1

    # --- tray -------------------------------------------------------------

    def show_panel(self):
        self.close_flyout()
        self.root.deiconify()
        self.root.lift()
        self.root.focus_force()
        if self.monitors:  # the tray popup may have changed the brightness meanwhile
            self.select(max(self.picker.current(), 0))

    def close_flyout(self):
        if self.flyout:
            self.flyout.destroy()
            self.flyout = None
            self.flyout_closed = time.time()

    def toggle_flyout(self):
        if self.flyout:
            self.close_flyout()
            return
        if time.time() - self.flyout_closed < 0.4:  # this click is what just closed it
            return
        win = self.flyout = tk.Toplevel(self.root, bg=flyout.BG, padx=16, pady=12)
        win.withdraw()
        win.overrideredirect(True)
        win.attributes("-topmost", True)
        win.bind("<Escape>", lambda _e: self.close_flyout())

        def job():
            readings = [(m, m.get(0x10)) for m in self.monitors]
            if not all(reply for _, reply in readings):  # handles go stale after a monitor sleeps
                for monitor in self.monitors:
                    monitor.close()
                self.monitors = sorted(ddc.monitors(), key=lambda m: m.hardware_id != PREFERRED)
                readings = [(m, m.get(0x10)) for m in self.monitors]
                self.results.put(self.show_list)
            self.results.put(lambda: self.fill_flyout(win, readings))

        self.worker.submit("flyout", job)

    def fill_flyout(self, win, readings):
        if win is not self.flyout:
            return
        light = {"bg": flyout.BG, "fg": flyout.TEXT, "font": flyout.FONT}
        for monitor, reply in readings:
            name = NAMES.get(monitor.hardware_id, monitor.hardware_id)
            if not reply:
                tk.Label(win, text=f"{name}: no answer", **light).pack(anchor="w")
                continue
            self.add_flyout_slider(win, monitor, name, *reply)

        win.update_idletasks()
        point, work = W.POINT(), ddc.MONITORINFOEXW(cbSize=ctypes.sizeof(ddc.MONITORINFOEXW))
        ctypes.windll.user32.GetCursorPos(ctypes.byref(point))
        ctypes.windll.user32.MonitorFromPoint.restype = W.HMONITOR
        ddc.user32.GetMonitorInfoW(ctypes.windll.user32.MonitorFromPoint(point, 2), ctypes.byref(work))
        width, height = win.winfo_reqwidth(), win.winfo_reqheight()
        x = max(work.rcWork.left, min(point.x - width // 2, work.rcWork.right - width - 12))
        win.geometry(f"+{x}+{work.rcWork.bottom - height - 12}")
        flyout.round_corners(win)
        win.deiconify()
        win.focus_force()
        self.watch_focus(win, False)

    def add_flyout_slider(self, win, monitor, name, value, top):
        label = tk.Label(win, text=name, bg=flyout.BG, fg=flyout.TEXT, font=flyout.FONT)
        label.pack(anchor="w", pady=(4, 0))

        def moved(new):
            self.worker.submit(("set", monitor.hardware_id, 0x10), lambda: monitor.set(0x10, new))

        slider = flyout.Slider(win, value, top, moved)
        slider.pack(pady=(2, 6))
        label.bind("<MouseWheel>", slider.wheel)

    def watch_focus(self, win, had_focus):
        """Close the popup once another program takes over."""
        if win is not self.flyout:
            return
        owner = W.DWORD()
        user32 = ctypes.windll.user32
        user32.GetForegroundWindow.restype = W.HWND
        user32.GetWindowThreadProcessId(W.HWND(user32.GetForegroundWindow()), ctypes.byref(owner))
        ours = owner.value == os.getpid()
        if had_focus and not ours:
            self.close_flyout()
        else:
            self.root.after(150, self.watch_focus, win, had_focus or ours)


def main():
    if tray.show_running_instance():
        return
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(1)
    except (AttributeError, OSError):
        pass
    window = tk.Tk()
    app = App(window)

    def on_ui(action):  # tray callbacks arrive on the tray's thread
        return lambda: app.results.put(action)

    def leave():
        icon.remove()
        window.destroy()

    icon = tray.TrayIcon("Monitor brightness", on_ui(app.toggle_flyout), on_ui(app.show_panel),
                         [("Open Monitor Control", on_ui(app.show_panel)), ("Quit", on_ui(leave))])
    window.protocol("WM_DELETE_WINDOW", window.withdraw)  # closing the panel keeps the tray icon
    if "--tray" in sys.argv:
        window.withdraw()
    window.mainloop()


if __name__ == "__main__":
    main()
