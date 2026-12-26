# Architecture

Konkan Archiver is a Tauri v2 desktop application: HTML/CSS and vanilla JavaScript frontend, Rust backend, and Windows-specific C++ integrations. The frontend invokes registered Tauri commands; archive processing is local. Inspect actual command signatures and event payloads before editing.

| Path | Responsibility |
|---|---|
| `src/index.html` | UI markup and styles, archive workspace, dialogs, settings and themes |
| `src/main.js` | UI state, navigation, recursive search, selection, drag/drop, command invocation, progress and update interactions |
| `src/assets/` | UI icons and branding |
| `src-tauri/src/main.rs` | Native application entry point |
| `src-tauri/src/lib.rs` | Tauri commands, archive listing/compression/extraction/editing, conflict checks, safety helpers, progress, cancellation, previews, updates and unit tests |
| `src-tauri/src/iso.rs` | ISO image handling |
| `src-tauri/src/rar.rs` | RAR decoding integration |
| `src-tauri/src/wim.rs` | Windows Imaging API integration |
| `src-tauri/src/native_drag.cpp` | Windows OLE virtual-file drag source |
| `src-tauri/src/native_icons.cpp` | Windows local file-type icon lookup |
| `src-tauri/build.rs` | Native compilation and Tauri build integration |
| `src-tauri/Cargo.toml`, `Cargo.lock` | Rust dependencies and versions |
| `src-tauri/tauri.conf.json`, `capabilities/` | App identity, packaging, updater and permissions |
| `src-tauri/nsis-hooks.nsh`, `wix-conflict-check.wxs` | Windows installer integration |
| `src-tauri/icons/` | App and archive icon resources |
| `src-tauri/licenses/upstream/` | Original upstream notices and provenance |
| `src-tauri/licenses/generated/` | Generated dependency notices; regenerate using release scripts |
| `scripts/` | Windows verification, release preparation, upstream notice collection, draft validation |
| `tests/` | Frontend smoke tests and archive fixtures |
| `.github/workflows/` | Verification and tag-triggered draft release |

## Backend navigation map
In lib.rs, start with `run` for registered commands, `list_archive_contents_sync`, `compress_items_sync`, `extract_archive_sync`, `edit_archive_sync` for archive operations; `safe_join`, `ensure_safe_target_path`, `check_bomb_ratio`, `atomic_replace_file` for safety; `check_add_conflicts` and `require_approved_add_conflicts` for overwrite policy; `drag_archive_items`, `read_native_icons`, `read_archive_thumbnail` for desktop integration; `check_for_update` and `install_update` for updater. Inspect platform guards and call sites before changes.

## Tests and limitations
Run `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\verify-windows.ps1`. Benchmark with `KONKAN_BENCH_INPUT` set to a local dataset and `cargo test --release --locked --manifest-path src-tauri/Cargo.toml benchmark_compression_local -- --ignored --nocapture`. The Windows v1.0.0 build, EXE upgrade, basic RAR fixtures and single-file drag-out were tested; broader RAR variants, WIM runtime, MSI installation, and full privacy/security audit remain unverified. Consult README for format limits. Generated folders `node_modules/` and `src-tauri/target/` are not source. The website is a separate project; do not assume its implementation from this repository.
