# Konkan Archiver

A fast, modern, zero-telemetry desktop archive manager built with **Rust** and **Tauri v2**. Compress, explore, edit, and extract files with strong AES-256 encryption and built-in path-traversal protection—without ads, tracking, or bloated menus.

---

## Key Features

* **Multi-Format Support:**
  * **Create:** `.zip`, `.7z`, `.tar.zst`, `.tar`, `.iso`, `.tar.gz`, `.tar.bz2`, `.tar.xz`, `.gz`, `.bz2`, `.xz`, and `.zst`.
  * **Inspect & Extract:** `.zip`, `.7z`, `.rar` (supported unencrypted single-volume RAR4/RAR5 variants), `.wim` (standalone Windows images, read-only), `.tar.zst`, `.tar`, `.iso`, `.tar.gz`, `.tar.bz2`, `.tar.xz`, `.gz`, `.bz2`, `.xz`, and `.zst`.
  * **In-Place Edit:** Add, rename, and delete items inside `.zip` and `.7z` archives using atomic temporary-file swaps
* **Explorer-Style Archive Browser:** Single archive workspace with a separate Create Archive dialog, Folder tree, Back/Forward/Up, breadcrumbs, right-click actions, Ctrl/Shift selection, keyboard navigation, editable archive address (Ctrl+L), recursive folder search or archive-wide file search, refresh (F5), close archive (Ctrl+W), toggleable navigation pane, sort and Details/Grid views with native Windows file-type icons and optional, lazy-loaded unencrypted `.zip` image thumbnails.
* **Quick Preview & Native Drag-Out:** Double-click files inside an archive to open them in your default Windows app (with automatic temporary-folder cleanup on exit), or drag selected items to Windows File Explorer. The Windows virtual-file drag source is designed to accept a single gesture and extract to local temporary storage on the first file-content request. Single-file native drag-out was manually verified on Windows; use Extract Selected if drag-out is unavailable.
* **Windows Explorer Context Menu:** Right-click files, folders, or archives to run **Extract Here**, **Extract to Folder**, **Compress to .zip**, or **Compress to .7z** in a compact bottom-right progress window that closes automatically when finished.
  * *Windows 11 tip:* Standard registry menus appear under **Show more options** (or **`Shift + Right-click`**).
* **Strong Encryption:** AES-256 encryption for `.zip` and `.7z` archives, with optional `.7z` header/filename encryption.
* **Live Progress & Smart Conflict Handling:** Real-time transfer speed, ETA, and cancellation support, plus pre-extraction conflict detection (**Replace All**, **Skip Existing**, or **Cancel**).
* **Security by Design:** Built-in Zip-Slip path-traversal protection (`safe_join`), symlink/junction blocking, expansion-ratio archive bomb protection, warnings for potentially unsafe external previews, temporary-file extraction before replacing existing files, strict Content Security Policy (`connect-src 'none'`), and zero network telemetry.
* **Native Windows Integration:** Supports per-user and machine-wide installation, custom archive file icons, double-click file associations, drag-and-drop, and Light/Dark/System themes.

---

## Version 1.0.0

This source targets version 1.0.0. The v1.0.0 release has been published; future builds must pass the draft-release review before publication. The app icon uses the supplied green Konkan artwork; the archive icon is a separate yellow zipped folder shared across supported archive types. Fast unencrypted ZIP stores common already-compressed media instead of recompressing them. Balanced and Maximum retain Deflate. Unencrypted ZIP creation can compress consecutive eligible files (256 KiB–8 MiB) in parallel with up to four workers; large files, tiny files and encrypted ZIP use the streaming path. Balanced unencrypted 7z now uses small solid blocks (up to 8 MiB/32 files); Maximum uses up to 32 MiB/64 files. Actual speed and size depend on input and hardware. See [RELEASE-CHECKLIST.md](RELEASE-CHECKLIST.md) for release verification.

## Installation (Windows)

Download the latest installer from the [Releases](../../releases) page or [sagarsharma.in/apps](https://www.sagarsharma.in/apps#konkan-archiver):

* **Windows Setup (`.exe` — Recommended):** Supports both **Only for me** and **Anyone who uses this computer** installation modes.
* **Enterprise MSI (`.msi`):** Standard Windows Installer package for IT/GPO deployment.

> **Note:** Install using either the `.exe` or the `.msi` package (not both simultaneously). Both installers automatically check for cross-package conflicts.

---

## Building from Source (evaluation or authorized maintenance)

### Prerequisites
* [Node.js](https://nodejs.org/) (LTS)
* [Rust & Cargo](https://rustup.rs/)
* Windows 10/11 with Microsoft Edge WebView2 and Visual Studio C++ Build Tools

### Development, Testing & Release Commands

~~~bash
# Install frontend dependencies
npm ci

# Run Rust backend unit tests
cargo test --locked --manifest-path src-tauri/Cargo.toml

# Run in development mode
npm run tauri dev

# Build production installers (.exe and .msi)
npm run tauri build
~~~

Compiled installers are generated under `src-tauri/target/release/bundle/`.

---

## Privacy Policy

Konkan Archiver is designed to perform compression, encryption, browsing and extraction locally, with no app telemetry, analytics, advertising or automatic update checks. A manual update check and an explicitly approved update download use the network. The in-app privacy notice is available offline. Opening a file in an external application, or using a network-backed source/destination, is subject to that application or storage provider's own behavior. File-type icons are read from local Windows stock icons or registered local icon resources, without opening archived files or invoking their associated applications. ZIP thumbnails are decoded locally and held in a bounded in-memory cache; encrypted entries are excluded. Windows and WebView2 have their own privacy settings. See [sagarsharma.in/privacy](https://www.sagarsharma.in/privacy#konkan-archiver).

### Third-party components

Konkan uses existing local libraries and desktop components listed in [THIRD_PARTY.md](THIRD_PARTY.md). Konkan's original source is offered under the Kitcat Source-Available License 1.0; dependencies retain their respective licenses. The exact dependency versions are recorded in `src-tauri/Cargo.lock` and `package-lock.json`.

### Source update verification

See [ARCHITECTURE.md](ARCHITECTURE.md) and [RELEASE-CHECKLIST.md](RELEASE-CHECKLIST.md) for technical documentation, known limitations and Windows verification procedures. The new **Verify Konkan Archiver** GitHub workflow runs tests without publishing a release. The existing tag-triggered release workflow now runs tests before building installers.

---

## License

Current original source is offered under the [Kitcat Source-Available License 1.0](LICENSE). Official applications remain free for personal and business use. Source inspection and local evaluation are permitted; unauthorized reuse, redistribution and commercialization of newly licensed material require permission. Earlier MIT-licensed releases and previously licensed portions retain their original permissions; see [LICENSE-MIT-LEGACY.txt](LICENSE-MIT-LEGACY.txt) and the historical revisions. Third-party material retains its own terms. This project is source-available, not OSI open source.

RAR decoding uses the BSD-2-Clause `rar-reader` library locally. This implementation does not create or edit RAR archives. Encrypted RAR, multi-volume RAR, RAR4 solid continuation and RAR7 compression are not supported by this integration. Basic RAR fixtures passed testing; broader compatibility remains unverified.

### WIM support
WIM browsing and extraction use the Windows system Imaging API (wimgapi.dll). Each image appears as an Image N folder. Only ordinary file data and directories are extracted; reparse points, alternate streams and Windows security metadata are not restored. No mount, deployment, WIM creation/editing or split WIM support. WIM runtime functionality has not yet been manually verified.

### Security limitations
Extraction rejects unsafe Windows names, links/junctions at checked paths, and source-archive replacement. Existing files are replaced only after a successful streamed write and size checks. This is not a sandbox or a malware scanner; filesystem races, malicious decoder inputs and Windows Mark-of-the-Web propagation have not been fully addressed. Use trusted archives and keep the operating system and dependencies updated. Temporary preview/drag files are not guaranteed to be securely erased; crashes or files held open by other applications may prevent cleanup.

### Release preparation

Run `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\verify-windows.ps1` for consolidated Windows tests. This prepares locked dependencies, collects dependency notices for the Windows build, and runs Rust tests. See [RELEASE-CHECKLIST.md](RELEASE-CHECKLIST.md) before publishing. GitHub Actions builds a draft release, not an automatic public release. Verify the existing website download routes and updater endpoint after publication; preserve their established distribution mechanism. The existing Tauri updater key is unchanged; Windows Authenticode signing must be verified separately.

## Project documentation

For contributors and AI coding assistants, start with [AGENTS.md](AGENTS.md) and [ARCHITECTURE.md](ARCHITECTURE.md).
