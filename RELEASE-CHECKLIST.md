# Konkan Archiver 1.0.0 - release checklist

All commands are run from the existing project folder. No new project or backup is needed.

## 1. Resolve and test on Windows

Run `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\verify-windows.ps1` from PowerShell. This uses a process-only execution policy, installs build dependencies, resolves Cargo.lock, generates license notices, and runs Rust tests. It does not publish or push anything. If a command fails, stop and capture the error. Commit the updated Cargo.lock when the release is ready. Review `src-tauri/licenses/generated/REVIEW-REQUIRED.txt` and `DEPENDENCIES.txt`; resolve applicable missing notices before distributing binaries. The generated folder is not committed; CI recreates it from the lockfile.

Optional local browser test (requires Python): `python -m pip install playwright==1.57.0`, `python -m playwright install chromium`, then `python tests/frontend_smoke.py`. CI also runs this test.

## 2. Manual tests (optimized Windows build)

Launch `npm run tauri dev -- --release`. Test with disposable local data, not irreplaceable originals.

- Open ZIP and 7z archives, navigate, search, switch views, select with Ctrl/Shift/Ctrl+A and extract selected items. Drag multiple files/folders directly to Explorer and desktop, including nested folders, cancellation and encrypted archives after unlock. Confirm contents match the source and no second drag is required.
- Open `tests/fixtures/stored.rar` and `tests/fixtures/stored-rar5.rar`, extract and verify contents. Test a real compressed RAR4/RAR5 archive; unsupported variants must fail clearly, not silently produce corrupt files. RAR creation, encrypted RAR, multipart RAR, some legacy solid RAR and RAR7 are not supported.
- Open a known local WIM (prefer a small test WIM or Windows installation media). Browse multiple images, extract selected files and compare contents. WIM is read-only; no split WIM, mounting, security metadata restoration or deployment.
- Create and extract ZIP/7z/TAR variants/ISO with representative input. Test passwords, wrong passwords, cancellation, existing destination files and large files. Check that original archives remain unchanged on failure. Verify extracted files by hash.
- Check light/dark/system themes, native icons, archive icon, image thumbnails and keyboard navigation. Test a large archive and low-memory behavior.
- Observe process network activity while idle and while browsing, compressing, extracting and previewing local files. Test the manual update check separately. WebView2, OS and external application traffic must be distinguished from app-initiated traffic. Do not claim independently verified zero network traffic without evidence.
- Test malicious paths with the automated security tests and review remaining limitations in README. Check Windows Mark-of-the-Web behavior. Do not use untrusted live malware for testing.

## 3. Compression benchmark and dependency review

Use a representative disposable local folder (not a folder containing the output). Set `$env:KONKAN_BENCH_INPUT = 'D:\path\to\test-data'` then run `cargo test --release --locked --manifest-path src-tauri/Cargo.toml benchmark_compression_local -- --ignored --nocapture`. Compare equivalent settings and input with the existing release and 7-Zip if available; record time, output size, integrity and peak memory. Do not publish speed or ratio claims without measurements.

Run `npm audit --audit-level=high`. For Rust, install `cargo-audit` if not already installed (`cargo install cargo-audit --locked`), then `cargo audit --file src-tauri/Cargo.lock`. Review results; do not automatically upgrade every dependency or ignore vulnerabilities. Review all third-party license obligations, including native bundled code and RAR notices. The generated inventory is not a complete legal audit.

## 4. GitHub release

Only after tests pass, review the working tree, including Cargo.lock, and commit/push to the intended branch of the existing repository. If the working folder was extracted from a ZIP and lacks .git, establish its relationship to the existing remote without overwriting working files. Confirm the intended new version tag does not already exist before creating or pushing it. Never force-push or overwrite an existing release tag. The tag-triggered workflow builds Windows EXE/MSI and creates a draft; it runs Rust and browser tests first and validates installer checksums and updater asset URLs. The owner must review the draft and installer signatures, test install/uninstall/upgrade and file associations on Windows 10/11, and publish manually. Tauri updater signing is distinct from Windows Authenticode/SignPath; no SignPath workflow was present in the supplied source, and no signing service or credentials have been added.

## 5. Website and update service

After publishing, verify the public EXE/MSI links, SHA256SUMS.txt and latest.json. The existing updater points to https://www.sagarsharma.in/downloads/konkan-archiver/latest.json; verify that the Downloads Worker serves the final public release manifest, preserving each signature and its matching installer URL. Verify that the published website app information, download links and privacy policy accurately reflect the released application. Verify an installed older version can check for and install the update. The Downloads Worker retrieves release information dynamically from GitHub; verify the endpoint after publication and allow for cache expiration. Microsoft Store, Linux, Android, macOS and iOS releases are separate future work.
