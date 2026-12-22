"""A notification-area (tray) icon using only the Windows API."""
import ctypes
import math
import struct
import threading
from ctypes import wintypes as W

CLASS_NAME = "MonitorControlTray"
WM_TRAY, WM_SHOWPANEL = 0x8001, 0x8002
WM_LBUTTONUP, WM_RBUTTONUP = 0x0202, 0x0205
NIM_ADD, NIM_DELETE = 0, 2

user32 = ctypes.WinDLL("user32", use_last_error=True)
shell32 = ctypes.WinDLL("shell32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

LRESULT = ctypes.c_ssize_t
WNDPROC = ctypes.WINFUNCTYPE(LRESULT, W.HWND, W.UINT, W.WPARAM, W.LPARAM)


class WNDCLASSW(ctypes.Structure):
    _fields_ = [("style", W.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                ("cbWndExtra", ctypes.c_int), ("hInstance", W.HINSTANCE), ("hIcon", W.HICON),
                ("hCursor", W.HANDLE), ("hbrBackground", W.HBRUSH), ("lpszMenuName", W.LPCWSTR),
                ("lpszClassName", W.LPCWSTR)]


class NOTIFYICONDATAW(ctypes.Structure):
    _fields_ = [("cbSize", W.DWORD), ("hWnd", W.HWND), ("uID", W.UINT), ("uFlags", W.UINT),
                ("uCallbackMessage", W.UINT), ("hIcon", W.HICON), ("szTip", W.WCHAR * 128),
                ("dwState", W.DWORD), ("dwStateMask", W.DWORD), ("szInfo", W.WCHAR * 256),
                ("uVersion", W.UINT), ("szInfoTitle", W.WCHAR * 64), ("dwInfoFlags", W.DWORD),
                ("guidItem", ctypes.c_byte * 16), ("hBalloonIcon", W.HICON)]


kernel32.GetModuleHandleW.restype = W.HMODULE
kernel32.GetModuleHandleW.argtypes = [W.LPCWSTR]
user32.DefWindowProcW.restype = LRESULT
user32.DefWindowProcW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
user32.RegisterClassW.argtypes = [ctypes.POINTER(WNDCLASSW)]
user32.CreateWindowExW.restype = W.HWND
user32.CreateWindowExW.argtypes = [W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD] + [ctypes.c_int] * 4 + [
    W.HWND, W.HMENU, W.HINSTANCE, W.LPVOID]
user32.FindWindowW.restype = W.HWND
user32.FindWindowW.argtypes = [W.LPCWSTR, W.LPCWSTR]
user32.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
user32.GetMessageW.argtypes = [ctypes.POINTER(W.MSG), W.HWND, W.UINT, W.UINT]
user32.DispatchMessageW.argtypes = [ctypes.POINTER(W.MSG)]
user32.CreatePopupMenu.restype = W.HMENU
user32.AppendMenuW.argtypes = [W.HMENU, W.UINT, ctypes.c_size_t, W.LPCWSTR]
user32.TrackPopupMenu.argtypes = [W.HMENU, W.UINT, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                  W.HWND, ctypes.c_void_p]
user32.DestroyMenu.argtypes = [W.HMENU]
user32.SetForegroundWindow.argtypes = [W.HWND]
user32.CreateIconFromResourceEx.restype = W.HICON
user32.CreateIconFromResourceEx.argtypes = [ctypes.c_char_p, W.DWORD, W.BOOL, W.DWORD,
                                            ctypes.c_int, ctypes.c_int, W.UINT]
shell32.Shell_NotifyIconW.argtypes = [W.DWORD, ctypes.POINTER(NOTIFYICONDATAW)]


def sun_icon(size=32):
    """An amber sun, built in memory."""
    centre = (size - 1) / 2
    pixels = bytearray()
    for y in range(size - 1, -1, -1):  # bitmaps are stored bottom row first
        for x in range(size):
            dx, dy = x - centre, y - centre
            r = math.hypot(dx, dy)
            to_ray = abs((math.degrees(math.atan2(dy, dx)) + 22.5) % 45 - 22.5)
            lit = r <= size * 0.23 or (size * 0.32 <= r <= size * 0.49 and r * math.radians(to_ray) <= 1.8)
            pixels += bytes((40, 185, 255, 255)) if lit else bytes(4)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    data = header + bytes(pixels) + bytes(size * 4)
    return user32.CreateIconFromResourceEx(data, len(data), True, 0x00030000, size, size, 0)


def show_running_instance():
    """If the app is already running, ask it to open its panel and return True."""
    hwnd = user32.FindWindowW(CLASS_NAME, None)
    if hwnd:
        user32.PostMessageW(hwnd, WM_SHOWPANEL, 0, 0)
    return bool(hwnd)


class TrayIcon(threading.Thread):
    """Left click calls on_click; right click shows `menu`, a list of (text, callback).

    Callbacks run on this thread, so they should only hand work to the UI thread.
    """

    def __init__(self, tip, on_click, on_show, menu):
        super().__init__(daemon=True)
        self.tip, self.on_click, self.on_show, self.menu = tip, on_click, on_show, menu
        self.data = None
        self.start()

    def run(self):
        self.proc = WNDPROC(self.handle)  # kept on self so it is not garbage collected
        self.restarted = user32.RegisterWindowMessageW("TaskbarCreated")
        instance = kernel32.GetModuleHandleW(None)
        cls = WNDCLASSW(lpfnWndProc=self.proc, hInstance=instance, lpszClassName=CLASS_NAME)
        user32.RegisterClassW(ctypes.byref(cls))
        self.hwnd = user32.CreateWindowExW(0, CLASS_NAME, CLASS_NAME, 0, 0, 0, 0, 0,
                                           None, None, instance, None)
        self.data = NOTIFYICONDATAW(cbSize=ctypes.sizeof(NOTIFYICONDATAW), hWnd=self.hwnd, uID=1,
                                    uFlags=0x1 | 0x2 | 0x4, uCallbackMessage=WM_TRAY,
                                    hIcon=sun_icon(), szTip=self.tip)
        shell32.Shell_NotifyIconW(NIM_ADD, ctypes.byref(self.data))
        msg = W.MSG()
        while user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
            user32.DispatchMessageW(ctypes.byref(msg))

    def handle(self, hwnd, message, wparam, lparam):
        if message == WM_TRAY and lparam == WM_LBUTTONUP:
            user32.SetForegroundWindow(hwnd)  # lets the popup take focus
            self.on_click()
        elif message == WM_TRAY and lparam == WM_RBUTTONUP:
            self.popup()
        elif message == WM_SHOWPANEL:
            self.on_show()
        elif message == self.restarted:  # Explorer restarted: add the icon again
            shell32.Shell_NotifyIconW(NIM_ADD, ctypes.byref(self.data))
        return user32.DefWindowProcW(hwnd, message, wparam, lparam)

    def popup(self):
        menu = user32.CreatePopupMenu()
        for i, (text, _) in enumerate(self.menu, 1):
            user32.AppendMenuW(menu, 0, i, text)
        point = W.POINT()
        user32.GetCursorPos(ctypes.byref(point))
        user32.SetForegroundWindow(self.hwnd)  # so the menu closes when clicking elsewhere
        choice = user32.TrackPopupMenu(menu, 0x100 | 0x2, point.x, point.y, 0, self.hwnd, None)
        user32.DestroyMenu(menu)
        if choice:
            self.menu[choice - 1][1]()

    def remove(self):
        if self.data:
            shell32.Shell_NotifyIconW(NIM_DELETE, ctypes.byref(self.data))
