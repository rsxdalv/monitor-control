"""Records what the Python app really does, for the Rust port to be compared against.

    python tests/reference/generate.py OUTPUT_DIR

Nothing in the app is copied or re-implemented here: monitor_control.pyw is started through its own
main(), with its real Tk widgets, on top of a fake user32 and dxva2. User actions are performed on
those widgets. Everything that reaches the fake monitor, every sleep, dialog, preset file and
screen of text is written to OUTPUT_DIR, together with the scenario that produced it.

Run it on Windows. (The shims for other systems exist only to work on the harness itself.)
"""
import ctypes
import importlib.machinery
import importlib.util
import json
import pathlib
import random
import struct
import sys
import tempfile
import types

ROOT = pathlib.Path(__file__).resolve().parents[2]


def _shim_other_systems():
    class Function:
        def __call__(self, *_args):
            return 0

    class Library:
        def __getattr__(self, name):
            function = Function()
            setattr(self, name, function)
            return function

    ctypes.WinDLL = lambda *_a, **_k: Library()
    ctypes.WINFUNCTYPE = ctypes.CFUNCTYPE
    ctypes.windll = types.SimpleNamespace(user32=Library(), dwmapi=Library(), shcore=Library())
    write_text = pathlib.Path.write_text  # Windows ends lines with CR LF
    pathlib.Path.write_text = lambda self, data, encoding=None: write_text(
        self, data, encoding=encoding, newline="\r\n")


if sys.platform != "win32":
    _shim_other_systems()

import tkinter as tk  # noqa: E402

sys.path.insert(0, str(ROOT))
import ddc  # noqa: E402
import flyout  # noqa: E402
import tray  # noqa: E402


def load_app():
    path = str(ROOT / "monitor_control.pyw")
    loader = importlib.machinery.SourceFileLoader("monitor_control", path)
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader("monitor_control", loader))
    loader.exec_module(module)
    return module


mc = load_app()


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


# --- the fake machine -----------------------------------------------------

class Instant(int):
    """A time.time() in whole milliseconds: subtracting gives seconds with no float noise, so that
    the popup's 0.4 s guard behaves the same at exactly 400 ms every time."""

    def __sub__(self, earlier):
        return (int(self) - int(earlier * 1000 if isinstance(earlier, float) else earlier)) / 1000

class World:
    """Fake monitors behind the Win32 functions that ddc.py calls."""

    def __init__(self, monitors):
        self.monitors = json.loads(json.dumps(monitors))
        for monitor in self.monitors:
            monitor.update(fail_get={}, fail_set={}, ignore=[])
        self.handles = {}
        self.next_handle = 100
        self.trace = []
        self.clock = 1_000_000  # milliseconds

    def log(self, line):
        self.trace.append(line)

    def connected(self):
        return [m for m in self.monitors if m["connected"]]

    # time
    def sleep(self, seconds):
        ms = round(seconds * 1000)
        self.log(f"sleep {ms}")
        self.clock += ms

    def time(self):
        return Instant(self.clock)

    # user32
    def EnumDisplayMonitors(self, _dc, _rect, callback, _param):
        self.log("enumerate")
        for index in range(len(self.connected())):
            callback(index + 1, None, None, 0)
        return 1

    def GetMonitorInfoW(self, hmon, reference):
        info = reference._obj
        info.szDevice = f"\\\\.\\DISPLAY{hmon or 1}"
        info.rcWork.left, info.rcWork.top, info.rcWork.right, info.rcWork.bottom = 0, 0, 1920, 1040
        return 1

    def EnumDisplayDevicesW(self, device, _index, reference, _flags):
        number = int(device.rsplit("DISPLAY", 1)[1])
        reference._obj.DeviceID = self.connected()[number - 1]["device_id"]
        return 1

    # dxva2
    def GetNumberOfPhysicalMonitorsFromHMONITOR(self, _hmon, reference):
        reference._obj.value = 1
        return 1

    def GetPhysicalMonitorsFromHMONITOR(self, hmon, _count, array):
        handle, self.next_handle = self.next_handle, self.next_handle + 1
        self.handles[handle] = self.connected()[hmon - 1]
        array[0].handle = handle
        return 1

    def DestroyPhysicalMonitor(self, handle):
        self.log(f"destroy {handle}")
        self.handles.pop(handle, None)
        return 1

    def _reach(self, handle, code, failures):
        monitor = self.handles.get(handle)
        if monitor is None or not monitor["connected"]:
            return None
        left = monitor[failures].get(str(code), 0)
        if left:
            monitor[failures][str(code)] = left - 1 if left > 0 else left
            return None
        return monitor

    def GetVCPFeatureAndVCPFeatureReply(self, handle, code, _type, current, maximum):
        self.log(f"get {handle} {code:02X}")
        monitor = self._reach(handle, code, "fail_get")
        if monitor is None or str(code) not in monitor["codes"]:
            return 0
        current._obj.value, maximum._obj.value = monitor["codes"][str(code)]
        return 1

    def SetVCPFeature(self, handle, code, value):
        code, value = code & 0xFF, value & 0xFFFFFFFF
        self.log(f"set {handle} {code:02X} {value}")
        monitor = self._reach(handle, code, "fail_set")
        if monitor is None:
            return 0
        codes = monitor["codes"]
        if code not in monitor["ignore"] and str(code) in codes:
            if code == 0x14:
                value = monitor["mode_reads"].get(str(value), value)
            codes[str(code)][0] = value
            forced = monitor["rgb_mode"] if code in (0x16, 0x18, 0x1A) else (
                monitor["temperature_mode"] if code == 0x0C else None)
            if forced is not None and "20" in codes:
                codes["20"][0] = forced
        return 1


# --- driving the app ------------------------------------------------------

class Idle(BaseException):
    pass


def walk(widget):
    """Every descendant, parents first, in the order they were made."""
    for child in widget.winfo_children():
        yield child
        yield from walk(child)


class Session:
    def __init__(self, scenario, folder):
        self.scenario = scenario
        self.world = World(scenario["monitors"])
        self.store = pathlib.Path(folder) / ".monitor_control_presets.json"
        self.store.unlink(missing_ok=True)
        if scenario.get("file") is not None:
            self.store.write_bytes(scenario["file"].encode("utf-8"))
        self.last_file = self.file_bytes()
        self.answer = True

    def file_bytes(self):
        return self.store.read_bytes() if self.store.exists() else None

    def run(self, actions):
        """Starts the app through its own main() and feeds it `actions` (a list or a generator)."""
        world = self.world
        for name in ("EnumDisplayMonitors", "GetMonitorInfoW", "EnumDisplayDevicesW"):
            setattr(ddc.user32, name, getattr(world, name))
        fake_dxva2 = types.SimpleNamespace()
        for name in ("GetNumberOfPhysicalMonitorsFromHMONITOR", "GetPhysicalMonitorsFromHMONITOR",
                     "DestroyPhysicalMonitor", "GetVCPFeatureAndVCPFeatureReply", "SetVCPFeature"):
            setattr(fake_dxva2, name, getattr(world, name))
        ddc.dxva2 = fake_dxva2
        ddc.time = mc.time = types.SimpleNamespace(sleep=world.sleep, time=world.time)
        mc.STORE = self.store
        mc.messagebox = types.SimpleNamespace(askyesno=self.ask)
        mc.Worker.start = lambda _self: None  # the harness decides when the worker runs
        mc.App.poll = lambda _self: None  # ... and when its results are picked up
        mc.App.watch_focus = lambda *_a: None  # depends on the machine's real windows

        session = self
        original = mc.App.__init__

        def remember(app, root):
            root.report_callback_exception = session.callback_failed
            session.app, session.root = app, root
            original(app, root)

        class Icon:
            def __init__(_self, tip, on_click, on_show, menu):
                session.icon = _self
                _self.on_click, _self.menu = on_click, menu

            def remove(_self):
                pass

        mc.App.__init__ = remember
        mc.tray.show_running_instance = lambda: False
        mc.tray.TrayIcon = Icon
        argv, mainloop = sys.argv, tk.Tk.mainloop
        sys.argv = ["monitor_control.pyw"] + (["--tray"] if self.scenario["tray"] else [])
        done = []

        def loop(root, *_a):
            root.tk.call("tk", "scaling", 96 / 72)
            self.settle()
            self.record(["start"])
            for action in actions(self) if callable(actions) else actions:
                self.act(action)
                self.record(action)
                done.append(action)
            root.destroy()

        tk.Tk.mainloop = loop
        try:
            mc.main()
        finally:
            sys.argv, tk.Tk.mainloop, mc.App.__init__ = argv, mainloop, original
        return done

    def callback_failed(self, kind, error, trace):
        # What the real app would print and carry on from.
        if not issubclass(kind, (KeyError, ValueError, tk.TclError)):
            raise error.with_traceback(trace)

    def ask(self, title, message):
        self.world.log("ask " + compact([title, message]))
        return self.answer

    def settle(self):
        self.root.update()

    def work_one(self):
        jobs = self.app.worker.jobs
        if jobs:
            _, job = jobs.popitem(last=False)  # one turn of Worker.run
            job()

    def work_all(self):
        def idle():
            raise Idle

        self.app.worker.submit("idle", idle)
        try:
            self.app.worker.run()  # the app's own loop
        except Idle:
            pass

    def pump(self):
        while not self.app.results.empty():
            try:
                self.app.results.get()()
            except tk.TclError:  # a redraw of a control that has just been replaced
                pass
            self.settle()

    # widgets
    def body(self, kind):
        return [w for w in walk(self.app.body) if w.winfo_class() == kind]

    def button(self, text):
        for widget in walk(self.root):
            if widget.winfo_class() in ("TButton", "TCheckbutton") and str(widget.cget("text")).endswith(text):
                if widget not in self.preset_buttons():
                    return widget
        return None

    def preset_buttons(self):
        frames = self.body("TLabelframe")
        if not frames:
            return []
        inside = frames[0].winfo_children()
        if not inside or inside[0].winfo_class() != "TFrame":
            return []
        return inside[0].winfo_children()

    def scale(self, code):
        setter = self.app.scales.get(code)
        return setter.__self__ if setter and setter.__self__.winfo_exists() else None

    def flyout_rows(self):
        rows, label = [], None
        for widget in self.app.flyout.winfo_children() if self.app.flyout else []:
            if isinstance(widget, flyout.Slider):
                rows.append((label, widget))
                label = None
            else:
                if label is not None:
                    rows.append((label, None))
                label = str(widget.cget("text"))
        if label is not None:
            rows.append((label, None))
        return rows

    def flyout_slider(self, row):
        rows = self.flyout_rows()
        return rows[row][1] if row < len(rows) else None

    def act(self, action):
        verb, *args = action
        app, world = self.app, self.world
        if verb == "run":
            while True:
                self.work_all()
                if app.results.empty():
                    break
                self.pump()
        elif verb == "work":
            self.work_one()
        elif verb == "pump":
            self.pump()
        elif verb == "pick_monitor":
            if args[0] < len(self.root.tk.splitlist(app.picker.cget("values"))):
                app.picker.current(args[0])
                app.picker.event_generate("<<ComboboxSelected>>")
        elif verb == "slider":
            if self.scale(args[0]):
                app.scales[args[0]](args[1])
        elif verb == "wheel":
            if scale := self.scale(args[0]):
                scale.event_generate("<MouseWheel>", delta=120 * args[1])
        elif verb == "click":
            if widget := self.button(args[0]):
                widget.invoke()
        elif verb == "pick_mode":
            for box in self.body("TCombobox"):
                if str(box.cget("state")) != "disabled" and args[0] < len(self.root.tk.splitlist(box.cget("values"))):
                    box.current(args[0])
                    box.event_generate("<<ComboboxSelected>>")
        elif verb == "save":
            for entry in self.body("TEntry"):
                entry.delete(0, "end")
                entry.insert(0, args[0])
                self.answer = args[1]
                self.button("Save current").invoke()
        elif verb == "preset":
            buttons = self.preset_buttons()
            if args[0] < len(buttons):
                buttons[args[0]].invoke()
        elif verb == "delete":
            buttons = self.preset_buttons()
            if args[0] < len(buttons):
                self.answer = args[1]
                buttons[args[0]].event_generate("<Button-3>")
        elif verb == "tray_left":
            self.icon.on_click()
            self.pump()
        elif verb == "tray_open":
            self.icon.menu[0][1]()
            self.pump()
        elif verb == "close":
            self.root.tk.call(self.root.protocol("WM_DELETE_WINDOW"))
        elif verb in ("focus_lost", "escape"):
            app.close_flyout()
        elif verb == "flyout_x":
            if slider := self.flyout_slider(args[0]):
                slider.event_generate("<Button-1>", x=args[1], y=16)
        elif verb == "flyout_wheel":
            if slider := self.flyout_slider(args[0]):
                slider.event_generate("<MouseWheel>", delta=120 * args[1])
        elif verb == "wait":
            world.clock += args[0]
        elif verb == "fake":
            self.fake(*args)
        else:
            raise ValueError(action)
        self.settle()

    def fake(self, what, *args):
        monitors = self.world.monitors
        if what in ("fail_get", "fail_set"):
            monitors[args[0]][what][str(args[1])] = args[2]
        elif what == "ignore":
            ignore = monitors[args[0]]["ignore"]
            if args[2]:
                ignore.append(args[1])
            elif args[1] in ignore:
                ignore.remove(args[1])
        elif what == "value":
            monitors[args[0]]["codes"][str(args[1])][0] = args[2]
        elif what == "connected":
            monitors[args[0]]["connected"] = args[1]
        elif what == "stale":
            self.world.handles.clear()
        elif what == "file":
            if args[0] is None:
                self.store.unlink(missing_ok=True)
            else:
                self.store.write_bytes(args[0].encode("utf-8"))
        elif what == "file_hex":
            self.store.write_bytes(bytes.fromhex(args[0]))
        else:
            raise ValueError(what)

    # what is on screen
    def view(self):
        app, root = self.app, self.root
        yield ["window", int(root.state() != "withdrawn")]
        yield ["picker", app.picker.get()]
        for widget in walk(app.body):
            kind = widget.winfo_class()
            enabled = lambda: int(not widget.instate(["disabled"]))
            if kind == "TLabel":
                yield ["label", str(widget.cget("text"))]
            elif kind == "TButton":
                yield ["button", str(widget.cget("text")), enabled()]
            elif kind == "TScale":
                top = int(float(widget.cget("to")))
                yield ["slider", round(min(widget.get(), top)), top]
            elif kind == "TCombobox":
                values = [str(v) for v in root.tk.splitlist(widget.cget("values"))]
                yield ["combo", widget.get(), int(str(widget.cget("state")) != "disabled"), values]
            elif kind == "TCheckbutton":
                yield ["check", str(widget.cget("text")), int(widget.instate(["selected"]))]
            elif kind == "TEntry":
                yield ["entry"]
            elif kind == "TLabelframe":
                yield ["group", str(widget.cget("text"))]
        if app.flyout is None:
            yield ["flyout", 0]
            return
        yield ["flyout", 1]
        for label, slider in self.flyout_rows():
            yield ["row", label] + ([slider.value, slider.top] if slider else [])

    def record(self, action):
        self.world.log("> " + compact(action))
        now = self.file_bytes()
        if now != self.last_file:
            self.world.log("file " + ("gone" if now is None else now.hex()))
            self.last_file = now
        for line in self.view():
            self.world.log("  " + compact(line))


# --- the monitors ---------------------------------------------------------

def device(model, number=4352):
    return f"\\\\?\\DISPLAY#{model}#5&2a1b3c&0&UID{number}#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}"


def monitor(device_id, codes, mode_reads=None, rgb_mode=None, temperature_mode=None):
    return {"device_id": device_id, "connected": True,
            "codes": {str(code): list(reply) for code, reply in codes.items()},
            "mode_reads": mode_reads or {}, "rgb_mode": rgb_mode, "temperature_mode": temperature_mode}


# read back after each written mode, as measured on the G242L
MSI_READS = {str(write): read for read, write in mc.MODE_WRITE["MSI3BC6"].items()}

FULL = {0x10: (70, 100), 0x12: (70, 100), 0x62: (40, 100), 0x16: (50, 100), 0x18: (50, 100),
        0x1A: (50, 100), 0x87: (50, 100), 0x0C: (70, 140), 0x6C: (50, 100), 0x6E: (50, 100),
        0x70: (50, 100), 0x14: (5, 11), 0x8D: (2, 2)}


def msi(**changes):
    return monitor(device("MSI3BC6"), {**FULL, **changes}, MSI_READS, rgb_mode=7, temperature_mode=6)


def lg():
    codes = {0x10: (60, 100), 0x12: (75, 100), 0x62: (30, 100), 0x16: (48, 100), 0x18: (49, 100),
             0x1A: (50, 100), 0x87: (5, 10), 0x0C: (50, 100), 0x14: (5, 11), 0x8D: (1, 2)}
    return monitor(device("GSM59F1", 8), codes, rgb_mode=11, temperature_mode=8)


def plain():
    """Brightness and contrast only, with a colour mode but no colour levels."""
    return monitor(device("ACR0ABC", 9), {0x10: (20, 100), 0x12: (50, 100), 0x14: (12, 11)})


def no_mode():
    codes = {0x10: (33, 100), 0x12: (44, 100), 0x16: (90, 100), 0x18: (91, 100), 0x1A: (92, 100)}
    return monitor("PLAINID", codes)


def odd():
    """A brightness above its maximum, a volume with no range, no contrast."""
    return monitor(device("DEL0001", 7), {0x10: (130, 100), 0x62: (0, 0), 0x16: (1, 255),
                                          0x18: (2, 255), 0x1A: (3, 255), 0x14: (0, 0)}, rgb_mode=2)


def dead():
    return monitor(device("ZZZ0000", 3), {})


# --- scripted scenarios ---------------------------------------------------

RUN = ["run"]


def steps(*actions):
    """Each action followed by letting the worker finish."""
    return [RUN] + [a for action in actions for a in (action, RUN)]


def preset(values, mode=None, **extra):
    return {"values": values, "mode": mode, **extra}


EXISTING = json.dumps({
    "MSI3BC6": {
        "Film": preset({"16": 30, "18": 60, "22": 40, "24": 41, "26": 42, "135": 70, "108": 45}, 7),
        "Vivid": preset({"16": 90, "22": 10}, 77),
        "Plain": preset({"16": 25, "18": 35, "22": 60, "24": 61, "26": 62}, None),
        "Old": {"values": {"16": 11, "22": 22}},
        "Éàč 夜 🌙": preset({"16": 5.9, "18": "44", "98": True}, 5.0, note="kept", ratio=1e-07),
        "x&y \"q\" \\": preset({"16": 101}, 12),
        "Wrong code": preset({"16": 200, "20": 4, "141": 1}, 1),
    },
    "GSM59F1": {"Desk": preset({"16": 55, "22": 45, "24": 46, "26": 47}, 11)},
    "OTHER": {"kept": preset({"16": 123456789012345678901234567890}, -1, big=1e16, odd=[[], {}, None])},
}, indent=2, ensure_ascii=False)

SAVED = json.dumps({"MSI3BC6": {f"p{i}": preset({"16": i}, 5) for i in range(1, 8)}}, indent=4)


def scripted():
    def scenario(name, monitors, actions, file=None, tray_start=False):
        return {"name": name, "tray": tray_start, "monitors": monitors, "file": file, "actions": actions}

    yield scenario("sliders", [msi()], steps(
        ["slider", 16, 40], ["slider", 16, 40], ["slider", 16, 0], ["slider", 16, 100],
        ["slider", 18, 63], ["slider", 98, 12], ["slider", 22, 51], ["slider", 24, 52], ["slider", 26, 53],
        ["wheel", 16, 1], ["wheel", 16, -1], ["wheel", 16, -1], ["wheel", 98, 1], ["wheel", 26, -1],
        ["slider", 16, 2], ["wheel", 16, -1], ["wheel", 16, -1],
        ["click", "Night"], ["click", "Indoor"], ["click", "Day"], ["click", "Max"], ["click", "Max"]))

    yield scenario("msi_modes", [msi()], steps(
        *[["pick_mode", i] for i in range(8)], ["pick_mode", 2], ["pick_mode", 2],
        ["pick_mode", 0], ["click", "Back to standard"], ["click", "Back to standard"]))

    for name, device_ in (("msi", msi), ("lg", lg)):
        yield scenario(f"extremes_{name}", [device_()], steps(
            ["click", "Back to standard"],
            ["click", "Extra dim"], ["click", "Boost"], ["click", "Colours 50"], ["click", "Back to standard"],
            ["click", "Colours 50"], ["click", "Back to standard"],
            ["slider", 16, 33], ["click", "Boost"], ["click", "Extra dim"], ["click", "Back to standard"]))
        # two clicks before the worker gets there: only the later one is done
        yield scenario(f"extremes_hurried_{name}", [device_()], [
            RUN, ["click", "Extra dim"], ["click", "Boost"], RUN,
            ["click", "Extra dim"], ["slider", 16, 9], ["click", "Back to standard"], RUN])

    yield scenario("custom_mode", [msi()], steps(
        ["slider", 22, 60], ["click", "More settings"], ["click", "Back to standard"],
        ["click", "More settings"], ["slider", 24, 40], ["click", "Back to standard"],
        ["slider", 12, 90], ["click", "More settings"], ["click", "More settings"]))

    yield scenario("more_settings", [msi()], steps(
        ["click", "More settings"], ["slider", 135, 80], ["wheel", 135, 1], ["slider", 12, 20],
        ["wheel", 12, -1], ["slider", 108, 10], ["slider", 110, 11], ["slider", 112, 12],
        ["click", "Mute monitor audio"], ["click", "More settings"], ["click", "More settings"],
        ["click", "Mute monitor audio"], ["click", "Back to standard"], ["slider", 12, 140]))

    yield scenario("unknown_modes", [plain(), no_mode(), odd()], steps(
        ["click", "Back to standard"], ["pick_mode", 0], ["click", "More settings"],
        ["pick_monitor", 1], ["click", "Extra dim"], ["slider", 22, 3], ["pick_monitor", 2],
        ["wheel", 16, -1], ["wheel", 16, 1], ["click", "Night"], ["click", "Extra dim"],
        ["slider", 22, 200], ["click", "Back to standard"], ["pick_monitor", 0], ["slider", 16, 4],
        ["pick_monitor", 9]))

    yield scenario("presets_msi", [msi()], steps(
        ["save", "Work", True], ["save", "  ", True], ["save", "", True],
        ["slider", 22, 66], ["save", "Warm", True], ["slider", 16, 20], ["save", "Work", False],
        ["save", "Work", True], ["save", "  a very long preset name indeed  ", True],
        ["save", "Éàč 夜 🌙", True], ["save", "x&y \"q\" \\", True],
        ["click", "Day"], ["preset", 0], ["preset", 1], ["click", "Back to standard"], ["preset", 1],
        ["pick_mode", 0], ["save", "Mode 1", True], ["pick_mode", 3], ["save", "Mode 6", True],
        ["preset", 5], ["preset", 6], ["click", "More settings"], ["preset", 5],
        ["delete", 0, False], ["delete", 0, True], ["delete", 2, True], ["delete", 9, True]))

    yield scenario("presets_lg", [lg()], steps(
        ["save", "Desk", True], ["click", "Extra dim"], ["save", "Dim", True], ["preset", 0],
        ["preset", 1], ["click", "Back to standard"], ["preset", 1], ["delete", 0, True],
        ["delete", 0, True]))

    yield scenario("presets_existing", [msi(), lg()], steps(
        *[["preset", i] for i in range(7)], ["save", "Film", True], ["save", "New", True],
        ["delete", 1, True], ["pick_monitor", 1], ["preset", 0], ["save", "Desk", True],
        ["pick_monitor", 0], ["preset", 2]), file=EXISTING)

    yield scenario("presets_partial", [no_mode(), plain()], steps(
        ["save", "Levels", True], ["slider", 22, 7], ["preset", 0], ["pick_monitor", 1],
        ["save", "Nope", True], ["pick_monitor", 0], ["preset", 0]))

    yield scenario("presets_hurried", [msi()], [
        RUN, ["save", "one", True], ["save", "two", True], RUN,
        ["preset", 0], ["preset", 0], ["save", "three", True], RUN,
        ["save", "four", True], ["pick_monitor", 0], RUN,
        ["delete", 0, True], ["preset", 0], RUN,
        ["preset", 0], ["work"], ["click", "Extra dim"], ["work"], ["pump"], RUN])

    yield scenario("presets_damaged", [msi()], steps(
        ["click", "More settings"], ["save", "x", True], ["slider", 16, 1],
        ["fake", "file", "{not json"], ["click", "More settings"], ["save", "y", True],
        ["fake", "file", "\ufeff{}"], ["click", "More settings"],
        ["fake", "file_hex", "7b22fffe227d"], ["click", "More settings"],
        ["fake", "file", "{}"], ["click", "More settings"], ["save", "z", True],
        ["fake", "file", None], ["preset", 0], ["delete", 0, True], ["click", "More settings"]),
        file='{"MSI3BC6": {"a": ')

    yield scenario("presets_many", [msi()], steps(
        *[["preset", i] for i in (6, 3, 0)], ["delete", 3, True], ["save", "p8", True]), file=SAVED)

    yield scenario("failures", [msi()], [
        RUN, ["fake", "fail_get", 0, 16, 2], ["save", "retried", True], RUN,
        ["fake", "fail_get", 0, 16, -1], ["save", "lost", True], RUN,
        ["fake", "fail_get", 0, 16, 0], ["pick_monitor", 0], RUN,
        ["fake", "fail_set", 0, 16, 2], ["slider", 16, 44], RUN,
        ["fake", "fail_set", 0, 16, -1], ["slider", 16, 45], RUN, ["save", "kept", True], RUN,
        ["slider", 16, 46], RUN, ["preset", 1], RUN,
        ["fake", "fail_set", 0, 16, 0], ["fake", "ignore", 0, 18, True], ["fake", "ignore", 0, 135, True],
        ["fake", "ignore", 0, 20, True], ["slider", 18, 3], ["slider", 22, 3], RUN,
        ["save", "after", True], RUN, ["fake", "value", 0, 18, 99], ["fake", "value", 0, 135, 98],
        ["fake", "value", 0, 20, 4], ["preset", 2], RUN,
        ["fake", "fail_get", 0, 20, -1], ["slider", 22, 4], RUN, ["preset", 2], RUN,
        ["fake", "fail_get", 0, 22, -1], ["pick_monitor", 0], RUN, ["click", "Back to standard"], RUN])

    yield scenario("coalescing", [msi()], [
        ["slider", 16, 1], ["work"], ["work"], ["pump"],
        ["slider", 16, 2], ["slider", 18, 3], ["slider", 16, 4], ["slider", 22, 5], ["slider", 24, 6],
        ["slider", 22, 7], RUN,
        ["slider", 22, 8], ["work"], ["slider", 24, 9], ["work"], ["work"], ["pump"], ["work"], RUN,
        ["slider", 16, 10], ["pick_monitor", 0], ["pick_monitor", 0], ["work"], ["work"], ["work"], RUN,
        ["slider", 22, 11], ["click", "Refresh"], RUN,
        ["click", "Extra dim"], ["slider", 16, 12], ["work"], ["slider", 16, 13], ["work"], RUN])

    yield scenario("two_monitors", [lg(), msi()], [
        RUN, ["pick_monitor", 1], RUN, ["pick_monitor", 0], ["pick_monitor", 1], ["work"], ["pump"], RUN,
        ["pick_monitor", 1], ["work"], ["pick_monitor", 0], ["pump"], RUN,
        ["click", "Refresh"], RUN, ["fake", "connected", 1, False], ["click", "Refresh"], RUN,
        ["fake", "connected", 0, False], ["click", "Refresh"], RUN, ["pick_monitor", 0], RUN,
        ["tray_left"], RUN, ["tray_left"], ["fake", "connected", 1, True], ["tray_open"], RUN,
        ["click", "Refresh"], RUN])

    yield scenario("twins", [msi(), msi()], steps(
        ["pick_monitor", 1], ["click", "Extra dim"], ["pick_monitor", 0], ["click", "Back to standard"],
        ["save", "both", True], ["pick_monitor", 1], ["delete", 0, True], ["tray_left"],
        ["flyout_x", 0, 100], ["flyout_x", 1, 200], ["tray_open"]))

    yield scenario("no_monitors", [], steps(
        ["click", "Refresh"], ["pick_monitor", 0], ["tray_left"], ["flyout_wheel", 0, 1], ["escape"],
        ["tray_open"]))

    yield scenario("silent_monitor", [dead(), plain()], steps(
        ["click", "Refresh"], ["tray_left"], ["flyout_x", 1, 100], ["focus_lost"], ["pick_monitor", 1],
        ["pick_monitor", 0]))

    xs = [0, 20, 34, 35, 36, 100, 135, 161, 162, 214, 287, 288, 327]
    yield scenario("flyout", [msi(), lg(), odd()], steps(
        ["tray_left"], *[["flyout_x", 0, x] for x in xs], ["flyout_x", 1, 90], ["flyout_x", 2, 300],
        ["flyout_wheel", 0, -1], ["flyout_wheel", 0, -1], ["flyout_wheel", 0, 1], ["flyout_wheel", 1, 1],
        ["flyout_x", 0, 34], ["flyout_wheel", 0, -1], ["tray_left"], ["tray_left"],
        ["wait", 399], ["tray_left"], ["wait", 1], ["tray_left"], ["escape"], ["wait", 500],
        ["tray_left"], ["tray_open"], ["wait", 500], ["close"], ["tray_left"], ["focus_lost"],
        ["wait", 500], ["tray_open"]))

    yield scenario("flyout_hurried", [msi()], [
        ["tray_left"], RUN, ["focus_lost"], ["wait", 500], ["tray_left"], ["tray_left"], ["wait", 500],
        ["tray_left"], RUN, ["flyout_x", 0, 40], ["flyout_x", 0, 60], ["flyout_x", 0, 80], ["work"],
        ["flyout_x", 0, 90], ["slider", 16, 2], ["flyout_x", 0, 91], RUN, ["focus_lost"], ["wait", 500],
        ["tray_left"], ["work"], ["focus_lost"], ["pump"], RUN])

    yield scenario("stale_handles", [msi(), lg()], steps(
        ["fake", "stale"], ["slider", 16, 5], ["tray_left"], ["flyout_x", 0, 200], ["escape"],
        ["wait", 500], ["tray_open"], ["slider", 16, 6], ["fake", "stale"], ["save", "gone", True],
        ["click", "Refresh"], ["fake", "fail_get", 0, 16, 4], ["tray_left"], ["focus_lost"]))

    yield scenario("tray_start", [msi()], steps(
        ["slider", 16, 12], ["tray_left"], ["flyout_wheel", 0, 1], ["tray_open"], ["slider", 16, 13],
        ["close"], ["tray_open"], ["save", "tray", True], ["preset", 0], ["delete", 0, True],
        ["wheel", 16, 1], ["pick_mode", 0], ["pick_monitor", 0]), tray_start=True)


# --- random scenarios -----------------------------------------------------

NAMES = ["a", "b", "Work", "Night", "Refresh", "  padded  ", "a very long preset name beyond the cut",
         "Éàč 夜", "🌙 late", "", "   ", 'qu"o\\te', "x&y", "\u00a0nbsp\u3000", "16", "values"]


def random_scenario(seed):
    """A scenario whose actions are chosen from whatever is on screen at the time."""
    rng = random.Random(seed)
    makers = [msi, msi, msi, lg, lg, plain, no_mode, odd, dead]
    monitors = [rng.choice(makers)() for _ in range(rng.choice([1, 1, 1, 2, 2, 3]))]
    file = rng.choice([None, None, "{}", EXISTING, SAVED])

    def actions(session):
        for _ in range(140):
            yield from choose(session, rng)

    return {"name": f"random_{seed:03}", "tray": rng.random() < 0.15, "monitors": monitors,
            "file": file}, actions


def choose(session, rng):
    app = session.app
    options = [(10, ["run"]), (3, ["work"]), (3, ["pump"]), (1, ["click", "Refresh"]),
               (2, ["tray_left"]), (1, ["tray_open"]), (1, ["close"]), (1, ["wait", rng.choice([50, 399, 400, 900])]),
               (1, ["pick_monitor", rng.randrange(3)])]
    codes = [code for code in app.scales if session.scale(code)]
    if codes:
        code = rng.choice(codes)
        top = int(float(session.scale(code).cget("to")))
        options += [(8, ["slider", code, rng.randint(0, top)]), (4, ["wheel", code, rng.choice([1, -1])])]
    for text in ("Night", "Indoor", "Day", "Max", "Extra dim", "Colours 50", "Boost", "Back to standard"):
        if session.button(text) and session.button(text).winfo_class() == "TButton":
            options.append((1, ["click", text]))
    if session.button("More settings"):
        options.append((2, ["click", "More settings"]))
    if session.button("Mute monitor audio"):
        options.append((2, ["click", "Mute monitor audio"]))
    for box in session.body("TCombobox"):
        options.append((3, ["pick_mode", rng.randrange(8)]))
    if session.body("TEntry"):
        options.append((5, ["save", rng.choice(NAMES), rng.random() < 0.7]))
    presets = session.preset_buttons()
    if presets:
        options += [(5, ["preset", rng.randrange(len(presets))]),
                    (1, ["delete", rng.randrange(len(presets)), rng.random() < 0.7])]
    rows = session.flyout_rows()
    if app.flyout:
        options += [(2, ["focus_lost"]), (1, ["escape"])]
    if rows:
        row = rng.randrange(len(rows))
        options += [(5, ["flyout_x", row, rng.randrange(328)]), (3, ["flyout_wheel", row, rng.choice([1, -1])])]
    count = len(session.world.monitors)
    index = rng.randrange(count)
    codes = session.world.monitors[index]["codes"]
    if codes:
        code = int(rng.choice(list(codes)))
        kind = rng.choice(["fail_get", "fail_set"])
        options += [(1, ["fake", kind, index, code, rng.choice([1, 2, 5, -1])]),
                    (1, ["fake", kind, index, code, 0]),
                    (1, ["fake", "ignore", index, code, rng.random() < 0.6]),
                    (1, ["fake", "value", index, code, rng.randrange(12)])]
    if rng.random() < 0.15:
        options += [(1, ["fake", "stale"]), (1, ["fake", "connected", index, rng.random() < 0.6])]
    weights, actions = zip(*options)
    action = rng.choices(actions, weights)[0]
    yield action
    # mostly let the app catch up, so that there is something on screen to click
    if action[0] in ("click", "pick_monitor", "preset", "delete", "save", "pick_mode", "tray_open", "tray_left"):
        if rng.random() < 0.75:
            yield ["run"]


# --- preset files and bitmaps ---------------------------------------------

def random_json(rng, depth=0):
    def text():
        pools = [(32, 127), (0, 32), (127, 256), (0x400, 0x500), (0x2000, 0x2070), (0xD800, 0xE000),
                 (0xFFF0, 0x10000), (0x1F300, 0x1F600), (34, 35), (92, 93)]
        return "".join(chr(rng.randrange(*rng.choice(pools))) for _ in range(rng.randrange(8)))

    def number():
        kind = rng.randrange(5)
        if kind == 0:
            return rng.randrange(-300, 300)
        if kind == 1:
            return rng.choice([-1, 1]) * rng.getrandbits(rng.choice([31, 63, 64, 130]))
        if kind == 2:
            return struct.unpack("<d", rng.randbytes(8))[0]
        if kind == 3:
            return rng.choice([-1, 1]) * rng.randrange(1, 10 ** rng.randrange(1, 18)) * 10.0 ** rng.randrange(-25, 25)
        return rng.choice([0.0, -0.0, 0.1, 1e15, 1e16, 1e-4, 1e-5, 5e-324, 1.7976931348623157e308,
                           float("inf"), float("-inf"), float("nan")])

    kind = rng.randrange(8 if depth < 4 else 6)
    if kind < 2:
        return number()
    if kind < 4:
        return text()
    if kind == 4:
        return rng.choice([True, False, None])
    if kind in (5, 6) and depth < 4:
        return {text(): random_json(rng, depth + 1) for _ in range(rng.randrange(5))}
    return [random_json(rng, depth + 1) for _ in range(rng.randrange(5))]


DOCUMENTS = [
    "", " ", "{}", "[]", " {\r\n} ", "{\"a\":1,}", "[1,]", "01", "1.", ".5", "+1", "-", "--1", "1e", "1e+",
    "-0", "-0.0", "1E5", "1e400", "-1e400", "1e-400", "NaN", "Infinity", "-Infinity", "nan", "True",
    "\"\\x\"", "\"\t\"", "\"a\rb\"", "\"\\u12\"", "\"\\ud83d\\ude00\"", "\"\\ud800\"", "\"\\/\"",
    "{\"a\":1,\"b\":2,\"a\":3}", "{1:2}", "{\"a\" 1}", "[1 2]", "{} {}", "\ufeff{}", "nullx", "'a'",
    "{\"MSI3BC6\":{}}", EXISTING, SAVED, "[" * 50 + "]" * 50, "12345678901234567890123456789012345",
    "\u00a0{}", "\f{}", "{\"é\":\"夜🌙\u007f\u2028\"}",
]


def write_json_cases(out):
    """What load_presets followed by save_presets makes of each document."""
    rng = random.Random(1)
    documents = [d.encode("utf-8") for d in DOCUMENTS] + [b"\xff\xfe{}", b"{\"a\":\"\xc3\"}"]
    for _ in range(1500):
        ascii_only = rng.random() < 0.5
        text = json.dumps(random_json(rng), indent=rng.choice([None, 0, 2, 4]), ensure_ascii=ascii_only)
        try:
            documents.append(text.encode("utf-8"))
        except UnicodeEncodeError:  # lone surrogates can only be written escaped
            documents.append(json.dumps(json.loads(text)).encode("utf-8"))
    store = out / "scratch.json"
    mc.STORE = store
    for number, document in enumerate(documents):
        store.write_bytes(document)
        try:
            mc.save_presets(mc.load_presets())
            (out / f"{number:04}.out").write_bytes(store.read_bytes())
        except ValueError:
            (out / f"{number:04}.err").write_bytes(b"")
        (out / f"{number:04}.in").write_bytes(document)
    store.unlink()


def write_bitmaps(out):
    captured = []
    tray.user32.CreateIconFromResourceEx = lambda data, *_a: captured.append(data)
    for size in (16, 32, 48, 64):
        tray.sun_icon(size)
        (out / f"icon_{size}.bin").write_bytes(captured[-1])
    root = tk.Tk()
    for k in (1, 1.25, 1.5, 1.75, 2, 2.5, 3):
        size = round(22 * k)
        for inner in (5.5 * k, 7 * k):
            image = flyout._knob(root, size, inner)
            pixels = bytes(int(c) for y in range(size) for x in range(size) for c in image.get(x, y))
            (out / f"knob_{size}_{round(inner * 1000)}.bin").write_bytes(pixels)
    root.destroy()


def main():
    out = pathlib.Path(sys.argv[1]).resolve()
    for folder in ("scenarios", "json", "draw"):
        (out / folder).mkdir(parents=True, exist_ok=True)
    write_bitmaps(out / "draw")
    write_json_cases(out / "json")
    only = sys.argv[2:]
    with tempfile.TemporaryDirectory() as folder:
        cases = [(s, s.pop("actions")) for s in scripted()]
        cases += [random_scenario(seed) for seed in range(80)]
        for scenario, actions in cases:
            if only and scenario["name"] not in only:
                continue
            session = Session(scenario, folder)
            done = session.run(actions)
            base = out / "scenarios" / scenario["name"]
            base.with_suffix(".json").write_text(json.dumps({**scenario, "actions": done}), encoding="utf-8")
            base.with_suffix(".trace").write_bytes(("\n".join(session.world.trace) + "\n").encode("utf-8"))
    print(f"wrote {len(cases)} scenarios to {out}")


if __name__ == "__main__":
    main()
