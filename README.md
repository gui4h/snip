<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.png">
  <img src="assets/banner-light.png" alt="Snip, a screenshot tool for Windows 11, written in Rust">
</picture>

<p align="center">
  Snip is a lightweight screenshot tool for Windows 11, built with Rust and the Win32 API.<br>
  Capture a region, a window or the entire screen, then crop, draw and highlight in the built-in editor.
</p>

<p align="center">
  <a href="https://github.com/gui4h/snip/releases/tag/v0.2.0">v0.2.0</a> &nbsp;·&nbsp;
  <a href="https://github.com/gui4h/snip/releases/latest/download/snip.exe"><strong>Download for Windows x64</strong></a> &nbsp;·&nbsp;
  <a href="PERFORMANCE.md">Benchmarks</a>
</p>

## Use Snip instead of Snipping Tool

Open **… → Win+Shift+S and Print Screen** to route both shortcuts to Snip. The option is off by default. When enabled, closing the window keeps Snip in the system tray. Right-click the tray icon to toggle the shortcuts or quit.

Snip remembers your choice for your Windows account. It uses a keyboard hook while the option is on and records no keystrokes. Turning it off or quitting releases both shortcuts. **Alt+Shift+S** still works with the option off.

To start Snip at sign-in, press **Win+R**, enter `shell:startup` and add a shortcut to `snip.exe` with `--background` after the quoted path.

## Benchmarks

With both apps running, the selection overlay appeared in **118 ms** for Snip and **592 ms** for Snipping Tool. You can start selecting as soon as the overlay appears, even while the screen is still dimming.

| Measurement | Snip | Snipping Tool | Improvement |
| --- | ---: | ---: | ---: |
| Hotkey to first visible frame | 118 ms | 592 ms | **5.0×** |
| Launch to main window | 103 ms | 1,537 ms | **14.9×** |
| Mouse release to clipboard (800 × 400) | 12 ms | 99 ms | **8.3×** |
| Background memory | 1.8 MB | 41 MB | **96% less** |
| Memory with overlay open | 11.3 MB | 58 MB | **81% less** |

These measurements are from the v0.1.0 development cycle. Timings are medians from one Windows 11 laptop (i7-7500U, 1080p, 60 Hz) under heavy CPU load. Most measurements predate the final toolbar redesign. Snipping Tool 11.2307.52.0 also supports features Snip leaves out, including video recording.

[Full results, test setup and limitations](PERFORMANCE.md)

## Capture

Run `snip.exe` and press **Alt+Shift+S**. Drag to select a rectangle, trace a freeform outline, click a window or capture the entire screen. Press **Esc** to cancel.

For menus that disappear when you switch windows, set a **3, 5 or 10 second** delay in the main window, then open the menu before the countdown ends.

![Selecting a region of the screen in Snip](assets/overlay.png)

## Edit and save

Every capture goes to the clipboard and opens in the editor. Snip also saves the original PNG in your Screenshots folder. Set the `SNIP_FOLDER` environment variable to choose another folder.

Use the pen or highlighter to mark up the image. Click the active tool again to change its colour or stroke width. You can also erase individual strokes, crop the image or open an existing file.

![Snip editor with a circled location and highlighted text](assets/editor.png)

| Shortcut | Action |
| --- | --- |
| Ctrl+N / Ctrl+O | Start a capture or open an image |
| Ctrl+Z / Ctrl+Y | Undo or redo |
| Enter / Esc | Apply or cancel a crop |
| Ctrl+C | Copy the edited image |
| Ctrl+S | Save the edited image as a PNG |

Closing the editor discards unsaved edits. The original capture stays on disk.

## Command line

```powershell
.\snip.exe --background      # Stay in the system tray for Alt+Shift+S
.\snip.exe --snip            # Start a rectangular selection
.\snip.exe --snip window     # Also accepts fullscreen and freeform
```

## Build

Install [Rust via rustup](https://rustup.rs/) on Windows 11 x64. The project selects the GNU toolchain automatically.

```powershell
cargo build --release --locked    # target\release\snip.exe
cargo test --locked
```

The [desktop test](tests/desktop.rs) takes over the screen and clipboard. Run it separately with `cargo test --test desktop -- --ignored`.

[MIT license](LICENSE) · [Third-party licenses](vendor/windows-link)

Multi-monitor setups, mixed DPI and HDR are untested. Snip is an independent project unaffiliated with Microsoft.
