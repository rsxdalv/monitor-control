# Monitor Control

A small Windows app that adjusts monitors over DDC/CI: brightness, contrast, colour levels, colour mode, volume and saved presets, with a brightness popup in the tray.

## Download

Get `MonitorControl.exe` from the latest entry under [Releases](../../releases) and run it. It needs nothing installed. It is not code signed, so SmartScreen may ask: *More info* → *Run anyway*. `MonitorControl.exe --tray` starts hidden in the tray.

Presets are kept in `~/.monitor_control_presets.json`, the same file the Python version uses.

Tested with an MSI G242L E14. The MSI colour mode table was measured on that monitor.

## The two versions

The app was written in Python (`monitor_control.pyw`, `ddc.py`, `tray.py`, `flyout.py`; run with `pythonw monitor_control.pyw`, Python 3.13, no extra packages) and ported to Rust (`src/`).

`tests/reference/generate.py` starts the real Python app on top of a fake monitor, performs scripted and random user actions on its real widgets, and records every monitor call, sleep, dialog, preset file and screen of text. `tests/equivalence.rs` performs the same actions on the Rust app, both on its controller and on its real windows, and requires the same bytes. GitHub Actions runs both on Windows and builds the `.exe`; nothing needs compiling on your own PC.

A change in behaviour therefore has to be made in both versions, or the build fails.
