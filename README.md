# Lynkeus

[![CI](https://github.com/Arda-Aras103/lynkeus/actions/workflows/ci.yml/badge.svg)](https://github.com/Arda-Aras103/lynkeus/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Lynkeus** is a low-memory, single-instance file preview utility written in Rust (`egui`/`eframe`) that brings macOS QuickLook (`Space` to preview) to KDE Plasma and Dolphin on Wayland and X11.

## Architecture & Data Flow

```mermaid
flowchart LR
    D["Dolphin (Space -> Copy Location)"] -->|"Klipper D-Bus Signal"| B["lynkeus --daemon (systemd background.slice)"]
    B -->|"1. Verify origin via org.kde.dolphin.MainWindow.isItemVisibleInAnyView"| D
    B -->|"2. Restore previous clipboard (wl-copy / Klipper)"| C["User Clipboard"]
    B -->|"3. Spawn or forward path"| S["Unix Socket ($XDG_RUNTIME_DIR/lynkeus.sock)"]
    S --> W["lynkeus GUI Process (egui + OpenGL, exits on close)"]
```

- **Preview window** (`lynkeus <file>`): Runs only while open and exits completely when closed with `Space`/`Esc`. Invoking `lynkeus` on another file while open updates the existing window via `$XDG_RUNTIME_DIR/lynkeus.sock`.
- **Dolphin Spacebar bridge** (`lynkeus --daemon`): Listens to Klipper D-Bus signals via `busctl --json=short monitor` without initializing a GUI or OpenGL context (~2–3 MB RAM in `background.slice`, 0% idle CPU). When `Space` triggers "Copy Location" in Dolphin, it verifies the path came from an active Dolphin view (`isItemVisibleInAnyView`), opens the preview, and restores the previous clipboard contents.

## Supported Formats

- **Images:** PNG, JPG, WebP, animated GIF, BMP, ICO, TIFF, SVG. Applies EXIF orientation, downscales oversized images, and frees the CPU buffer immediately after uploading to GPU texture memory.
- **Code & Text:** Syntax highlighting via `syntect` (with dev-file fallbacks for `Justfile`/`.just`, `.env*`/`.envrc`, `.tf`/`.tfvars`/`.hcl`, and `.dbml`), JSON pretty-printing, and Markdown rendering (capped at 128 KB for instant load).
- **Tables:** CSV and TSV tabular preview with automatic delimiter detection (comma, semicolon, or tab; capped at 256 KB / 250 rows × 40 columns).
- **PDF:** Page navigation and zooming via `pdftoppm` (`poppler-utils`), with `pdfinfo`/`pdftotext` fallback.
- **Audio & Video:** Hardware-accelerated (`-hwaccel auto`) video/audio streaming via `ffmpeg` + PipeWire (`pw-play`), cover art/waveform generation, and `ffprobe` stream metadata.
- **Packages, Folders & Archives:** Directory summaries, Fedora `.rpm` package metadata and file lists (`rpm -qip`), `.zip`, `.tar`, `.tar.gz`, `.tar.xz`, `.tar.zst`, and `.tar.bz2`.

## Keyboard Shortcuts

| Key | Action |
| :--- | :--- |
| `Space` / `Esc` / `Q` | Close preview |
| `◀` / `▶` | Previous / next item in folder (Dolphin order: folders first, natural sort) |
| `Enter` | Open in default application (`xdg-open`) |
| `K` / `P` / `M` | Pause/resume media playback / toggle mute |
| `+` / `-` | Zoom in / zoom out |

## Installation (Fedora KDE Plasma 6)

Install build and optional preview dependencies on Fedora KDE:

```bash
sudo dnf install -y cargo rust poppler-utils ffmpeg-free wl-clipboard
```

Build and install with a single command:

```bash
./install.sh
```

What `install.sh` configures:
1. Builds the release binary (`lto = true`, `strip = true`) and installs it to `~/.local/bin/lynkeus`.
2. Registers the "Quick Preview" Dolphin context menu service and `.desktop` entry.
3. Binds `Space` in Dolphin to `copy_location` (backs up `~/.local/share/kxmlgui5/dolphin/dolphinui.rc` and `~/.local/share/kxmlgui6/dolphin/dolphinui.rc` and uses `version="1"` so Dolphin's menus/toolbars are never overwritten).
4. Adds a KWin Wayland window rule (`kwinrulesrc`) for focus and keep-above behavior.
5. Enables and starts `lynkeus-dolphin.service` under `background.slice` (`MemoryHigh=32M`).

Close and reopen any running Dolphin windows after installation.

## Uninstallation

```bash
./install.sh --uninstall
```

## Troubleshooting & Architectural Trade-offs

- **Klipper D-Bus Bridge vs. Native Dolphin Plugin:** Building a C++/Qt KIO plugin would require rebuilding against every KDE Frameworks ABI bump. Watching Klipper D-Bus signals via a ~2–3 MiB `background.slice` daemon and validating the item against `org.kde.dolphin.MainWindow.isItemVisibleInAnyView` keeps Lynkeus pure Rust and immune to Qt/KF6 ABI breaks, at the minor cost of requiring Klipper to be enabled.
- **Ephemeral GUI Process + Unix Socket IPC:** Keeping an OpenGL/`egui` window alive in the background wastes GPU memory while idle. Instead, the GUI exits completely on `Space`/`Esc` and reuses an already-open window over `$XDG_RUNTIME_DIR/lynkeus.sock` only when switching files rapidly.
- **Strict Preview Memory Caps:** Large source files (128 KB cap) and CSV/TSV files (256 KB / 250 rows cap) are truncated before syntax highlighting or table layout, and decoded image CPU buffers are dropped immediately after GPU texture upload so previewing a 50 MB log or RAW-sized image never stalls Dolphin.
- **Spacebar Doesn't Trigger Preview:** Verify `systemctl --user status lynkeus-dolphin.service` is active and Klipper clipboard history is enabled; fallback is Dolphin right-click → *Quick Preview* or binding a custom shortcut to `lynkeus %f`.

## Known Limitations

- The Spacebar bridge requires KDE Klipper; if Klipper clipboard history is disabled, use the Dolphin right-click menu ("Quick Preview") or bind a custom shortcut to `lynkeus %f`.
- "Copy Location" briefly passes through Klipper history; the previous active clipboard entry is restored automatically, though the file path remains in Klipper's history list.
