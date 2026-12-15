# KQuickLook Project Rules (`projects/desktop/kquicklook/`)

- **Build & Verify:** Run `cargo test --quiet` and `cargo build --release` (or `cargo check`) after any Rust source change under `src/`.
- **Dolphin `dolphinui.rc` Safety:** Shortcut overrides in `~/.local/share/{kxmlgui5,kxmlgui6}/dolphin/dolphinui.rc` MUST parse existing XML, merge `<ActionProperties scheme="Default">` (`toggle_selection_mode="none"`, `copy_location="Space; Ctrl+Alt+C"`), and preserve `version="1"` when `<MenuBar>`/`<ToolBar>` are absent so Dolphin never wipes default menus or other shortcuts.
- **Wayland Focus & Service Boundaries:** Keep KWin rule `kquicklook-focus` (`fsplevel=0`, `acceptfocus=true`, `above=true`, `skiptaskbar=true`) and `systemd --user` daemon `kquicklook-dolphin.service` (`background.slice`, `MemoryHigh=32M`) intact in `install.sh` (`--uninstall` must cleanly remove all installed files and rules).
- **Clipboard & Resource Hygiene:** Preserve clipboard restoration after Klipper signal handling and release CPU image buffers after GPU texture upload.

## Domain Glossary (Canonical Terms)
- **`QuickLookApp`** (`src/app.rs`): Main `eframe`/`egui` single-window preview state; manages sibling navigation (`scan_siblings`), async background loading (`load_gen`), GPU texture upload, and exits on `Space`/`Esc`/`Q`.
- **`IpcCommand`** (`src/app.rs`, `src/main.rs`): Unix socket enum (`Toggle`, `Open(PathBuf)`) over `$XDG_RUNTIME_DIR/kquicklook.sock` (fallback `/tmp/kquicklook-<user>/kquicklook.sock`).
- **`PreviewLoader` / `PreviewContent`** (`src/preview/mod.rs`): Off-UI-thread dispatcher and typed payload enum (`Image`, `Animation`, `Code`, `Pdf`, `Media`, `DirectoryOrArchive`, `Unsupported`).
- **`Dolphin Spacebar Bridge`** (`src/bridge.rs`, `--daemon`): Headless `systemd --user` daemon (`kquicklook-dolphin.service`) monitoring Klipper `clipboardHistoryUpdated` via `busctl --json=short monitor` (fallback `dbus-monitor`) with zero OpenGL/`egui` init.
- **`Origin` / `isItemVisibleInAnyView`** (`src/bridge.rs`): Enum (`Dolphin`, `Elsewhere`, `Unknown`) queried across `/dolphin/Dolphin_1..=8` to separate Dolphin `Space` from normal copies.
- **`restore_clipboard`** (`src/bridge.rs`): Restores prior clipboard after Spacebar capture (`wl-copy --type text/uri-list` on Wayland, `xclip` on X11, fallback `klipper_set`).
- **`VideoPlayer`** (`src/preview/media.rs`): Streaming `ffmpeg` + `pw-play` player holding only the active RGBA frame in RAM and reaping child processes on `Drop`.

## Architectural Decisions (Hard-to-Reverse ADRs)
1. **Headless `busctl` Daemon + Ephemeral Single-Instance GUI:** Keep idle RAM ~2–3 MB by running `kquicklook --daemon` headless under `background.slice` (`MemoryHigh=32M`) using `busctl --json=short` (no Rust D-Bus crate or persistent OpenGL context) and driving the ephemeral GUI over Unix socket.
2. **Klipper + KXMLGUI + KWin Rule Instead of C++ Dolphin Plugin:** Intercept Dolphin `Space` via `dolphinui.rc` (`copy_location`), filter with `isItemVisibleInAnyView`, restore clipboard, and enforce focus via KWin rule `kquicklook-focus` under Wayland focus-stealing prevention.
3. **Zero-Embedded-Fonts & External CLI Backends:** Load KDE system fonts via `fc-match` (`src/fonts.rs`), delegate heavy formats to optional system CLIs (`pdftoppm`, `ffmpeg`, `pw-play`, `rpm`), and release CPU RGBA buffers immediately after GPU upload (`upload_texture`).
