"""Minimal DDC/CI access on Windows (dxva2.dll). Run directly for a read-only probe."""
import ctypes
import time
from ctypes import wintypes as W

user32 = ctypes.WinDLL("user32", use_last_error=True)
dxva2 = ctypes.WinDLL("dxva2", use_last_error=True)


class MONITORINFOEXW(ctypes.Structure):
    _fields_ = [("cbSize", W.DWORD), ("rcMonitor", W.RECT), ("rcWork", W.RECT),
                ("dwFlags", W.DWORD), ("szDevice", W.WCHAR * 32)]


class DISPLAY_DEVICEW(ctypes.Structure):
    _fields_ = [("cb", W.DWORD), ("DeviceName", W.WCHAR * 32), ("DeviceString", W.WCHAR * 128),
                ("StateFlags", W.DWORD), ("DeviceID", W.WCHAR * 128), ("DeviceKey", W.WCHAR * 128)]


class PHYSICAL_MONITOR(ctypes.Structure):
    _pack_ = 1
    _fields_ = [("handle", W.HANDLE), ("description", W.WCHAR * 128)]


MONITORENUMPROC = ctypes.WINFUNCTYPE(W.BOOL, W.HMONITOR, W.HDC, ctypes.POINTER(W.RECT), W.LPARAM)

user32.EnumDisplayMonitors.argtypes = [W.HDC, ctypes.c_void_p, MONITORENUMPROC, W.LPARAM]
user32.GetMonitorInfoW.argtypes = [W.HMONITOR, ctypes.POINTER(MONITORINFOEXW)]
user32.EnumDisplayDevicesW.argtypes = [W.LPCWSTR, W.DWORD, ctypes.POINTER(DISPLAY_DEVICEW), W.DWORD]
dxva2.GetNumberOfPhysicalMonitorsFromHMONITOR.argtypes = [W.HMONITOR, ctypes.POINTER(W.DWORD)]
dxva2.GetPhysicalMonitorsFromHMONITOR.argtypes = [W.HMONITOR, W.DWORD, ctypes.POINTER(PHYSICAL_MONITOR)]
dxva2.DestroyPhysicalMonitor.argtypes = [W.HANDLE]
dxva2.GetCapabilitiesStringLength.argtypes = [W.HANDLE, ctypes.POINTER(W.DWORD)]
dxva2.CapabilitiesRequestAndCapabilitiesReply.argtypes = [W.HANDLE, ctypes.c_char_p, W.DWORD]
dxva2.GetVCPFeatureAndVCPFeatureReply.argtypes = [W.HANDLE, W.BYTE, ctypes.c_void_p,
                                                 ctypes.POINTER(W.DWORD), ctypes.POINTER(W.DWORD)]
dxva2.SetVCPFeature.argtypes = [W.HANDLE, W.BYTE, W.DWORD]


class Monitor:
    def __init__(self, handle, hardware_id):
        self.handle = handle
        self.hardware_id = hardware_id  # e.g. "MSI3BC6"

    def get(self, code, tries=4):
        """Return (current, maximum) for a VCP code, or None if it does not answer."""
        cur, top = W.DWORD(), W.DWORD()
        for _ in range(tries):
            if dxva2.GetVCPFeatureAndVCPFeatureReply(self.handle, code, None,
                                                     ctypes.byref(cur), ctypes.byref(top)):
                return cur.value, top.value
            time.sleep(0.06)
        return None

    def set(self, code, value, tries=3):
        for _ in range(tries):
            if dxva2.SetVCPFeature(self.handle, code, int(value)):
                return True
            time.sleep(0.06)
        return False

    def capabilities(self):
        size = W.DWORD()
        for _ in range(3):
            if dxva2.GetCapabilitiesStringLength(self.handle, ctypes.byref(size)) and size.value:
                buf = ctypes.create_string_buffer(size.value)
                if dxva2.CapabilitiesRequestAndCapabilitiesReply(self.handle, buf, size.value):
                    return buf.value.decode("ascii", "replace")
            time.sleep(0.2)
        return None

    def close(self):
        dxva2.DestroyPhysicalMonitor(self.handle)


def monitors():
    found = []

    def callback(hmon, _hdc, _rect, _param):
        info = MONITORINFOEXW(cbSize=ctypes.sizeof(MONITORINFOEXW))
        user32.GetMonitorInfoW(hmon, ctypes.byref(info))
        dev = DISPLAY_DEVICEW(cb=ctypes.sizeof(DISPLAY_DEVICEW))
        hardware_id = ""
        if user32.EnumDisplayDevicesW(info.szDevice, 0, ctypes.byref(dev), 1):
            parts = dev.DeviceID.split("#")
            hardware_id = parts[1] if len(parts) > 1 else dev.DeviceID
        count = W.DWORD()
        if dxva2.GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, ctypes.byref(count)):
            array = (PHYSICAL_MONITOR * count.value)()
            if dxva2.GetPhysicalMonitorsFromHMONITOR(hmon, count.value, array):
                found.extend(Monitor(m.handle, hardware_id) for m in array)
        return True

    user32.EnumDisplayMonitors(None, None, MONITORENUMPROC(callback), 0)
    return found


if __name__ == "__main__":
    for mon in monitors():
        print(f"== {mon.hardware_id}")
        print("capabilities:", mon.capabilities())
        for code in range(256):
            reply = mon.get(code, tries=1)
            if reply:
                print(f"  0x{code:02X} current={reply[0]} max={reply[1]}")
        mon.close()
