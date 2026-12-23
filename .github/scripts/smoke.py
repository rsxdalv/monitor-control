"""Starts the real release .exe and watches it: tray start, single instance, idle cost.

The build machine has no monitor that speaks DDC/CI, so this says nothing about monitor control.
"""
import ctypes
import subprocess
import sys
import time
from ctypes import wintypes as W

IDLE_SECONDS = 30
user32 = ctypes.WinDLL("user32")
kernel32 = ctypes.WinDLL("kernel32")
psapi = ctypes.WinDLL("psapi")
user32.FindWindowW.restype = W.HWND
user32.IsWindowVisible.argtypes = [W.HWND]
kernel32.GetProcessTimes.argtypes = [W.HANDLE] + [ctypes.POINTER(W.FILETIME)] * 4


class Memory(ctypes.Structure):
    _fields_ = [("cb", W.DWORD), ("PageFaultCount", W.DWORD)] + [
        (name, ctypes.c_size_t) for name in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
            "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
            "PrivateUsage")]


psapi.GetProcessMemoryInfo.argtypes = [W.HANDLE, ctypes.POINTER(Memory), W.DWORD]


def cpu_seconds(process):
    created, exited, kernel, user = (W.FILETIME() for _ in range(4))
    assert kernel32.GetProcessTimes(int(process._handle), *map(ctypes.byref, (created, exited, kernel, user)))
    return sum((t.dwHighDateTime << 32 | t.dwLowDateTime) for t in (kernel, user)) / 1e7


def wait_for(what, condition, seconds=15):
    deadline = time.time() + seconds
    while not condition():
        assert time.time() < deadline, f"timed out waiting for {what}"
        time.sleep(0.1)


exe = sys.argv[1]
tray = lambda: user32.FindWindowW("MonitorControlTray", None)
panel = lambda: user32.FindWindowW("MonitorControlPanel", None)
assert not tray(), "something is already running"
app = subprocess.Popen([exe, "--tray"])
try:
    wait_for("the tray window", tray)
    time.sleep(3)
    assert app.poll() is None, "it exited"
    assert not user32.IsWindowVisible(panel()), "--tray must start with the panel hidden"

    before = cpu_seconds(app)
    time.sleep(IDLE_SECONDS)
    used = cpu_seconds(app) - before
    memory = Memory(cb=ctypes.sizeof(Memory))
    assert psapi.GetProcessMemoryInfo(int(app._handle), ctypes.byref(memory), memory.cb)
    print(f"idle CPU time over {IDLE_SECONDS} s: {used * 1000:.0f} ms")
    print(f"working set {memory.WorkingSetSize / 2**20:.1f} MiB, private {memory.PrivateUsage / 2**20:.1f} MiB")
    assert used < 0.2, "it is not idle when idle"

    second = subprocess.run([exe], timeout=15)
    assert second.returncode == 0, "the second copy should just leave"
    wait_for("the panel to open", lambda: user32.IsWindowVisible(panel()))
    assert app.poll() is None
    print("tray start, single instance and reopening work")
finally:
    app.kill()
