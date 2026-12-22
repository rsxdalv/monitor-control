"""Windows 11 style pieces for the tray popup."""
import ctypes
import tkinter as tk

BG, TEXT, TRACK, ACCENT, KNOB, EDGE = "#2c2c2c", "#ffffff", "#9d9d9d", "#4cc2ff", "#454545", "#454545"
FONT = ("Segoe UI", 9)
ICON_FONT = ("Segoe Fluent Icons", 12)
BRIGHTNESS = "\ue706"


def _rgb(colour):
    return [int(colour[i:i + 2], 16) for i in (1, 3, 5)]


def _knob(master, size, inner):
    """A smooth two-tone circle. Tk does not anti-alias shapes, so sample each pixel."""
    image = tk.PhotoImage(master=master, width=size, height=size)
    bg, ring, dot = _rgb(BG), _rgb(KNOB), _rgb(ACCENT)
    centre, outer, n = size / 2, size / 2 - 0.5, 4
    rows = []
    for y in range(size):
        row = []
        for x in range(size):
            total = [0, 0, 0]
            for i in range(n * n):
                dx, dy = x + (i % n + 0.5) / n - centre, y + (i // n + 0.5) / n - centre
                r = (dx * dx + dy * dy) ** 0.5
                colour = dot if r <= inner else ring if r <= outer else bg
                total = [t + c for t, c in zip(total, colour)]
            row.append("#%02x%02x%02x" % tuple(t // (n * n) for t in total))
        rows.append("{" + " ".join(row) + "}")
    image.put(" ".join(rows))
    return image


class Slider(tk.Canvas):
    """Icon, track with a filled part, round knob, value. Calls on_change(value)."""

    def __init__(self, master, value, top, on_change, width=328):
        k = self.k = master.winfo_fpixels("1i") / 96  # display scaling
        super().__init__(master, width=round(width * k), height=round(32 * k), bg=BG,
                         highlightthickness=0, borderwidth=0, cursor="hand2")
        self.top, self.on_change = top, on_change
        self.value = max(0, min(top, value))
        self.left, self.right, self.middle = 34 * k, (width - 40) * k, 16 * k
        size = round(22 * k)
        self.knobs = _knob(self, size, 5.5 * k), _knob(self, size, 7 * k)
        self.create_text(10 * k, self.middle, text=BRIGHTNESS, font=ICON_FONT, fill=TEXT)
        line = {"width": 4 * k, "capstyle": "round"}
        self.create_line(self.left, self.middle, self.right, self.middle, fill=TRACK, **line)
        self.filled = self.create_line(0, 0, 0, 0, fill=ACCENT, **line)
        self.knob = self.create_image(0, 0, image=self.knobs[0])
        self.number = self.create_text(width * k - 2 * k, self.middle, anchor="e", font=FONT, fill=TEXT)
        self.draw()
        self.bind("<Button-1>", self.drag)
        self.bind("<B1-Motion>", self.drag)
        self.bind("<MouseWheel>", self.wheel)
        self.bind("<Enter>", lambda _e: self.itemconfigure(self.knob, image=self.knobs[1]))
        self.bind("<Leave>", lambda _e: self.itemconfigure(self.knob, image=self.knobs[0]))

    def draw(self):
        x = self.left + (self.right - self.left) * self.value / self.top
        self.coords(self.filled, self.left, self.middle, x, self.middle)
        self.coords(self.knob, x, self.middle)
        self.itemconfigure(self.number, text=str(self.value))

    def set(self, value):
        value = max(0, min(self.top, round(value)))
        if value != self.value:
            self.value = value
            self.draw()
            self.on_change(value)

    def drag(self, event):
        self.set((event.x - self.left) / (self.right - self.left) * self.top)

    def wheel(self, event):
        self.set(self.value + (5 if event.delta > 0 else -5))


def round_corners(window):
    """Ask Windows 11 for rounded corners and a thin border; older Windows ignores it."""
    ctypes.windll.user32.GetAncestor.restype = ctypes.c_void_p
    hwnd = ctypes.c_void_p(ctypes.windll.user32.GetAncestor(window.winfo_id(), 2))
    for attribute, value in ((33, 2), (34, int(EDGE[5:7] + EDGE[3:5] + EDGE[1:3], 16))):
        data = ctypes.c_int(value)
        ctypes.windll.dwmapi.DwmSetWindowAttribute(hwnd, attribute, ctypes.byref(data), 4)
