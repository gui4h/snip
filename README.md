<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.png">
  <img src="assets/banner-light.png" alt="Snip, a screenshot tool for Windows 11, written in Rust">
</picture>

**[Download snip.exe](https://github.com/gui4h/snip/releases/latest/download/snip.exe)** · Windows 11 x64 · [Release notes](https://github.com/gui4h/snip/releases/latest)

Run Snip and press **Alt+Shift+S** to capture a rectangle, a window, the full screen or a freeform selection. Press **Esc** to cancel.

![Selecting a region of the screen in Snip](assets/overlay.png)

## Edit and save

Snip copies each capture to the clipboard, saves the original PNG in your Screenshots folder and opens the editor. Set `SNIP_FOLDER` to change the save location.

Draw, highlight or crop, then press **Ctrl+C** to copy the result or **Ctrl+S** to save it. Closing the editor discards unsaved edits.

![Snip editor with a circled location and highlighted text](assets/editor.png)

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

[Performance measurements](PERFORMANCE.md) · [MIT license](LICENSE) · [Third-party licenses](vendor/windows-link)

Snip is an independent project inspired by Windows Snipping Tool. Multi-monitor setups, mixed DPI and HDR are untested.
