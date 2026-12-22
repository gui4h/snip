# Performance

Measured on 2026-12-21 against Snipping Tool 11.2307.52.0 on Windows 11
(10.0.26200), i7-7500U, 1920x1080 at 60 Hz. Medians in milliseconds.

| From trigger to result                    | Snip | Snipping Tool | Speedup |
| ----------------------------------------- | ---: | ------------: | -----: |
| Hotkey, both loaded: overlay appears      |  118 |           592 | **5.0×** |
| Hotkey, both loaded: fade finished        |  417 |           968 | **2.3×** |
| Overlay, not running: appears             |  161 |          1667 | **10.4×** |
| Overlay, not running: fade finished       |  485 |          1818 | **3.7×** |
| Main window, not running: appears         |  103 |          1537 | **14.9×** |
| Main window, not running: finished        |  153 |          1864 | **12.2×** |
| Mouse released to image readable, 800x400 |   12 |            99 | **8.3×** |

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
- Other programs kept the processor at 100 % during these runs. The runs were
  interleaved. Times on an idle PC will differ.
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

To repeat the Snip measurements, run `cargo run --example measure -- hotkey 10`. Replace `hotkey` with `cold`, `window` or `copy`. This takes over the desktop during the run.
