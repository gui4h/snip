<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.png">
  <img src="assets/banner-light.png" alt="Snip, a screenshot tool for Windows 11, written in Rust">
</picture>

Snip is a screenshot tool for Windows 11 written in Rust with the Win32 API.
Press **Alt+Shift+S** while Snip is running to capture a rectangle, a window,
the full screen or a freeform selection. Each capture goes straight to the
clipboard and opens in an editor where you can annotate or crop it.

I built Snip to learn Win32 and measure how quickly a small native app could
capture the screen. The interface follows Windows Snipping Tool.

|                                         |    Snip | Snipping Tool |
| --------------------------------------- | ------: | ------------: |
| Hotkey pressed to overlay on screen     |  118 ms |        592 ms |
| Window opens                            |  103 ms |       1537 ms |
| Mouse released to image in clipboard    |   12 ms |         99 ms |
| Memory while waiting in the background  |  1.8 MB |         41 MB |
| Size on disk                            |  432 KB |       10.0 MB |

Measured on one laptop, see [Results](#results) for how, and for what makes the
comparison uneven: Snip also does less.

![Selecting part of the screen](assets/overlay.png)

## Build

Needs Windows 11 on a 64-bit Intel or AMD processor, and Rust from
[rustup](https://rustup.rs). `rust-toolchain.toml` picks the right compiler
(`stable-x86_64-pc-windows-gnu`); Visual Studio is not needed.

    cargo build --release                       # target\release\snip.exe

## Use

    snip                 open the window
    snip --snip [MODE]   snip right away: rectangle, window, fullscreen or freeform
    snip --background    wait in the tray for Alt+Shift+S

Every snip is copied to the clipboard, saved to your Screenshots folder as
`Screenshot 2026-12-21 183818.png`, and opened in the editor.

![Editor with a pen circle and a highlighted line](assets/editor.png)

The editor has pen, highlighter, eraser, crop, undo/redo, copy and save as PNG.
Click the active pen or highlighter again for colour and size, or the active
eraser to erase everything. The delay is 3, 5 or 10 seconds. "..." opens an
image file or the Screenshots folder.

The automatic file is the untouched snip. Edits are only saved with Ctrl+S.
Existing files are never overwritten: a taken name gets ` (1)`, ` (2)` and so
on. Set `SNIP_FOLDER` to save somewhere else; the tests use that.

| Keys                        |                                 |
| --------------------------- | ------------------------------- |
| Ctrl+N, Ctrl+O              | New snip, open an image         |
| Ctrl+C, Ctrl+S              | Copy, save                      |
| Ctrl+Z, Ctrl+Y              | Undo, redo                      |
| Enter, Esc                  | Apply or cancel a crop          |
| Esc while selecting         | Leave without a snip            |
| Alt+Shift+S                 | New snip, while Snip is running |

## Test

    cargo test                                  # unit tests
    cargo test --test desktop -- --ignored      # all modes, on the real screen
    cargo run --example measure -- hotkey 10    # also: cold, window, copy

The last two take over the screen while they run. `vendor/windows-link` and
`build.rs` explain how Snip links without `dlltool` and gets its icon.

## Results

Measured on 2026-12-21 against Snipping Tool 11.2307.52.0 on Windows 11
(10.0.26200), i7-7500U, 1920x1080 at 60 Hz. Medians in milliseconds.

| From trigger to result                    | Snip | Snipping Tool | Faster |
| ----------------------------------------- | ---: | ------------: | -----: |
| Hotkey, both loaded: overlay appears      |  118 |           592 |   5.0x |
| Hotkey, both loaded: fade finished        |  417 |           968 |   2.3x |
| Overlay, not running: appears             |  161 |          1667 |    10x |
| Overlay, not running: fade finished       |  485 |          1818 |   3.7x |
| Main window, not running: appears         |  103 |          1537 |    15x |
| Main window, not running: finished        |  153 |          1864 |    12x |
| Mouse released to image readable, 800x400 |   12 |            99 |   8.0x |

| Memory, committed           |    Snip | Snipping Tool |
| --------------------------- | ------: | ------------: |
| Waiting in the background   |  1.8 MB |         41 MB |
| Overlay open                | 11.3 MB |         58 MB |
| Editor, full-screen snip    | 21.5 MB |         69 MB |
| Main window, empty          |  2.3 MB |         32 MB |

On top of that Snipping Tool uses graphics memory: 43 MB with the overlay open,
55 MB in the editor and 11 MB for the empty window. Snip used none with the
overlay open or in the background; its other two states were not read.

<details>
<summary>How this was measured, and how far to trust it</summary>

- 9 runs each for the hotkey and mouse release, 6 for the overlay when not
  running, 5 for the main window. The main window was timed with its current
  layout, the rest just before both toolbars were rebuilt.
- Repeated with the current layout while the computer was busier, 5 runs each:
  hotkey 101 against 1320 ms, main window 194 against 2269 ms.
- Memory was read 2 to 4 times per state. Readings differed by less than 1 MB, except
  for Snipping Tool's editor: 69, 69 and 80 MB. Its graphics memory was read
  once.
- "Committed" is memory the program has reserved for itself. Task Manager shows
  the part of it that is in RAM, which for Snipping Tool in the background fell
  from 34 to 3 MB in one reading.
- Other programs kept the processor at 100 % during these runs. Both were
  interleaved, so the comparison is fair, but times on an idle PC will differ.
  An earlier series on the same day had Snipping Tool at 958 and 1285 ms for
  the hotkey, and at 2962 and 3292 ms when not running.
- The fade is there because Snipping Tool has it. You can drag from the first
  frame on, without waiting for it.
- Both programs were timed from the outside in the same way, by watching a
  strip of the screen or the clipboard. One look takes 16.5 ms, so screen times
  are only good to about one display refresh.
- "Not running" means the process was ended before each run. Files were still
  cached by Windows; a first start after boot was not measured. Ending Snipping
  Tool by force may slow its next start.
- This is not Rust against another language. Snip does less: no video, no
  sharing, no notification. It also draws with plain Win32 and GDI instead of a
  modern UI framework.
- Windows keeps the copied image inside Snip while it is on the clipboard,
  8 MB of the 21.5 for a full-screen snip.

</details>

## Compared with Snipping Tool

Checked pixel by pixel against the real one, on one 1920x1080 screen at 125 %:
the dimmed overlay, the fade, and size and position of a dragged snip are the
same. While dragging, the frame can sit one pixel off and the selection is one
colour level darker than there; the finished image is not affected.

The overlay toolbar and the main window have the same layout, sizes, dark
colours, lists, pen colours, line widths and crop frame as the original, read
from pictures of it at 125 %. Without the photo/video switch and the ruler, the
buttons sit closer together. The highlighter keeps the darker colour, so black
text stays black. That was measured on one grey background only.

Known differences:

- The title bar is the normal one of Windows, with Snip's own name and icon.
- "..." only has "Open file" and "Open Screenshots folder". The latter has a
  plain folder as its icon.
- Hints in the main window show below the mouse, not above it, and in a low
  window the panel with the colours is cut off: Snip draws both inside its own
  window.
- After a snip the window says for two seconds that it was copied and saved.
- The ends of a highlighter line are cut at a right angle, not upright.
- The drawing tool last used is remembered until Snip exits, not after it.
- Text is smoothed slightly differently.
- Edits are lost without a question when the window closes.
- The toolbars cannot be used with Tab and arrow keys.

Left out: video recording, ruler, touch writing, zoom, sharing, printing,
settings, notifications.

Not tested: more than one monitor, mixed scaling, HDR, the tray menu, touch and
pen, and light mode, whose colours follow the Windows design resources. Photos
that rely on a rotation mark open unrotated. Also unknown: how Snipping Tool
names two snips made in the same second.

## Licence

MIT, see [LICENSE](LICENSE). `vendor/windows-link` stands in for a Microsoft
library of that name and keeps its licences, MIT or Apache 2.0.

Snip is not made or endorsed by Microsoft. Its button symbols come from the
Segoe Fluent Icons font that is part of Windows 11.
