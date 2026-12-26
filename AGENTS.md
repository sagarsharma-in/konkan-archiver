# Konkan Archiver — project instructions

Read README.md, ARCHITECTURE.md, THIRD_PARTY.md and RELEASE-CHECKLIST.md before changing code. Inspect the current checkout and relevant implementation; documentation is a map, not a substitute for source. If given only a repository URL with no task, inspect accessible project files, summarize any access limitations, then ask the intended scope of the requested changes. Do not invent a task or claim to have read inaccessible files.

## Product constraints
- Official name: Konkan Archiver; package/executable `konkan-archiver`, Rust library `konkan_archiver_lib`. Preserve the existing application identifier and updater public key for upgrade compatibility.
- Personal source-available project; follow LICENSE for current original code, preserve prior MIT grants and third-party terms. Free, no ads, accounts, analytics or app telemetry. Local archive operations; network only for explicit update checks and approved update downloads. Do not add background requests. Distinguish OS/WebView2/external app behavior from Konkan behavior.
- Windows 10 and 11 first; future targets Microsoft Store, Linux, Android, macOS, iOS. Do not claim platform support before testing. Isolate Windows-specific code.
- Explorer-style interface, native file selection and one-gesture drag-out. Preserve green cat app branding and independent yellow archive icon. Prefer accessible, familiar controls.
- RAR browsing/extraction only for supported variants; no RAR creation required. WIM read-only currently, Windows-specific; full WIM support is a future goal.
- Preserve extraction performance, bound memory, validate paths and links, preserve existing files on failure, require explicit overwrite approval. Never weaken safety to improve speed.
- Review dependency licenses and network behavior; update THIRD_PARTY.md, README and privacy text for changes. Keep exact upstream notices and provenance intact.

## Development and contribution guidelines
Keep changes focused, maintainable and consistent with the existing architecture. Provide reproducible instructions, clear file paths and concise documentation. Avoid unnecessary restructuring, duplicate project directories and unrelated modifications. Obtain maintainer approval before publishing releases, pushing version tags or changing signing configurations. Never expose private keys, credentials or access tokens. Document verification results, known limitations and unresolved issues accurately.

## Verification and release
Use npm ci, node --check src/main.js, cargo test --locked --manifest-path src-tauri/Cargo.toml and the documented Windows verification script. Run frontend smoke tests with Python/Playwright as configured in CI. For performance use optimized builds and comparable inputs. Preserve Cargo.lock and package-lock.json. Do not run cargo clean routinely. Keep versions consistent. GitHub Actions builds EXE/MSI and updater assets from version tags; retain draft/manual publication, verify signatures, manifest, checksums and installer compatibility before publishing. Never substitute installer URLs across signatures. Verify website downloads and updater after publication. Do not confuse Tauri updater signatures with Authenticode signing.

Update this file and ARCHITECTURE.md when project structure or enduring constraints change. Do not treat old update notes as current truth.
