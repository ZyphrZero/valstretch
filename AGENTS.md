# AGENTS.md
## Rules
Do not use GPU rendering paths.
Do not write compatibility or fallback code.

## Build & Run

```powershell
cargo run                    # debug run (Windows only, requires Slint + fontconfig)
cargo build --release        # release build → target/release/valstretch.exe
cargo test --no-default-features --lib   # core logic tests, works on any platform (no GUI deps)
cargo check --target x86_64-pc-windows-gnu  # type-check on Linux/WSL (needs rustup target add first)
```

## Key Constraints

- **No GPU rendering** — CLAUDE.md prohibits GPU render paths. Slint is locked to `renderer-software` + `backend-winit`.
- Linux/WSL `cargo build` fails on `fontconfig` (slint dependency). Use `--no-default-features --lib` or cross-target check instead. `RUST_FONTCONFIG_DLOPEN=1` does NOT work with current slint version.

## Architecture

- **Lib crate** name is `vs` (not `valstretch`). Import as `use vs::config` etc.
- **Bin crate** requires feature `gui` (default-enabled). Without it, only the lib compiles.
- `build.rs` compiles `ui/app-window.slint` via `slint_build` — the `.slint` files are the UI source of truth.
- Core logic (`src/lib.rs` modules: config, display, monitor, process, scaling, settings) is UI-decoupled and cross-platform testable.
- `src/main.rs` is the Slint↔logic bridge: UI callbacks, Win32 toast window, DWM corners, font registration.
- `src/scaling.rs` uses raw NVAPI FFI (`LoadLibraryA("nvapi64.dll")`) — NVIDIA-only, all errors are non-fatal.
- Toast notifications use a separate Slint window located by Win32 `FindWindowW` title `"VS-Toast"`.

## Testing

- `cargo test --no-default-features --lib` — runs unit tests in `config.rs` (ini manipulation, backup/restore). No GUI or system deps needed.
- Tests use temp directories via `std::env::temp_dir()` and clean up after themselves.

## File Layout

```
src/lib.rs        — re-exports all modules
src/main.rs       — UI wiring, Win32 integration, font setup
src/config.rs     — ini find/backup/restore/apply (has unit tests)
src/display.rs    — desktop resolution get/set (Win32 GDI, stub on other platforms)
src/process.rs    — VALORANT process detection via sysinfo
src/monitor.rs    — background polling thread for auto mode
src/scaling.rs    — NVAPI GPU scaling (NVIDIA only)
src/settings.rs   — JSON persistence to %APPDATA%/valstretch/settings.json
ui/app-window.slint — main UI definition
ui/components.slint — shared UI components
ui/theme.slint      — theme constants
```

## Gotchas

- Settings default to 1440×1080 resolution.
- Font registration uses `slint::fontique_08::shared_collection()` (Slint 1.16+ removed old `register_font_from_memory`).
- DWM window corners applied via `raw-window-handle` HWND extraction, not `FindWindowW`.
- `FullscreenMode` key insertion targets position after `HDRDisplayOutputNits` line in ini files.
