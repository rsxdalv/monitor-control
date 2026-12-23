# Task: rewrite this app in Rust

Rewrite `monitor_control.pyw`, `ddc.py`, `tray.py` and `flyout.py` in Rust as one self-contained Windows `.exe`. The owner will not compile anything on their PC: they only download the finished `.exe`, so all building and testing happens in the cloud.

## Deliver

1. A Rust crate with the same behaviour as the Python app. Read the four Python files for the full behaviour and drop no features: main panel (monitor picker, Refresh, On top, sliders, colour mode picker, Back to standard, Night/Indoor/Day/Max, Extra dim / Colours 50 / Boost, presets with save, apply, delete and replace confirmation, and the More settings section: sharpness, colour temperature, black levels, mute, each shown only if the monitor answers), tray icon with right-click menu, Windows 11 style brightness popup, hide to tray on close, `--tray`, single instance (keep the window class name `MonitorControlTray`), and re-enumerating monitors when handles go stale.
2. Byte-level equivalence with the Python version, proven by a test. For a scripted list of user actions against a fake monitor, the ordered list of monitor calls (get/set, VCP code, value) from Python and from Rust must be byte-identical, and so must the preset file written to `~/.monitor_control_presets.json`. Existing preset files must load unchanged. Generate the reference traces by running the Python code, not from a reading of it; it uses `ctypes.WinDLL`, so do that on a Windows runner. Cover the MSI read/write colour mode table and custom mode handling.
3. A GitHub Actions workflow on `windows-latest` that runs the tests, builds a release `.exe` with a statically linked CRT, and uploads it as an artifact and as a pre-release asset with its SHA-256.

## Notes

- Prefer the `windows` or `windows-sys` crate with native Win32 UI over a heavy UI framework. The point is low memory and near-zero idle CPU; the Python version polls every 50 ms, so do not copy that.
- The app was tried on a real MSI G242L E14. The MSI colour mode table was measured on that monitor, so copy it exactly instead of following the MCCS standard.
- Keep the Python files. This repository is public: commit no personal data and no build output.
- Work on a branch and open a pull request without merging it.

## Done means

The workflow is green and the pre-release exists. Report the release link, the `.exe` size and SHA-256, how equivalence was checked, and plainly what could not be tested (no real monitor, nobody looking at the UI).
