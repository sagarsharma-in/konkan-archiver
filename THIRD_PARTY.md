# Third-party components

Konkan's current original source is offered under the [Kitcat Source-Available License 1.0](LICENSE). Earlier MIT grants remain valid. Dependencies retain their own licenses and notices. The following direct components are already in the supplied source; Change 02 adds the local `rar-reader` dependency; Change 01 adds no new runtime library; it uses the existing transitive `cc` crate directly at build time. It enables the existing Zstandard library's multithreaded compression feature. This list is not a complete transitive dependency license inventory.

| Component | Purpose | Upstream |
|---|---|---|
| Tauri v2, opener, dialog, updater, Tauri CLI | Desktop shell, native dialogs, file opening, user-initiated updates, packaging | https://github.com/tauri-apps/tauri and https://github.com/tauri-apps/plugins-workspace |
| Microsoft Edge WebView2 | Windows rendering runtime | https://developer.microsoft.com/microsoft-edge/webview2/ |
| zip | ZIP archive reading, writing and encryption | https://crates.io/crates/zip |
| sevenz-rust2 | 7z archive reading, writing and encryption | https://crates.io/crates/sevenz-rust2 |
| tar | TAR archive handling | https://crates.io/crates/tar |
| zstd | Zstandard compression | https://crates.io/crates/zstd |
| flate2 | Deflate/Gzip compression | https://crates.io/crates/flate2 |
| bzip2 | Bzip2 compression | https://crates.io/crates/bzip2 |
| xz2 | XZ compression | https://crates.io/crates/xz2 |
| walkdir | Local directory traversal | https://crates.io/crates/walkdir |
| cc | Build-time compilation of the Windows OLE bridge | https://crates.io/crates/cc |
| Windows OLE / Shell APIs | Local virtual-file drag-and-drop | https://learn.microsoft.com/windows/win32/shell/datascenarios |
| serde, serde_json | Data serialization | https://serde.rs/ |

The lockfiles record resolved dependency versions. Before a public release, verify and distribute applicable third-party notices for the exact built dependencies and any bundled native libraries. This document is an attribution inventory, not a completed license compliance audit.

Archive libraries are invoked for local file operations. No new network feature is introduced by this update. The existing updater is user-initiated. The operating system, WebView2, and external preview applications are outside Konkan's direct network control.


### RAR decoder
`rar-reader` 0.1.0 (BSD-2-Clause), a Rust port of libarchive RAR readers: https://crates.io/crates/rar-reader and https://docs.rs/crate/rar-reader/0.1.0. Include the exact upstream LICENSE and NOTICE with distributed binaries before release. This library does not require a separate executable or network access for decoding.

### Windows Imaging API
Change 03 uses the operating system's local `wimgapi.dll` (Microsoft Windows component, not redistributed). Loaded from System32 only. No new third-party runtime library. https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/wim/windows-imaging-reference

### Windows file-type icons
Change 06 uses Windows Shell stock icons, local file association icon resources, and Windows Imaging Component (WIC) to encode icons as PNG. No new third-party library is added. Only validated extension keys or a folder sentinel are passed to the native icon bridge; remote, relative and reparse-point resource paths are rejected. The app does not execute associated programs or invoke per-file thumbnail shell handlers. Windows APIs: https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetstockiconinfo and https://learn.microsoft.com/windows/win32/wic/-wic-about-windows-imaging-codec .

### Build-time license inventory
`node scripts/prepare-release.mjs` collects the resolved Windows Rust dependency declarations and available license/notice files into `src-tauri/licenses/generated/`, which is included in installer resources. The first local run uses `--resolve` to update Cargo.lock; CI uses the committed lockfile. Review `REVIEW-REQUIRED.txt` and applicable native dependency notices before public distribution. The collector is not a legal audit and does not establish that every obligation is satisfied.

### Upstream notices and MPL source availability
For packages that omit license files from their published crates, the maintainer can run `node scripts/collect-upstream-notices.mjs` to collect original notices from the recorded upstream commit (or the standard MPL-2.0 text where necessary). The collected files and provenance are kept in `src-tauri/licenses/upstream/` and must be committed. The build collector verifies their hashes and recorded commits and includes the notices in the installer resources. `licenses/generated/MPL-SOURCE.txt` lists exact source downloads for MPL-licensed registry packages; those covered sources remain under MPL-2.0. This process does not certify all third-party obligations. In particular, review any Microsoft WebView2 SDK redistributable components and applicable native library notices separately. The collection command uses the network only when explicitly run by the maintainer; it is not part of the installed application.
