use bzip2::read::BzDecoder;
use bzip2::write::BzEncoder;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use xz2::read::XzDecoder;
use xz2::write::XzEncoder;
use serde::Serialize;
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{Archive, ArchiveEntry, ArchiveReader, ArchiveWriter, Password, SourceReader};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tauri_plugin_opener::OpenerExt;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};
mod iso;
mod rar;
mod wim;
use tauri_plugin_updater::UpdaterExt;

const STREAM_BUF_SIZE: usize = 64 * 1024;
const MAX_ENTRIES: usize = 500_000;
const MAX_PATH_DEPTH: usize = 128;
const BOMB_RATIO_THRESHOLD_BYTES: u64 = 256 * 1024 * 1024; // 256 MB
const MAX_EXPANSION_RATIO: u64 = 1000;
const MAX_THUMBNAIL_BYTES: u64 = 20 * 1024 * 1024; // 20 MB per preview image
const CANCELLED_ERR: &str = "Operation cancelled by user.";

struct CancelState(Arc<AtomicBool>);

struct SessionTempState {
    dir: PathBuf,
    counter: AtomicU64,
    created: bool,
}

impl SessionTempState {
    fn next_subdir(&self, prefix: &str) -> Result<PathBuf, String> {
        let id = self.counter.fetch_add(1, Ordering::Relaxed);
        let sub = self.dir.join(format!("{}_{}", prefix, id));
        if !self.created { return Err("Could not create a private temporary session folder.".into()); }
        let meta = fs::symlink_metadata(&self.dir).map_err(|e| e.to_string())?;
        if !meta.is_dir() || is_symlink_or_reparse(&meta) {
            return Err("Unsafe temporary session folder.".into());
        }
        fs::create_dir(&sub)
            .map_err(|e| format!("Failed to create temporary folder: {}", e))?;
        Ok(sub)
    }
}

#[derive(Serialize, Clone)]
struct ArchiveItemInfo {
    name: String,
    size: u64,
    is_dir: bool,
    encrypted: bool,
    modified: Option<i64>,
}

#[derive(Serialize, Clone)]
struct ArchivePreview {
    items: Vec<ArchiveItemInfo>,
    total_files: usize,
    total_size: u64,
    requires_password: bool,
}

#[derive(Serialize, Clone)]
struct OperationProgress {
    phase: String,
    current_file: String,
    processed_bytes: u64,
    total_bytes: u64,
    percent: f64,
    speed_bps: u64,
    eta_seconds: Option<u64>,
    files_done: usize,
    total_files: usize,
}

struct ProgressInner {
    app: Option<AppHandle>,
    phase: String,
    started: Instant,
    processed_bytes: AtomicU64,
    total_bytes: u64,
    files_done: AtomicU64,
    total_files: usize,
    state: Mutex<(String, Instant)>,
}

#[derive(Clone)]
struct ProgressTracker {
    inner: Arc<ProgressInner>,
}

impl ProgressTracker {
    fn new(app: Option<AppHandle>, phase: &str, total_bytes: u64, total_files: usize) -> Self {
        let now = Instant::now();
        Self {
            inner: Arc::new(ProgressInner {
                app,
                phase: phase.to_string(),
                started: now,
                processed_bytes: AtomicU64::new(0),
                total_bytes,
                files_done: AtomicU64::new(0),
                total_files,
                state: Mutex::new((String::new(), now)),
            }),
        }
    }

    fn set_current_file(&self, name: &str) {
        if let Ok(mut guard) = self.inner.state.lock() {
            guard.0 = name.to_string();
        }
        self.emit(false);
    }

    fn inc_file_done(&self) {
        self.inner.files_done.fetch_add(1, Ordering::Relaxed);
        self.emit(false);
    }

    fn add_bytes(&self, n: u64) -> u64 {
        let total = self.inner.processed_bytes.fetch_add(n, Ordering::Relaxed) + n;
        self.emit(false);
        total
    }

    fn emit(&self, force: bool) {
        let Some(ref app) = self.inner.app else {
            return;
        };

        let now = Instant::now();
        let current_file = {
            let Ok(mut guard) = self.inner.state.lock() else {
                return;
            };
            if !force && now.duration_since(guard.1).as_millis() < 75 {
                return;
            }
            guard.1 = now;
            guard.0.clone()
        };

        let processed = self.inner.processed_bytes.load(Ordering::Relaxed);
        let total = self.inner.total_bytes;
        let files_done = self.inner.files_done.load(Ordering::Relaxed) as usize;
        let elapsed = now.duration_since(self.inner.started).as_secs_f64();

        let speed_bps = if elapsed > 0.05 {
            (processed as f64 / elapsed) as u64
        } else {
            0
        };

        let percent = if total > 0 {
            ((processed as f64 / total as f64) * 100.0).min(100.0)
        } else if self.inner.total_files > 0 {
            ((files_done as f64 / self.inner.total_files as f64) * 100.0).min(100.0)
        } else {
            0.0
        };

        let eta_seconds = if total > processed && speed_bps > 0 {
            Some((total - processed) / speed_bps)
        } else {
            None
        };

        let _ = app.emit(
            "operation-progress",
            OperationProgress {
                phase: self.inner.phase.clone(),
                current_file,
                processed_bytes: processed,
                total_bytes: total,
                percent,
                speed_bps,
                eta_seconds,
                files_done,
                total_files: self.inner.total_files,
            },
        );
    }
}

struct ProgressReader<R> {
    inner: R,
    tracker: ProgressTracker,
    cancel: Arc<AtomicBool>,
}

impl<R: Read> ProgressReader<R> {
    fn new(inner: R, tracker: ProgressTracker, cancel: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            tracker,
            cancel,
        }
    }
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Other, CANCELLED_ERR));
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.tracker.add_bytes(n as u64);
        }
        Ok(n)
    }
}

fn ymd_hms_to_unix(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> Option<i64> {
    if !(1970..=2107).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + (doe as i64) - 719468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn image_mime_for_path(path: &str) -> Option<&'static str> {
    let lower = path.to_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if lower.ends_with(".png") {
        Some("image/png")
    } else if lower.ends_with(".webp") {
        Some("image/webp")
    } else if lower.ends_with(".gif") {
        Some("image/gif")
    } else if lower.ends_with(".bmp") {
        Some("image/bmp")
    } else {
        None
    }
}

fn normalize_archive_path(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    s.trim_matches('/').to_string()
}

fn join_archive_path(folder: &str, rel: &str) -> String {
    let f = normalize_archive_path(folder);
    let r = normalize_archive_path(rel);
    if f.is_empty() {
        r
    } else if r.is_empty() {
        f
    } else {
        format!("{}/{}", f, r)
    }
}

fn normalize_selection_list(selected_paths: Option<Vec<String>>) -> Option<Vec<String>> {
    let items: Vec<String> = selected_paths?
        .into_iter()
        .map(|s| normalize_archive_path(&s))
        .filter(|s| !s.is_empty())
        .collect();
    // None means Extract All; an explicitly empty selection means no files.
    Some(items)
}

fn is_selected(entry_norm: &str, selected: Option<&[String]>) -> bool {
    let Some(sel_list) = selected else {
        return true;
    };
    if sel_list.is_empty() {
        return false;
    }
    sel_list.iter().any(|sel| {
        entry_norm == sel
            || entry_norm
                .strip_prefix(sel.as_str())
                .map_or(false, |rest| rest.starts_with('/'))
    })
}

fn apply_strip_prefix(entry_norm: &str, strip: Option<&str>) -> String {
    if let Some(prefix) = strip {
        if let Some(rest) = entry_norm.strip_prefix(prefix) {
            if let Some(trimmed) = rest.strip_prefix('/') {
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    entry_norm.to_string()
}

fn is_windows_reserved_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']);
    let stem = trimmed.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "CONIN$" | "CONOUT$"
            | "COM¹" | "COM²" | "COM³" | "LPT¹" | "LPT²" | "LPT³"
    )
}

fn validate_single_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Name cannot be empty.".into());
    }
    if trimmed == "." || trimmed == ".." || name.ends_with([' ', '.']) || name.chars().any(char::is_control) {
        return Err("Invalid file or folder name.".into());
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.contains('*')
        || trimmed.contains('?')
        || trimmed.contains('"')
        || trimmed.contains('<')
        || trimmed.contains('>')
        || trimmed.contains('|')
    {
        return Err("Name contains invalid filename characters.".into());
    }
    if is_windows_reserved_name(trimmed) {
        return Err("Reserved Windows device names are not allowed.".into());
    }
    Ok(trimmed.to_string())
}

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn safe_join(base_dir: &Path, entry_name: &str) -> Result<PathBuf, String> {
    if entry_name.contains('\0') {
        return Err(format!(
            "Security block: NUL byte in entry path ({})",
            entry_name
        ));
    }

    let normalized = entry_name.replace('\\', "/");
    let rel_path = Path::new(&normalized);
    let mut clean = PathBuf::new();
    let mut depth = 0usize;

    for component in rel_path.components() {
        match component {
            Component::Normal(part) => {
                let part_str = part.to_string_lossy();
                if part_str.ends_with([' ', '.']) || part_str.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c)) {
                    return Err(format!(
                        "Security block: unsafe Windows filename in path ({})",
                        entry_name
                    ));
                }
                if is_windows_reserved_name(&part_str) {
                    return Err(format!(
                        "Security block: reserved Windows device name in archive ({})",
                        entry_name
                    ));
                }
                depth += 1;
                if depth > MAX_PATH_DEPTH {
                    return Err(format!(
                        "Security block: path depth exceeds limit ({})",
                        entry_name
                    ));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            _ => {
                return Err(format!(
                    "Security block: unsafe path traversal detected in archive ({})",
                    entry_name
                ));
            }
        }
    }

    if clean.as_os_str().is_empty() {
        return Err("Invalid empty entry path".into());
    }

    Ok(base_dir.join(clean))
}

fn ensure_safe_target_path(base_dir: &Path, target: &Path) -> Result<(), String> {
    let root_meta = fs::symlink_metadata(base_dir).map_err(|e| e.to_string())?;
    if !root_meta.is_dir() || is_symlink_or_reparse(&root_meta) {
        return Err("Security block: unsafe extraction root (link or junction).".into());
    }
    let canon_base = fs::canonicalize(base_dir)
        .map_err(|e| format!("Cannot resolve destination folder: {}", e))?;

    let rel = target
        .strip_prefix(base_dir)
        .map_err(|_| "Security block: resolved target escaped destination folder.".to_string())?;

    let mut cur = base_dir.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if is_symlink_or_reparse(&meta) {
                return Err(format!(
                    "Security block: refused to write through symbolic link or junction ({})",
                    cur.display()
                ));
            }
        }
    }

    if let Some(parent) = target.parent() {
        if parent.exists() {
            let canon_parent = fs::canonicalize(parent)
                .map_err(|e| format!("Cannot verify target directory: {}", e))?;
            if !canon_parent.starts_with(&canon_base) {
                return Err("Security block: target directory escaped destination boundary.".into());
            }
        }
    }

    Ok(())
}

fn ensure_extract_target(base: &Path, target: &Path, canonical_src: &Path) -> Result<(), String> {
    ensure_safe_target_path(base, target)?;
    if fs::canonicalize(target).ok().as_deref() == Some(canonical_src) {
        return Err("Security block: extraction would replace the source archive.".into());
    }
    Ok(())
}

fn check_bomb_ratio(written_total: u64, compressed_archive_size: u64) -> Result<(), String> {
    if written_total > BOMB_RATIO_THRESHOLD_BYTES && compressed_archive_size > 0 {
        let ratio = written_total / compressed_archive_size;
        if ratio > MAX_EXPANSION_RATIO {
            return Err(format!(
                "Security block: archive expansion ratio ({}:1) exceeded safety limit (possible archive bomb).",
                ratio
            ));
        }
    }
    Ok(())
}

fn archive_folder_stem(archive_path: &Path) -> String {
    let file_name = archive_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let lower = file_name.to_lowercase();

    let stem = if lower.ends_with(".tar.zst") || lower.ends_with(".tar.bz2") {
    &file_name[..file_name.len() - 8]
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tar.xz") {
        &file_name[..file_name.len() - 7]
    } else if lower.ends_with(".tzst") || lower.ends_with(".tbz2") {
        &file_name[..file_name.len() - 5]
    } else if lower.ends_with(".zip")
        || lower.ends_with(".tar")
        || lower.ends_with(".zst")
        || lower.ends_with(".iso")
        || lower.ends_with(".tgz")
        || lower.ends_with(".txz")
        || lower.ends_with(".bz2")
    {
        &file_name[..file_name.len() - 4]
    } else if lower.ends_with(".7z") || lower.ends_with(".gz") || lower.ends_with(".xz") {
        &file_name[..file_name.len() - 3]
    } else {
        archive_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("extracted")
    };

    let cleaned = stem.trim().trim_end_matches('.');
    if cleaned.is_empty() || is_windows_reserved_name(cleaned) {
        "extracted_archive".to_string()
    } else {
        cleaned.to_string()
    }
}

fn resolve_extract_dest(
    archive_path: &Path,
    output_dir: &str,
    extract_to_subfolder: bool,
) -> Result<PathBuf, String> {
    let base = PathBuf::from(output_dir);
    if extract_to_subfolder {
        let folder = archive_folder_stem(archive_path);
        safe_join(&base, &folder)
    } else {
        Ok(base)
    }
}

fn unique_sibling_path(path: &Path, tag: &str) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent.join(format!(
        ".{}.konkan_{}_{}_{}",
        file_name,
        tag,
        std::process::id(),
        nanos
    ))
}

fn atomic_replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    // Never rename a directory or reparse point out of the way. A sibling
    // rename replaces the directory entry, rather than truncating a hard link.
    let result = (|| -> Result<(), String> {
        match fs::symlink_metadata(dest) {
            Ok(meta) if !meta.is_file() || is_symlink_or_reparse(&meta) => {
                return Err("Refusing to replace a directory, link or special file.".into());
            }
            Ok(_) => {},
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            Err(e) => return Err(e.to_string()),
        }
        fs::rename(tmp, dest).map_err(|e| format!("Cannot finalize file (it may be open in another app): {}", e))
    })();
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}

fn stream_entry_to_file<R: Read + ?Sized>(
    reader: &mut R,
    target: &Path,
    expected_max_bytes: Option<u64>,
    archive_file_size: u64,
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let parent = target.parent().ok_or("Invalid extraction destination.")?;
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create folder: {}", e))?;
    let tmp = unique_sibling_path(&parent.join("konkan-output"), "extract");
    let file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
        .map_err(|e| format!("Failed to create temporary output: {}", e))?;
    let result = (|| -> Result<(), String> {
        let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, file);
        let mut buf = vec![0u8; STREAM_BUF_SIZE];
        let mut entry_written = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
            let n = reader.read(&mut buf).map_err(|e| format!("Read error while extracting '{}': {}", target.display(), e))?;
            if n == 0 { break; }
            entry_written = entry_written.checked_add(n as u64).ok_or("Entry size overflow.")?;
            if expected_max_bytes.is_some_and(|limit| entry_written > limit) {
                return Err(format!("Security block: entry '{}' expanded beyond its declared size.", target.display()));
            }
            let total_written = tracker.add_bytes(n as u64);
            check_bomb_ratio(total_written, archive_file_size)?;
            writer.write_all(&buf[..n]).map_err(|e| format!("Disk write error on '{}': {}", target.display(), e))?;
        }
        if expected_max_bytes.is_some_and(|size| entry_written != size) {
            return Err(format!("Entry '{}' is shorter than its declared size.", target.display()));
        }
        writer.flush().map_err(|e| format!("Failed to flush '{}': {}", target.display(), e))?;
        drop(writer);
        if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
        atomic_replace_file(&tmp, target)
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result
}

fn scan_inputs_totals(inputs: &[String], cancel: &Arc<AtomicBool>) -> Result<(u64, usize), String> {
    let mut total_bytes = 0u64;
    let mut total_files = 0usize;

    for input in inputs {
        if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
        let src = Path::new(input);
        if !src.exists() {
            return Err(format!("Input path not found: {}", input));
        }
        let meta = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
        if is_symlink_or_reparse(&meta) || (!meta.is_file() && !meta.is_dir()) {
            return Err(format!("Unsupported linked or special input: {}", src.display()));
        }
        if src.is_file() {
            total_files += 1;
            total_bytes += fs::metadata(src).map(|m| m.len()).unwrap_or(0);
        } else if src.is_dir() {
            for entry_res in WalkDir::new(src) {
                if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
                let entry = entry_res.map_err(|e| format!("Failed scanning folder: {}", e))?;
                let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
                if is_symlink_or_reparse(&meta) || (!meta.is_file() && !meta.is_dir()) {
                    return Err(format!("Unsupported linked or special input: {}", entry.path().display()));
                }
                if entry.path().is_file() {
                    total_files += 1;
                    total_bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
    }

    Ok((total_bytes, total_files))
}

fn list_tar_stream<R: Read>(mut archive: tar::Archive<R>) -> Result<ArchivePreview, String> {
    let mut items = Vec::new();
    let mut total_files = 0usize;
    let mut total_size = 0u64;
    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        if items.len() >= MAX_ENTRIES {
            return Err(format!("Security block: archive contains more than {} entries.", MAX_ENTRIES));
        }
        let entry = entry_res.map_err(|e| e.to_string())?;
        let path_str = entry.path().map_err(|e| e.to_string())?.to_string_lossy().to_string();
        let size = entry.size();
        let is_dir = entry.header().entry_type().is_dir();
        let modified = entry.header().mtime().ok().map(|t| t as i64);
        if !is_dir {
            total_files += 1;
            total_size = total_size.saturating_add(size);
        }
        items.push(ArchiveItemInfo { name: path_str, size, is_dir, encrypted: false, modified });
    }
    Ok(ArchivePreview { items, total_files, total_size, requires_password: false })
}

fn list_single_compressed_file(src: &Path) -> ArchivePreview {
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let meta = fs::metadata(src).ok();
    let compressed_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let modified = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    ArchivePreview {
        items: vec![ArchiveItemInfo {
            name: stem,
            size: compressed_size,
            is_dir: false,
            encrypted: false,
            modified,
        }],
        total_files: 1,
        total_size: compressed_size,
        requires_password: false,
    }
}

fn list_archive_contents_sync(
    archive_path: &str,
    password: Option<String>,
) -> Result<ArchivePreview, String> {
    let src = Path::new(archive_path);
    if !src.exists() {
        return Err("Archive file not found.".into());
    }

    let lower = archive_path.to_lowercase();
    let clean_pass = password.filter(|p| !p.trim().is_empty());
    let mut items = Vec::new();
    let mut total_files = 0usize;
    let mut total_size = 0u64;
    let mut requires_password = false;

    if lower.ends_with(".wim") {
        return wim::list(src);
    }
    if lower.ends_with(".rar") {
        return rar::list(src);
    }
    if lower.ends_with(".zip") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        let mut archive = ZipArchive::new(BufReader::new(file)).map_err(|e| e.to_string())?;

        if archive.len() > MAX_ENTRIES {
            return Err(format!(
                "Security block: archive contains more than {} entries.",
                MAX_ENTRIES
            ));
        }

        for i in 0..archive.len() {
            match archive.by_index_raw(i) {
                Ok(entry) => {
                    let is_dir = entry.is_dir();
                    let size = entry.size();
                    let encrypted = entry.encrypted();
                    let modified = entry.last_modified().and_then(|dt| {
                        ymd_hms_to_unix(
                            dt.year() as i64,
                            dt.month() as i64,
                            dt.day() as i64,
                            dt.hour() as i64,
                            dt.minute() as i64,
                            dt.second() as i64,
                        )
                    });
                    if encrypted {
                        requires_password = true;
                    }
                    if !is_dir {
                        total_files += 1;
                        total_size = total_size.saturating_add(size);
                    }
                    items.push(ArchiveItemInfo {
                        name: entry.name().to_string(),
                        size,
                        is_dir,
                        encrypted,
                        modified,
                    });
                }
                Err(_) => {
                    requires_password = true;
                }
            }
        }
    } else if lower.ends_with(".7z") {
        let mut file = File::open(src).map_err(|e| e.to_string())?;
        let pw = clean_pass
            .as_deref()
            .map(Password::from)
            .unwrap_or_else(Password::empty);

        match Archive::read(&mut file, &pw) {
            Ok(archive) => {
                if archive.files.len() > MAX_ENTRIES {
                    return Err(format!(
                        "Security block: archive contains more than {} entries.",
                        MAX_ENTRIES
                    ));
                }
                let has_encrypted_block = archive.blocks.iter().any(|b| {
                    b.coders
                        .iter()
                        .any(|c| c.encoder_method_id() == [0x06, 0xF1, 0x07, 0x01])
                });
                if has_encrypted_block {
                    requires_password = true;
                }
                for entry in &archive.files {
                    let is_dir = entry.is_directory();
                    let size = entry.size();
                    let modified = if entry.has_last_modified_date {
                        let sys: SystemTime = entry.last_modified_date.into();
                        sys.duration_since(UNIX_EPOCH)
                            .ok()
                            .map(|d| d.as_secs() as i64)
                    } else {
                        None
                    };
                    if !is_dir {
                        total_files += 1;
                        total_size = total_size.saturating_add(size);
                    }
                    items.push(ArchiveItemInfo {
                        name: entry.name().to_string(),
                        size,
                        is_dir,
                        encrypted: has_encrypted_block || clean_pass.is_some(),
                        modified,
                    });
                }
            }
            Err(_) => {
                return Ok(ArchivePreview {
                    items: vec![],
                    total_files: 0,
                    total_size: 0,
                    requires_password: true,
                });
            }
        }
    } else if lower.ends_with(".tar.zst") || lower.ends_with(".tzst") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        let decoder =
            zstd::stream::read::Decoder::new(BufReader::new(file)).map_err(|e| e.to_string())?;
        let mut archive = tar::Archive::new(decoder);

        for entry_res in archive.entries().map_err(|e| e.to_string())? {
            if items.len() >= MAX_ENTRIES {
                return Err(format!(
                    "Security block: archive contains more than {} entries.",
                    MAX_ENTRIES
                ));
            }
            let entry = entry_res.map_err(|e| e.to_string())?;
            let path_str = entry
                .path()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .to_string();
            let size = entry.size();
            let is_dir = entry.header().entry_type().is_dir();
            let modified = entry.header().mtime().ok().map(|t| t as i64);
            if !is_dir {
                total_files += 1;
                total_size = total_size.saturating_add(size);
            }
            items.push(ArchiveItemInfo {
                name: path_str,
                size,
                is_dir,
                encrypted: false,
                modified,
            });
        }
    } else if lower.ends_with(".tar") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        let mut archive = tar::Archive::new(BufReader::new(file));

        for entry_res in archive.entries().map_err(|e| e.to_string())? {
            if items.len() >= MAX_ENTRIES {
                return Err(format!(
                    "Security block: archive contains more than {} entries.",
                    MAX_ENTRIES
                ));
            }
            let entry = entry_res.map_err(|e| e.to_string())?;
            let path_str = entry
                .path()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .to_string();
            let size = entry.size();
            let is_dir = entry.header().entry_type().is_dir();
            let modified = entry.header().mtime().ok().map(|t| t as i64);
            if !is_dir {
                total_files += 1;
                total_size = total_size.saturating_add(size);
            }
            items.push(ArchiveItemInfo {
                name: path_str,
                size,
                is_dir,
                encrypted: false,
                modified,
            });
        }
    } else if lower.ends_with(".zst") {
        let stem = src
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let meta = fs::metadata(src).ok();
        let compressed_size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        total_files = 1;
        total_size = compressed_size;
        items.push(ArchiveItemInfo {
            name: stem,
            size: compressed_size,
            is_dir: false,
            encrypted: false,
            modified,
        });
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        return list_tar_stream(tar::Archive::new(GzDecoder::new(BufReader::new(file))));
    } else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        return list_tar_stream(tar::Archive::new(BzDecoder::new(BufReader::new(file))));
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        return list_tar_stream(tar::Archive::new(XzDecoder::new(BufReader::new(file))));
    } else if lower.ends_with(".gz") || lower.ends_with(".bz2") || lower.ends_with(".xz") {
        return Ok(list_single_compressed_file(src));    
    } else if lower.ends_with(".iso") {
    return iso::list_iso_contents(src);
    } else {
        return Err("Unsupported archive format.".into());
    }

    Ok(ArchivePreview {
        items,
        total_files,
        total_size,
        requires_password,
    })
}

fn append_tar_file<W: Write>(
    tar_builder: &mut tar::Builder<W>,
    src_path: &Path,
    archive_name: &str,
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let meta = fs::metadata(src_path).map_err(|e| e.to_string())?;
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(meta.len());
    header.set_mode(0o644);
    if let Ok(modified) = meta.modified() {
        if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
            header.set_mtime(dur.as_secs());
        }
    }
    header.set_cksum();

    tracker.set_current_file(archive_name);
    let f = File::open(src_path).map_err(|e| e.to_string())?;
    let mut pr = ProgressReader::new(
        BufReader::with_capacity(STREAM_BUF_SIZE, f),
        tracker.clone(),
        cancel.clone(),
    );
    tar_builder
        .append_data(&mut header, archive_name, &mut pr)
        .map_err(|e| e.to_string())?;
    tracker.inc_file_done();
    Ok(())
}

fn append_tar_dir<W: Write>(
    tar_builder: &mut tar::Builder<W>,
    archive_name: &str,
) -> Result<(), String> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(0);
    header.set_mode(0o755);
    header.set_cksum();
    tar_builder
        .append_data(
            &mut header,
            format!("{}/", archive_name.trim_end_matches('/')),
            io::empty(),
        )
        .map_err(|e| e.to_string())
}

fn zip_store_media(src_path: &Path, zip_level: i64, clean_pass: Option<&str>) -> bool {
    // Fast ZIP skips common already-compressed formats; other modes retain Deflate.
    let ext = src_path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
    zip_level <= 3 && clean_pass.is_none() && matches!(ext.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "avif" | "heic" | "mp4" | "mkv" | "mov" |
        "webm" | "mp3" | "aac" | "flac" | "ogg" | "zip" | "7z" | "rar" | "gz" | "xz" | "bz2" | "zst")
}

fn stream_file_into_zip<W: Write + io::Seek>(
    writer: &mut ZipWriter<W>,
    src_path: &Path,
    archive_name: &str,
    zip_level: i64,
    clean_pass: Option<&str>,
    copy_buf: &mut [u8],
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    tracker.set_current_file(archive_name);
    let size = fs::metadata(src_path).map_err(|e| e.to_string())?.len();
    let store = zip_store_media(src_path, zip_level, clean_pass);
    let mut opts = SimpleFileOptions::default()
        // Reserve ZIP64 metadata before writing files near the 4 GiB limit.
        .large_file(size >= 4_000_000_000);
    opts = if store {
        opts.compression_method(CompressionMethod::Stored)
    } else {
        opts.compression_method(CompressionMethod::Deflated).compression_level(Some(zip_level))
    };
    if let Some(pw) = clean_pass {
        opts = opts.with_aes_encryption(AesMode::Aes256, pw);
    }
    writer
        .start_file(archive_name, opts)
        .map_err(|e| e.to_string())?;
    let mut f = BufReader::with_capacity(
        STREAM_BUF_SIZE,
        File::open(src_path).map_err(|e| e.to_string())?,
    );
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_ERR.into());
        }
        let n = f.read(copy_buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&copy_buf[..n])
            .map_err(|e| e.to_string())?;
        tracker.add_bytes(n as u64);
    }
    tracker.inc_file_done();
    Ok(())
}

// Parallel ZIP compression for independent, medium-sized files. Large files,
// encrypted files and tiny jobs retain the existing streaming path.
const ZIP_PARALLEL_MIN: u64 = 256 * 1024;
const ZIP_PARALLEL_MAX: u64 = 8 * 1024 * 1024;
const ZIP_SHARD_CAP: u64 = 10 * 1024 * 1024;

struct CappedZipShard(io::Cursor<Vec<u8>>);

impl Write for CappedZipShard {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.position().saturating_add(bytes.len() as u64) > ZIP_SHARD_CAP {
            return Err(io::Error::new(io::ErrorKind::Other, "Input grew beyond the ZIP worker limit; retry with the source unchanged."));
        }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

impl io::Seek for CappedZipShard {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        io::Seek::seek(&mut self.0, pos)
    }
}

type ZipJob = (PathBuf, String);

fn zip_worker_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get().min(4)).unwrap_or(1)
}

fn flush_zip_jobs<W: Write + io::Seek>(
    writer: &mut ZipWriter<W>, jobs: &mut Vec<ZipJob>, zip_level: i64,
    tracker: &ProgressTracker, cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    if jobs.is_empty() { return Ok(()); }
    if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
    if jobs.len() == 1 {
        let (path, name) = jobs.pop().unwrap();
        return stream_file_into_zip(writer, &path, &name, zip_level, None,
            &mut vec![0; STREAM_BUF_SIZE], tracker, cancel);
    }
    let batch = std::mem::take(jobs);
    let shards = std::thread::scope(|scope| {
        let handles: Vec<_> = batch.into_iter().map(|(path, name)| {
            scope.spawn(move || -> Result<io::Cursor<Vec<u8>>, String> {
                let mut shard = ZipWriter::new(CappedZipShard(io::Cursor::new(Vec::new())));
                stream_file_into_zip(&mut shard, &path, &name, zip_level, None,
                    &mut vec![0; STREAM_BUF_SIZE], tracker, cancel)?;
                let shard = shard.finish().map_err(|e| e.to_string())?;
                Ok(shard.0)
            })
        }).collect();
        // Join every worker, including on errors, before returning to the caller.
        let results: Vec<_> = handles.into_iter().map(|handle| {
            handle.join().map_err(|_| "ZIP compression worker failed.".to_string()).and_then(|r| r)
        }).collect();
        results.into_iter().collect::<Result<Vec<_>, String>>()
    })?;
    for shard in shards {
        if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
        let mut archive = ZipArchive::new(shard).map_err(|e| e.to_string())?;
        let raw = archive.by_index_raw(0).map_err(|e| e.to_string())?;
        writer.raw_copy_file(raw).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn queue_zip_file<W: Write + io::Seek>(
    writer: &mut ZipWriter<W>, jobs: &mut Vec<ZipJob>, path: &Path, name: &str,
    zip_level: i64, clean_pass: Option<&str>, workers: usize, copy_buf: &mut [u8],
    tracker: &ProgressTracker, cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) {
        return Err(format!("Unsupported linked or special input: {}", path.display()));
    }
    let eligible = workers > 1 && clean_pass.is_none()
        && (ZIP_PARALLEL_MIN..=ZIP_PARALLEL_MAX).contains(&meta.len())
        && !zip_store_media(path, zip_level, clean_pass);
    if eligible {
        jobs.push((path.to_path_buf(), name.to_string()));
        if jobs.len() >= workers {
            flush_zip_jobs(writer, jobs, zip_level, tracker, cancel)?;
        }
        Ok(())
    } else {
        flush_zip_jobs(writer, jobs, zip_level, tracker, cancel)?;
        stream_file_into_zip(writer, path, name, zip_level, clean_pass, copy_buf, tracker, cancel)
    }
}

fn write_tar_inputs<W: Write>(
    tar_builder: &mut tar::Builder<W>,
    inputs: &[String],
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    for input in inputs {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_ERR.into());
        }
        let src = Path::new(input);
        if src.is_file() {
            let name = src.file_name().ok_or("Invalid filename")?.to_string_lossy().to_string();
            append_tar_file(tar_builder, src, &name, tracker, cancel)?;
        } else if src.is_dir() {
            let parent = src.parent().unwrap_or_else(|| Path::new(""));
            for entry_res in WalkDir::new(src) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED_ERR.into());
                }
                let entry = entry_res.map_err(|e| format!("Failed reading folder: {}", e))?;
                let path = entry.path();
                let rel = path.strip_prefix(parent).map_err(|e| e.to_string())?;
                let name = rel.to_string_lossy().replace('\\', "/");
                if path.is_dir() {
                    append_tar_dir(tar_builder, &name)?;
                } else {
                    append_tar_file(tar_builder, path, &name, tracker, cancel)?;
                }
            }
        }
    }
    Ok(())
}

fn stream_single_file_to_writer<W: Write>(
    inputs: &[String],
    writer: &mut W,
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    if inputs.len() != 1 || !Path::new(&inputs[0]).is_file() {
        return Err("Single-file formats (.gz, .bz2, .xz, .zst) only support one file. Use the matching .tar.* format for multiple files or folders.".into());
    }
    let src = Path::new(&inputs[0]);
    let name = src.file_name().unwrap_or_default().to_string_lossy().to_string();
    tracker.set_current_file(&name);
    let f = File::open(src).map_err(|e| e.to_string())?;
    let mut pr = ProgressReader::new(BufReader::with_capacity(STREAM_BUF_SIZE, f), tracker.clone(), cancel.clone());
    io::copy(&mut pr, writer).map_err(|e| e.to_string())?;
    tracker.inc_file_done();
    Ok(())
}

// Bound solid blocks to limit the cost of selective extraction and open handles.
const SOLID_BLOCK_BYTES: u64 = 32 * 1024 * 1024;
const SOLID_BLOCK_FILES: usize = 64;

type SolidReader = SourceReader<ProgressReader<BufReader<File>>>;

fn flush_solid_block(
    writer: &mut ArchiveWriter<File>,
    entries: &mut Vec<ArchiveEntry>,
    readers: &mut Vec<SolidReader>,
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    if entries.is_empty() { return Ok(()); }
    if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
    let count = entries.len();
    writer.push_archive_entries(std::mem::take(entries), std::mem::take(readers))
        .map_err(|e| e.to_string())?;
    for _ in 0..count { tracker.inc_file_done(); }
    Ok(())
}

fn validate_compression_destination(inputs: &[String], dest: &Path) -> Result<(), String> {
    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(parent).map_err(|e| format!("Cannot access destination folder: {}", e))?;
    let name = dest.file_name().ok_or("Invalid archive destination")?;
    let resolved = parent.join(name);
    if let Ok(meta) = fs::symlink_metadata(dest) {
        if !meta.is_file() || is_symlink_or_reparse(&meta) {
            return Err("Destination must be a regular file, not a directory or link.".into());
        }
    }
    let existing = fs::canonicalize(dest).ok();
    for input in inputs {
        let src = fs::canonicalize(input).map_err(|e| format!("Cannot access input: {}", e))?;
        if src == resolved || existing.as_ref() == Some(&src) || (src.is_dir() && resolved.starts_with(&src)) {
            return Err("Choose a destination outside the selected source files and folders.".into());
        }
    }
    Ok(())
}

fn zstd_workers(total_bytes: u64, level: u32) -> u32 {
    // Small jobs and high-ratio jobs avoid the additional worker memory.
    if total_bytes < 32 * 1024 * 1024 || level >= 7 { return 0; }
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    if cpus < 2 { 0 } else { cpus.min(4) as u32 }
}

fn compress_items_sync(
    app: Option<AppHandle>,
    cancel: Arc<AtomicBool>,
    inputs: Vec<String>,
    output_path: String,
    format: String,
    password: Option<String>,
    level: Option<u32>,
    encrypt_header: Option<bool>,
) -> Result<String, String> {
    if inputs.is_empty() {
        return Err("No files or folders selected.".into());
    }

    let (total_bytes, total_files) = scan_inputs_totals(&inputs, &cancel)?;
    let tracker = ProgressTracker::new(app, "Compressing", total_bytes, total_files);
    tracker.emit(true);

    let destination = Path::new(&output_path);
    validate_compression_destination(&inputs, destination)?;
    let temp = unique_sibling_path(destination, "create");
    // Reserve our temporary output before any encoder opens it.
    fs::OpenOptions::new().write(true).create_new(true).open(&temp)
        .map_err(|e| format!("Cannot create temporary archive: {}", e))?;
    let out = temp.as_path();
    let clean_pass = password.filter(|p| !p.trim().is_empty());
    let comp_level = level.unwrap_or(6);
    let should_encrypt_header = encrypt_header.unwrap_or(false);

    let result: Result<(), String> = match format.as_str() {
        "zip" => (|| {
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut writer = ZipWriter::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file));
            let zip_level = comp_level.min(9) as i64;
            let mut copy_buf = vec![0u8; STREAM_BUF_SIZE];
            let workers = zip_worker_count();
            let mut jobs = Vec::new();

            for input in &inputs {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED_ERR.into());
                }
                let src = Path::new(input);
                let root_name = src
                    .file_name()
                    .ok_or("Invalid input filename")?
                    .to_string_lossy()
                    .to_string();

                if src.is_file() {
                    queue_zip_file(
                        &mut writer,
                        &mut jobs,
                        src,
                        &root_name,
                        zip_level,
                        clean_pass.as_deref(),
                        workers,
                        &mut copy_buf,
                        &tracker,
                        &cancel,
                    )?;
                } else if src.is_dir() {
                    let parent = src.parent().unwrap_or_else(|| Path::new(""));
                    for entry_res in WalkDir::new(src) {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(CANCELLED_ERR.into());
                        }
                        let entry =
                            entry_res.map_err(|e| format!("Failed reading folder: {}", e))?;
                        let path = entry.path();
                        let rel = path.strip_prefix(parent).map_err(|e| e.to_string())?;
                        let name = rel.to_string_lossy().replace('\\', "/");

                        if path.is_dir() {
                            flush_zip_jobs(&mut writer, &mut jobs, zip_level, &tracker, &cancel)?;
                            writer
                                .add_directory(format!("{}/", name), SimpleFileOptions::default())
                                .map_err(|e| e.to_string())?;
                        } else {
                            queue_zip_file(
                                &mut writer,
                                &mut jobs,
                                path,
                                &name,
                                zip_level,
                                clean_pass.as_deref(),
                                workers,
                                &mut copy_buf,
                                &tracker,
                                &cancel,
                            )?;
                        }
                    }
                }
            }
            flush_zip_jobs(&mut writer, &mut jobs, zip_level, &tracker, &cancel)?;
            let mut output = writer.finish().map_err(|e| e.to_string())?;
            output.flush().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "7z" => (|| {
            let mut sz = ArchiveWriter::create(out).map_err(|e| e.to_string())?;
            let lzma_level = comp_level.min(9);

            if let Some(ref pw) = clean_pass {
                sz.set_content_methods(vec![
                    AesEncoderOptions::new(Password::from(pw.as_str())).into(),
                    Lzma2Options::from_level(lzma_level).into(),
                ]);
                sz.set_encrypt_header(should_encrypt_header);
            } else {
                sz.set_content_methods(vec![Lzma2Options::from_level(lzma_level).into()]);
                sz.set_encrypt_header(false);
            }

            // Balanced unencrypted archives use smaller solid blocks to improve ratios
            // on similar files; Maximum keeps the existing 32 MiB/64-file bound.
            let solid = comp_level >= 7 || (comp_level >= 4 && clean_pass.is_none());
            let solid_bytes = if comp_level >= 7 { SOLID_BLOCK_BYTES } else { 8 * 1024 * 1024 };
            let solid_files = if comp_level >= 7 { SOLID_BLOCK_FILES } else { 32 };
            let mut entries = Vec::new();
            let mut readers = Vec::new();
            let mut block_bytes = 0u64;
            let mut add = |path: &Path, name: String| -> Result<(), String> {
                if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
                let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
                if is_symlink_or_reparse(&meta) || (!meta.is_dir() && !meta.is_file()) {
                    return Err(format!("Unsupported linked or special input: {}", path.display()));
                }
                let size = meta.len();
                if !solid || meta.is_dir() || size == 0 || size > solid_bytes {
                    flush_solid_block(&mut sz, &mut entries, &mut readers, &tracker, &cancel)?;
                    block_bytes = 0;
                    if meta.is_dir() {
                        sz.push_archive_entry::<File>(ArchiveEntry::from_path(path, name), None).map_err(|e| e.to_string())?;
                    } else {
                        tracker.set_current_file(&name);
                        let f = File::open(path).map_err(|e| e.to_string())?;
                        let pr = ProgressReader::new(BufReader::with_capacity(STREAM_BUF_SIZE, f), tracker.clone(), cancel.clone());
                        sz.push_archive_entry(ArchiveEntry::from_path(path, name), Some(pr)).map_err(|e| e.to_string())?;
                        tracker.inc_file_done();
                    }
                } else {
                    if entries.len() >= solid_files || block_bytes.saturating_add(size) > solid_bytes {
                        flush_solid_block(&mut sz, &mut entries, &mut readers, &tracker, &cancel)?;
                        block_bytes = 0;
                    }
                    tracker.set_current_file(&name);
                    let f = File::open(path).map_err(|e| e.to_string())?;
                    let pr = ProgressReader::new(BufReader::with_capacity(STREAM_BUF_SIZE, f), tracker.clone(), cancel.clone());
                    entries.push(ArchiveEntry::from_path(path, name));
                    readers.push(SourceReader::new(pr));
                    block_bytes += size;
                }
                Ok(())
            };
            for input in &inputs {
                let src = Path::new(input);
                if src.is_dir() {
                    let parent = src.parent().unwrap_or_else(|| Path::new(""));
                    for entry in WalkDir::new(src).sort_by_file_name() {
                        let entry = entry.map_err(|e| format!("Failed reading folder: {}", e))?;
                        let path = entry.path();
                        let name = path.strip_prefix(parent).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                        add(path, name)?;
                    }
                } else {
                    let name = src.file_name().ok_or("Invalid filename")?.to_string_lossy().to_string();
                    add(src, name)?;
                }
            }
            drop(add);
            flush_solid_block(&mut sz, &mut entries, &mut readers, &tracker, &cancel)?;
            sz.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "tar.zst" => (|| {
            if clean_pass.is_some() {
                return Err(
                    "TAR.ZST does not support passwords. Choose .7z or .zip for AES-256 encryption."
                        .into(),
                );
            }
            let zstd_level = match comp_level {
                0..=3 => 3,
                4..=6 => 6,
                _ => 15,
            };
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut zstd_encoder = zstd::stream::write::Encoder::new(
                BufWriter::with_capacity(STREAM_BUF_SIZE, file),
                zstd_level,
            )
            .map_err(|e| e.to_string())?;
            zstd_encoder.multithread(zstd_workers(total_bytes, comp_level)).map_err(|e| e.to_string())?;
            let mut tar_builder = tar::Builder::new(zstd_encoder);

            for input in &inputs {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED_ERR.into());
                }
                let src = Path::new(input);
                if src.is_file() {
                    let name = src
                        .file_name()
                        .ok_or("Invalid filename")?
                        .to_string_lossy()
                        .to_string();
                    append_tar_file(&mut tar_builder, src, &name, &tracker, &cancel)?;
                } else if src.is_dir() {
                    let parent = src.parent().unwrap_or_else(|| Path::new(""));
                    for entry_res in WalkDir::new(src) {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(CANCELLED_ERR.into());
                        }
                        let entry =
                            entry_res.map_err(|e| format!("Failed reading folder: {}", e))?;
                        let path = entry.path();
                        let rel = path.strip_prefix(parent).map_err(|e| e.to_string())?;
                        let name = rel.to_string_lossy().replace('\\', "/");
                        if path.is_dir() {
                            append_tar_dir(&mut tar_builder, &name)?;
                        } else {
                            append_tar_file(&mut tar_builder, path, &name, &tracker, &cancel)?;
                        }
                    }
                }
            }
            let zstd_encoder = tar_builder.into_inner().map_err(|e| e.to_string())?;
            zstd_encoder.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "tar" => (|| {
            if clean_pass.is_some() {
                return Err(
                    "TAR does not support passwords. Choose .7z or .zip for AES-256 encryption."
                        .into(),
                );
            }
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut tar_builder =
                tar::Builder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file));

            for input in &inputs {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED_ERR.into());
                }
                let src = Path::new(input);
                if src.is_file() {
                    let name = src
                        .file_name()
                        .ok_or("Invalid filename")?
                        .to_string_lossy()
                        .to_string();
                    append_tar_file(&mut tar_builder, src, &name, &tracker, &cancel)?;
                } else if src.is_dir() {
                    let parent = src.parent().unwrap_or_else(|| Path::new(""));
                    for entry_res in WalkDir::new(src) {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(CANCELLED_ERR.into());
                        }
                        let entry =
                            entry_res.map_err(|e| format!("Failed reading folder: {}", e))?;
                        let path = entry.path();
                        let rel = path.strip_prefix(parent).map_err(|e| e.to_string())?;
                        let name = rel.to_string_lossy().replace('\\', "/");
                        if path.is_dir() {
                            append_tar_dir(&mut tar_builder, &name)?;
                        } else {
                            append_tar_file(&mut tar_builder, path, &name, &tracker, &cancel)?;
                        }
                    }
                }
            }
            tar_builder.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),
        "tar.gz" => (|| {
        if clean_pass.is_some() {
            return Err("TAR.GZ does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
        }
        let file = File::create(out).map_err(|e| e.to_string())?;
        let enc = GzEncoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), flate2::Compression::new(comp_level.min(9)));
        let mut tar_builder = tar::Builder::new(enc);
        write_tar_inputs(&mut tar_builder, &inputs, &tracker, &cancel)?;
        tar_builder.into_inner().map_err(|e| e.to_string())?.finish().map_err(|e| e.to_string())?;
        Ok(())
        })(),

        "tar.bz2" => (|| {
            if clean_pass.is_some() {
                return Err("TAR.BZ2 does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
            }
            let file = File::create(out).map_err(|e| e.to_string())?;
            let enc = BzEncoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), bzip2::Compression::new(comp_level.clamp(1, 9)));
            let mut tar_builder = tar::Builder::new(enc);
            write_tar_inputs(&mut tar_builder, &inputs, &tracker, &cancel)?;
            tar_builder.into_inner().map_err(|e| e.to_string())?.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "tar.xz" => (|| {
            if clean_pass.is_some() {
                return Err("TAR.XZ does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
            }
            let file = File::create(out).map_err(|e| e.to_string())?;
            let enc = XzEncoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), comp_level.min(9));
            let mut tar_builder = tar::Builder::new(enc);
            write_tar_inputs(&mut tar_builder, &inputs, &tracker, &cancel)?;
            tar_builder.into_inner().map_err(|e| e.to_string())?.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "gz" => (|| {
            if clean_pass.is_some() {
                return Err("GZIP does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
            }
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut enc = GzEncoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), flate2::Compression::new(comp_level.min(9)));
            stream_single_file_to_writer(&inputs, &mut enc, &tracker, &cancel)?;
            enc.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "bz2" => (|| {
            if clean_pass.is_some() {
                return Err("BZIP2 does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
            }
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut enc = BzEncoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), bzip2::Compression::new(comp_level.clamp(1, 9)));
            stream_single_file_to_writer(&inputs, &mut enc, &tracker, &cancel)?;
            enc.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "xz" => (|| {
            if clean_pass.is_some() {
                return Err("XZ does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
            }
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut enc = XzEncoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), comp_level.min(9));
            stream_single_file_to_writer(&inputs, &mut enc, &tracker, &cancel)?;
            enc.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),

        "zst" => (|| {
            if clean_pass.is_some() {
                return Err("ZSTD does not support passwords. Choose .7z or .zip for AES-256 encryption.".into());
            }
            let zstd_level = match comp_level { 0..=3 => 3, 4..=6 => 6, _ => 15 };
            let file = File::create(out).map_err(|e| e.to_string())?;
            let mut enc = zstd::stream::write::Encoder::new(BufWriter::with_capacity(STREAM_BUF_SIZE, file), zstd_level)
                .map_err(|e| e.to_string())?;
            enc.multithread(zstd_workers(total_bytes, comp_level)).map_err(|e| e.to_string())?;
            stream_single_file_to_writer(&inputs, &mut enc, &tracker, &cancel)?;
            enc.finish().map_err(|e| e.to_string())?;
            Ok(())
        })(),
        "iso" => (|| {
    if clean_pass.is_some() {
        return Err(
            "ISO images do not support passwords. Choose .7z or .zip for AES-256 encryption."
                .into(),
        );
    }
    iso::create_iso_image(&inputs, out, &tracker, &cancel)
})(),
        _ => Err("Unsupported archive format.".into()),
    };

    if let Err(err) = result {
        let _ = fs::remove_file(out);
        return Err(err);
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(out);
        return Err(CANCELLED_ERR.into());
    }
    atomic_replace_file(out, destination)?;
    tracker.emit(true);
    Ok(output_path)
}

// ============================================================================
// SAFE ATOMIC ARCHIVE EDITING (.zip and .7z)
// ============================================================================

enum EditOp {
    Add {
        inputs: Vec<String>,
        target_folder: String,
        approved_replacements: Vec<String>,
    },
    Delete {
        targets: Vec<String>,
    },
    Rename {
        old_path: String,
        new_path: String,
    },
}

fn collect_incoming_entries(
    archive_path: &Path,
    inputs: &[String],
    target_folder: &str,
) -> Result<Vec<(PathBuf, String, bool, u64)>, String> {
    let canon_archive = fs::canonicalize(archive_path).ok();
    let mut out = Vec::new();

    for input in inputs {
        let src = Path::new(input);
        if !src.exists() {
            return Err(format!("Input path not found: {}", input));
        }
        if let (Some(ref ca), Ok(cs)) = (&canon_archive, fs::canonicalize(src)) {
            if ca == &cs {
                return Err("Cannot add an archive file into itself.".into());
            }
        }

        if src.is_file() {
            let fname = src
                .file_name()
                .ok_or("Invalid filename")?
                .to_string_lossy()
                .to_string();
            let arch_name = join_archive_path(target_folder, &fname);
            let sz = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            out.push((src.to_path_buf(), arch_name, false, sz));
        } else if src.is_dir() {
            let parent = src.parent().unwrap_or_else(|| Path::new(""));
            for entry_res in WalkDir::new(src) {
                let entry = entry_res.map_err(|e| format!("Failed reading folder: {}", e))?;
                let p = entry.path();
                if let (Some(ref ca), Ok(cp)) = (&canon_archive, fs::canonicalize(p)) {
                    if ca == &cp {
                        continue;
                    }
                }
                let rel = p
                    .strip_prefix(parent)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let arch_name = join_archive_path(target_folder, &rel);
                if p.is_dir() {
                    out.push((p.to_path_buf(), arch_name, true, 0));
                } else {
                    let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push((p.to_path_buf(), arch_name, false, sz));
                }
            }
        }
    }

    Ok(out)
}

// Match the exact names used by the edit writer. Reject file/folder and
// case-only collisions rather than silently producing ambiguous Windows paths.
fn add_conflicts(
    incoming: &[(PathBuf, String, bool, u64)],
    existing: impl IntoIterator<Item = (String, bool)>,
) -> Result<Vec<String>, String> {
    fn index_path(map: &mut HashMap<String, (String, bool, bool)>, name: &str, dir: bool) {
        let mut path = name;
        let mut is_dir = dir;
        loop {
            if path.is_empty() { break; }
            let key = path.to_lowercase();
            let entry = map.entry(key).or_insert_with(|| (path.to_string(), is_dir, false));
            if entry.0 != path || entry.1 != is_dir { entry.2 = true; }
            if let Some((parent, _)) = path.rsplit_once('/') { path = parent; is_dir = true; } else { break; }
        }
    }
    let mut old = HashMap::new();
    for (name, dir) in existing { index_path(&mut old, &normalize_archive_path(&name), dir); }
    let mut new = HashMap::new();
    let mut explicit = HashSet::new();
    for (_, name, dir, _) in incoming {
        if !explicit.insert(name.to_lowercase()) {
            return Err(format!("Multiple incoming items have the same archive path: {}", name));
        }
        index_path(&mut new, name, *dir);
    }
    let mut conflicts = Vec::new();
    for (key, (name, dir, ambiguous)) in new {
        if ambiguous { return Err(format!("Conflicting incoming file/folder names: {}", name)); }
        if let Some((old_name, old_dir, old_ambiguous)) = old.get(&key) {
            if *old_ambiguous || old_name != &name || *old_dir != dir {
                return Err(format!("File/folder or case-only name conflict: {}. Rename the incoming item first.", name));
            }
            if !dir { conflicts.push(name); }
        }
    }
    conflicts.sort();
    Ok(conflicts)
}

fn require_approved_add_conflicts(
    op: &EditOp,
    incoming: &[(PathBuf, String, bool, u64)],
    existing: impl IntoIterator<Item = (String, bool)>,
) -> Result<(), String> {
    if let EditOp::Add { approved_replacements, .. } = op {
        let conflicts = add_conflicts(incoming, existing)?;
        let approved: HashSet<&str> = approved_replacements.iter().map(String::as_str).collect();
        if conflicts.iter().any(|name| !approved.contains(name.as_str())) {
            return Err("Existing archive files would be replaced without confirmation. Refresh and try again.".into());
        }
    }
    Ok(())
}

fn map_renamed_path(entry_norm: &str, old_path: &str, new_path: &str) -> Option<String> {
    if entry_norm == old_path {
        Some(new_path.to_string())
    } else if let Some(rest) = entry_norm.strip_prefix(old_path) {
        if rest.starts_with('/') {
            Some(format!("{}{}", new_path, rest))
        } else {
            None
        }
    } else {
        None
    }
}

fn edit_archive_sync(
    app: Option<AppHandle>,
    cancel: Arc<AtomicBool>,
    archive_path: String,
    op: EditOp,
    password: Option<String>,
    level: Option<u32>,
    encrypt_header: Option<bool>,
) -> Result<String, String> {
    let src = Path::new(&archive_path);
    if !src.exists() {
        return Err("Archive file not found.".into());
    }

    let lower = archive_path.to_lowercase();
    let clean_pass = password.filter(|p| !p.trim().is_empty());
    let comp_level = level.unwrap_or(6);
    let tmp_archive = unique_sibling_path(src, "edit");

    let phase = match &op {
        EditOp::Add { .. } => "Updating archive",
        EditOp::Delete { .. } => "Removing items",
        EditOp::Rename { .. } => "Renaming",
    };

    let build_res: Result<(), String> = if lower.ends_with(".zip") {
        (|| {
            let incoming = match &op {
                EditOp::Add {
                    inputs,
                    target_folder,
                    ..
                } => collect_incoming_entries(src, inputs, target_folder)?,
                _ => vec![],
            };
            let incoming_set: HashSet<String> =
                incoming.iter().map(|(_, name, _, _)| name.clone()).collect();

            let file = File::open(src).map_err(|e| e.to_string())?;
            let mut archive = ZipArchive::new(BufReader::with_capacity(STREAM_BUF_SIZE, file))
                .map_err(|e| e.to_string())?;

            if matches!(&op, EditOp::Add { .. }) {
                let mut existing = Vec::with_capacity(archive.len());
                for i in 0..archive.len() {
                    let raw = archive.by_index_raw(i).map_err(|e| e.to_string())?;
                    existing.push((raw.name().to_string(), raw.is_dir()));
                }
                require_approved_add_conflicts(&op, &incoming, existing)?;
            }

            if let EditOp::Rename {
                old_path,
                new_path,
            } = &op
            {
                let mut found = false;
                for i in 0..archive.len() {
                    if let Ok(raw) = archive.by_index_raw(i) {
                        let norm = normalize_archive_path(raw.name());
                        if norm == *old_path
                            || norm
                                .strip_prefix(old_path.as_str())
                                .map_or(false, |r| r.starts_with('/'))
                        {
                            found = true;
                        } else if norm == *new_path
                            || norm
                                .strip_prefix(new_path.as_str())
                                .map_or(false, |r| r.starts_with('/'))
                        {
                            return Err(format!(
                                "An item named '{}' already exists in this folder.",
                                new_path
                            ));
                        }
                    }
                }
                if !found {
                    return Err("Selected item was not found in the archive.".into());
                }
            }

            let mut total_bytes = 0u64;
            let mut total_files = archive.len();
            for i in 0..archive.len() {
                if let Ok(raw) = archive.by_index_raw(i) {
                    total_bytes = total_bytes.saturating_add(raw.compressed_size());
                }
            }
            for (_, _, is_dir, sz) in &incoming {
                if !is_dir {
                    total_files += 1;
                    total_bytes = total_bytes.saturating_add(*sz);
                }
            }

            let tracker = ProgressTracker::new(app, phase, total_bytes, total_files);
            tracker.emit(true);

            let out_file = File::create(&tmp_archive).map_err(|e| e.to_string())?;
            let mut writer = ZipWriter::new(BufWriter::with_capacity(STREAM_BUF_SIZE, out_file));
            let zip_level = comp_level.min(9) as i64;

            for i in 0..archive.len() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED_ERR.into());
                }
                let raw = archive.by_index_raw(i).map_err(|e| e.to_string())?;
                let raw_name = raw.name().to_string();
                let is_dir = raw.is_dir();
                let csize = raw.compressed_size();
                let norm = normalize_archive_path(&raw_name);

                match &op {
                    EditOp::Add { .. } => {
                        if incoming_set.contains(&norm) {
                            tracker.add_bytes(csize);
                            tracker.inc_file_done();
                            continue;
                        }
                        tracker.set_current_file(&norm);
                        writer.raw_copy_file(raw).map_err(|e| e.to_string())?;
                    }
                    EditOp::Delete { targets } => {
                        if is_selected(&norm, Some(targets.as_slice())) {
                            tracker.add_bytes(csize);
                            tracker.inc_file_done();
                            continue;
                        }
                        tracker.set_current_file(&norm);
                        writer.raw_copy_file(raw).map_err(|e| e.to_string())?;
                    }
                    EditOp::Rename {
                        old_path,
                        new_path,
                    } => {
                        if let Some(renamed) = map_renamed_path(&norm, old_path, new_path) {
                            let final_name = if is_dir {
                                format!("{}/", renamed)
                            } else {
                                renamed
                            };
                            tracker.set_current_file(&final_name);
                            writer
                                .raw_copy_file_rename(raw, final_name.as_str())
                                .map_err(|e| e.to_string())?;
                        } else {
                            tracker.set_current_file(&norm);
                            writer.raw_copy_file(raw).map_err(|e| e.to_string())?;
                        }
                    }
                }

                tracker.add_bytes(csize);
                tracker.inc_file_done();
            }

            if !incoming.is_empty() {
                let mut copy_buf = vec![0u8; STREAM_BUF_SIZE];
                for (disk_path, arch_name, is_dir, _) in &incoming {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(CANCELLED_ERR.into());
                    }
                    if *is_dir {
                        writer
                            .add_directory(
                                format!("{}/", arch_name),
                                SimpleFileOptions::default(),
                            )
                            .map_err(|e| e.to_string())?;
                    } else {
                        stream_file_into_zip(
                            &mut writer,
                            disk_path,
                            arch_name,
                            zip_level,
                            clean_pass.as_deref(),
                            &mut copy_buf,
                            &tracker,
                            &cancel,
                        )?;
                    }
                }
            }

            writer.finish().map_err(|e| e.to_string())?;
            tracker.emit(true);
            Ok(())
        })()
    } else if lower.ends_with(".7z") {
        (|| {
            let incoming = match &op {
                EditOp::Add {
                    inputs,
                    target_folder,
                    ..
                } => collect_incoming_entries(src, inputs, target_folder)?,
                _ => vec![],
            };
            let incoming_set: HashSet<String> =
                incoming.iter().map(|(_, name, _, _)| name.clone()).collect();

            let pw = clean_pass
                .as_deref()
                .map(Password::from)
                .unwrap_or_else(Password::empty);

            let file = File::open(src).map_err(|e| e.to_string())?;
            let mut reader = ArchiveReader::new(BufReader::with_capacity(STREAM_BUF_SIZE, file), pw)
                .map_err(|_| {
                    "Failed to open .7z archive for editing. Please enter the correct password."
                        .to_string()
                })?;

            if matches!(&op, EditOp::Add { .. }) {
                require_approved_add_conflicts(&op, &incoming, reader.archive().files.iter().map(|f| (f.name().to_string(), f.is_directory())))?;
            }

            if let EditOp::Rename {
                old_path,
                new_path,
            } = &op
            {
                let mut found = false;
                for f in &reader.archive().files {
                    let norm = normalize_archive_path(f.name());
                    if norm == *old_path
                        || norm
                            .strip_prefix(old_path.as_str())
                            .map_or(false, |r| r.starts_with('/'))
                    {
                        found = true;
                    } else if norm == *new_path
                        || norm
                            .strip_prefix(new_path.as_str())
                            .map_or(false, |r| r.starts_with('/'))
                    {
                        return Err(format!(
                            "An item named '{}' already exists in this folder.",
                            new_path
                        ));
                    }
                }
                if !found {
                    return Err("Selected item was not found in the archive.".into());
                }
            }

            let mut total_bytes = 0u64;
            let mut total_files = 0usize;
            for f in &reader.archive().files {
                if !f.is_directory() {
                    total_files += 1;
                    total_bytes = total_bytes.saturating_add(f.size());
                }
            }
            for (_, _, is_dir, sz) in &incoming {
                if !is_dir {
                    total_files += 1;
                    total_bytes = total_bytes.saturating_add(*sz);
                }
            }

            let tracker = ProgressTracker::new(app, phase, total_bytes, total_files);
            tracker.emit(true);

            let stage_dir = unique_sibling_path(src, "stage");
            fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;
            let stage_file = stage_dir.join("entry.bin");

            let mut sz = ArchiveWriter::create(&tmp_archive).map_err(|e| {
                let _ = fs::remove_dir_all(&stage_dir);
                e.to_string()
            })?;
            let lzma_level = comp_level.min(9);

            if let Some(ref pw_str) = clean_pass {
                sz.set_content_methods(vec![
                    AesEncoderOptions::new(Password::from(pw_str.as_str())).into(),
                    Lzma2Options::from_level(lzma_level).into(),
                ]);
                sz.set_encrypt_header(encrypt_header.unwrap_or(false));
            } else {
                sz.set_content_methods(vec![Lzma2Options::from_level(lzma_level).into()]);
                sz.set_encrypt_header(false);
            }

            let custom_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            let custom_err_cb = custom_err.clone();
            let cancel_cb = cancel.clone();
            let tracker_cb = tracker.clone();
            let archive_size = fs::metadata(src).map(|m| m.len()).unwrap_or(0);

            let copy_res = reader.for_each_entries(|entry, data| {
                if cancel_cb.load(Ordering::Relaxed) {
                    *custom_err_cb.lock().unwrap() = Some(CANCELLED_ERR.into());
                    return Ok(false);
                }

                let norm = normalize_archive_path(entry.name());
                let keep_name: Option<String> = match &op {
                    EditOp::Add { .. } => {
                        if incoming_set.contains(&norm) {
                            None
                        } else {
                            Some(norm.clone())
                        }
                    }
                    EditOp::Delete { targets } => {
                        if is_selected(&norm, Some(targets.as_slice())) {
                            None
                        } else {
                            Some(norm.clone())
                        }
                    }
                    EditOp::Rename {
                        old_path,
                        new_path,
                    } => Some(
                        map_renamed_path(&norm, old_path, new_path).unwrap_or_else(|| norm.clone()),
                    ),
                };

                let Some(final_name) = keep_name else {
                    if !entry.is_directory() {
                        let mut buf = vec![0u8; STREAM_BUF_SIZE];
                        loop {
                            if cancel_cb.load(Ordering::Relaxed) {
                                *custom_err_cb.lock().unwrap() = Some(CANCELLED_ERR.into());
                                return Ok(false);
                            }
                            match data.read(&mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    tracker_cb.add_bytes(n as u64);
                                }
                                Err(e) => {
                                    *custom_err_cb.lock().unwrap() = Some(e.to_string());
                                    return Ok(false);
                                }
                            }
                        }
                        tracker_cb.inc_file_done();
                    }
                    return Ok(true);
                };

                if final_name.is_empty() {
                    return Ok(true);
                }

                if entry.is_directory() {
                    if let Err(e) = sz.push_archive_entry::<File>(
                        ArchiveEntry::from_path(&stage_dir, final_name),
                        None,
                    ) {
                        *custom_err_cb.lock().unwrap() = Some(e.to_string());
                        return Ok(false);
                    }
                    return Ok(true);
                }

                tracker_cb.set_current_file(&final_name);
                if let Err(msg) = stream_entry_to_file(
                    data,
                    &stage_file,
                    Some(entry.size()),
                    archive_size,
                    &tracker_cb,
                    &cancel_cb,
                ) {
                    *custom_err_cb.lock().unwrap() = Some(msg);
                    return Ok(false);
                }

                let push_res = File::open(&stage_file)
                    .map_err(|e| e.to_string())
                    .and_then(|f| {
                        sz.push_archive_entry(
                            ArchiveEntry::from_path(&stage_file, final_name),
                            Some(BufReader::with_capacity(STREAM_BUF_SIZE, f)),
                        )
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                    });
                let _ = fs::remove_file(&stage_file);

                if let Err(msg) = push_res {
                    *custom_err_cb.lock().unwrap() = Some(msg);
                    return Ok(false);
                }

                tracker_cb.inc_file_done();
                Ok(true)
            });

            if let Some(msg) = custom_err.lock().unwrap().take() {
                drop(sz);
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(msg);
            }
            if let Err(e) = copy_res {
                drop(sz);
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(format!(
                    "Failed updating .7z archive (check password or integrity): {}",
                    e
                ));
            }

            for (disk_path, arch_name, is_dir, _) in &incoming {
                if cancel.load(Ordering::Relaxed) {
                    drop(sz);
                    let _ = fs::remove_dir_all(&stage_dir);
                    return Err(CANCELLED_ERR.into());
                }
                if *is_dir {
                    sz.push_archive_entry::<File>(
                        ArchiveEntry::from_path(disk_path, arch_name.clone()),
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                } else {
                    tracker.set_current_file(arch_name);
                    let f = File::open(disk_path).map_err(|e| e.to_string())?;
                    let pr = ProgressReader::new(
                        BufReader::with_capacity(STREAM_BUF_SIZE, f),
                        tracker.clone(),
                        cancel.clone(),
                    );
                    sz.push_archive_entry(
                        ArchiveEntry::from_path(disk_path, arch_name.clone()),
                        Some(pr),
                    )
                    .map_err(|e| e.to_string())?;
                    tracker.inc_file_done();
                }
            }

            let finish_res = sz.finish().map_err(|e| e.to_string());
            let _ = fs::remove_dir_all(&stage_dir);
            finish_res?;
            tracker.emit(true);
            Ok(())
        })()
    } else {
        Err("In-place editing is currently supported for .zip and .7z archives.".into())
    };

    if let Err(err) = build_res {
        let _ = fs::remove_file(&tmp_archive);
        return Err(err);
    }

    atomic_replace_file(&tmp_archive, src)?;
    Ok(archive_path)
}

fn extract_tar_stream<R: Read>(
    mut archive: tar::Archive<R>,
    dest: &Path,
    canonical_src: &Path,
    should_overwrite: bool,
    archive_file_size: u64,
    selected: Option<&[String]>,
    strip_prefix: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let mut entry_count = 0usize;

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_ERR.into());
        }
        entry_count += 1;
        if entry_count > MAX_ENTRIES {
            return Err(format!(
                "Security block: archive exceeds {} entry limit.",
                MAX_ENTRIES
            ));
        }

        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let entry_type = entry.header().entry_type();
        let path_str = entry
            .path()
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .to_string();

        let entry_norm = normalize_archive_path(&path_str);
        if entry_norm.is_empty() || !is_selected(&entry_norm, selected) {
            continue;
        }

        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(format!(
                "Security block: archive contains symbolic/hard link ({}), extraction halted.",
                path_str
            ));
        }

        safe_join(dest, &path_str)?;
        let out_rel = apply_strip_prefix(&entry_norm, strip_prefix);
        if out_rel.is_empty() {
            continue;
        }

        let target = safe_join(dest, &out_rel)?;
        ensure_extract_target(dest, &target, canonical_src)?;

        if entry_type.is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        } else if entry_type.is_file() {
            let declared_size = entry.size();
            tracker.set_current_file(&out_rel);
            if target.exists() && !should_overwrite {
                tracker.inc_file_done();
                continue;
            }
            stream_entry_to_file(
                &mut entry,
                &target,
                Some(declared_size),
                archive_file_size,
                tracker,
                cancel,
            )?;
            tracker.inc_file_done();
        }
    }
    Ok(())
}

fn extract_archive_sync(
    app: Option<AppHandle>,
    cancel: Arc<AtomicBool>,
    archive_path: String,
    output_dir: String,
    password: Option<String>,
    overwrite: Option<bool>,
    extract_to_subfolder: Option<bool>,
    selected_paths: Option<Vec<String>>,
    strip_prefix: Option<String>,
) -> Result<String, String> {
    let src = Path::new(&archive_path);
    if !src.exists() {
        return Err("Archive file not found.".into());
    }

    let archive_file_size = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    let base = Path::new(&output_dir);
    if let Ok(meta) = fs::symlink_metadata(base) {
        if !meta.is_dir() || is_symlink_or_reparse(&meta) { return Err("Unsafe extraction destination.".into()); }
    }
    let dest = resolve_extract_dest(src, &output_dir, extract_to_subfolder.unwrap_or(false))?;
    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if !meta.is_dir() || is_symlink_or_reparse(&meta) { return Err("Unsafe extraction destination.".into()); }
    }
    fs::create_dir_all(&dest).map_err(|e| format!("Failed to create destination folder: {}", e))?;
    ensure_safe_target_path(&dest, &dest.join(".konkan-root-check"))?;
    let canonical_src = fs::canonicalize(src).map_err(|e| e.to_string())?;

    let lower = archive_path.to_lowercase();
    let clean_pass = password.filter(|p| !p.trim().is_empty());
    let should_overwrite = overwrite.unwrap_or(true);
    let selected_norm = normalize_selection_list(selected_paths);
    if selected_norm.as_ref().is_some_and(Vec::is_empty) {
        return Err("No valid items selected for extraction.".into());
    }
    let strip_norm = strip_prefix
        .map(|s| normalize_archive_path(&s))
        .filter(|s| !s.is_empty());

    if lower.ends_with(".wim") {
        wim::extract(app, cancel, src, &dest, should_overwrite, archive_file_size, selected_norm.as_deref(), strip_norm.as_deref())?;
        return Ok(dest.to_string_lossy().to_string());
    }
    if lower.ends_with(".rar") {
        rar::extract(app, cancel, src, &dest, should_overwrite, archive_file_size, selected_norm.as_deref(), strip_norm.as_deref())?;
        return Ok(dest.to_string_lossy().to_string());
    }
    if lower.ends_with(".zip") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        let mut archive = ZipArchive::new(BufReader::with_capacity(STREAM_BUF_SIZE, file))
            .map_err(|e| e.to_string())?;

        if archive.len() > MAX_ENTRIES {
            return Err(format!(
                "Security block: archive contains more than {} entries.",
                MAX_ENTRIES
            ));
        }

        let mut total_bytes = 0u64;
        let mut total_files = 0usize;
        for i in 0..archive.len() {
            if let Ok(raw) = archive.by_index_raw(i) {
                let norm = normalize_archive_path(raw.name());
                if !raw.is_dir() && !norm.is_empty() && is_selected(&norm, selected_norm.as_deref())
                {
                    total_files += 1;
                    total_bytes = total_bytes.saturating_add(raw.size());
                }
            }
        }

        let tracker = ProgressTracker::new(app, "Extracting", total_bytes, total_files);
        tracker.emit(true);

        for i in 0..archive.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err(format!(
                    "{} Earlier extracted files may remain in {}.",
                    CANCELLED_ERR,
                    dest.display()
                ));
            }

            let raw_name = match archive.by_index_raw(i) {
                Ok(raw) => raw.name().to_string(),
                Err(e) => return Err(e.to_string()),
            };
            let entry_norm = normalize_archive_path(&raw_name);
            if entry_norm.is_empty() || !is_selected(&entry_norm, selected_norm.as_deref()) {
                continue;
            }

            let mut entry = if let Some(ref pw) = clean_pass {
                archive
                    .by_index_decrypt(i, pw.as_bytes())
                    .map_err(|_| "Incorrect password or corrupted ZIP entry.".to_string())?
            } else {
                archive.by_index(i).map_err(|e| {
                    let msg = e.to_string();
                    if msg.to_lowercase().contains("password") {
                        "This archive is encrypted. Please enter the password and try again.".into()
                    } else {
                        msg
                    }
                })?
            };

            let entry_name = entry.name().to_string();

            if let Some(mode) = entry.unix_mode() {
                if (mode & 0o170000) == 0o120000 {
                    return Err(format!(
                        "Security block: ZIP contains symbolic link ({}), extraction halted.",
                        entry_name
                    ));
                }
            }

            safe_join(&dest, &raw_name)?;
            let out_rel = apply_strip_prefix(&entry_norm, strip_norm.as_deref());
            if out_rel.is_empty() {
                continue;
            }

            let target = safe_join(&dest, &out_rel)?;
            ensure_extract_target(&dest, &target, &canonical_src)?;

            if entry.is_dir() {
                fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            } else {
                let declared_size = entry.size();
                tracker.set_current_file(&out_rel);
                if target.exists() && !should_overwrite {
                    tracker.add_bytes(declared_size);
                    tracker.inc_file_done();
                    continue;
                }
                if let Err(err) = stream_entry_to_file(
                    &mut entry,
                    &target,
                    Some(declared_size),
                    archive_file_size,
                    &tracker,
                    &cancel,
                ) {
                    if err == CANCELLED_ERR {
                        return Err(format!(
                            "{} Partial file cleaned up; earlier extracted files may remain in {}.",
                            CANCELLED_ERR,
                            dest.display()
                        ));
                    }
                    return Err(err);
                }
                tracker.inc_file_done();
            }
        }
        tracker.emit(true);
    } else if lower.ends_with(".7z") {
        let file = File::open(src).map_err(|e| e.to_string())?;
        let pw = clean_pass
            .as_deref()
            .map(Password::from)
            .unwrap_or_else(Password::empty);

        let mut reader = ArchiveReader::new(BufReader::with_capacity(STREAM_BUF_SIZE, file), pw)
            .map_err(|_| {
                "Failed to open .7z archive. Check the password or archive integrity.".to_string()
            })?;

        if reader.archive().files.len() > MAX_ENTRIES {
            return Err(format!(
                "Security block: archive contains more than {} entries.",
                MAX_ENTRIES
            ));
        }

        let mut total_bytes = 0u64;
        let mut total_files = 0usize;
        for f in &reader.archive().files {
            let norm = normalize_archive_path(f.name());
            if !f.is_directory() && !norm.is_empty() && is_selected(&norm, selected_norm.as_deref())
            {
                total_files += 1;
                total_bytes = total_bytes.saturating_add(f.size());
            }
        }

        let tracker = ProgressTracker::new(app, "Extracting", total_bytes, total_files);
        tracker.emit(true);

        let dest_ref = dest.clone();
        let cancel_ref = cancel.clone();
        let tracker_ref = tracker.clone();
        let selected_cb = selected_norm.clone();
        let strip_cb = strip_norm.clone();
        let custom_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let custom_err_cb = custom_err.clone();

        let extract_res = reader.for_each_entries(|entry, data| {
            if cancel_ref.load(Ordering::Relaxed) {
                *custom_err_cb.lock().unwrap() = Some(format!(
                    "{} Earlier extracted files may remain in {}.",
                    CANCELLED_ERR,
                    dest_ref.display()
                ));
                return Ok(false);
            }

            let entry_norm = normalize_archive_path(entry.name());
            if entry_norm.is_empty() || !is_selected(&entry_norm, selected_cb.as_deref()) {
                if !entry.is_directory() {
                    tracker_ref.set_current_file("Scanning archive stream...");
                    let mut buf = vec![0u8; STREAM_BUF_SIZE];
                    loop {
                        if cancel_ref.load(Ordering::Relaxed) {
                            *custom_err_cb.lock().unwrap() = Some(format!(
                                "{} Earlier extracted files may remain in {}.",
                                CANCELLED_ERR,
                                dest_ref.display()
                            ));
                            return Ok(false);
                        }
                        match data.read(&mut buf) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(e) => {
                                *custom_err_cb.lock().unwrap() =
                                    Some(format!("Read error while scanning archive: {}", e));
                                return Ok(false);
                            }
                        }
                    }
                }
                return Ok(true);
            }

            if let Err(msg) = safe_join(&dest_ref, entry.name()) {
                *custom_err_cb.lock().unwrap() = Some(msg);
                return Ok(false);
            }
            let out_rel = apply_strip_prefix(&entry_norm, strip_cb.as_deref());
            if out_rel.is_empty() {
                return Ok(true);
            }

            let target = match safe_join(&dest_ref, &out_rel) {
                Ok(t) => t,
                Err(msg) => {
                    *custom_err_cb.lock().unwrap() = Some(msg);
                    return Ok(false);
                }
            };

            if let Err(msg) = ensure_extract_target(&dest_ref, &target, &canonical_src) {
                *custom_err_cb.lock().unwrap() = Some(msg);
                return Ok(false);
            }

            if entry.is_directory() {
                if let Err(e) = fs::create_dir_all(&target) {
                    *custom_err_cb.lock().unwrap() =
                        Some(format!("Failed to create folder: {}", e));
                    return Ok(false);
                }
                return Ok(true);
            }

            let declared_size = entry.size();
            tracker_ref.set_current_file(&out_rel);

            if target.exists() && !should_overwrite {
                let mut buf = vec![0u8; STREAM_BUF_SIZE];
                loop {
                    if cancel_ref.load(Ordering::Relaxed) {
                        *custom_err_cb.lock().unwrap() = Some(format!(
                            "{} Earlier extracted files may remain in {}.",
                            CANCELLED_ERR,
                            dest_ref.display()
                        ));
                        return Ok(false);
                    }
                    match data.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            tracker_ref.add_bytes(n as u64);
                        }
                        Err(e) => {
                            *custom_err_cb.lock().unwrap() =
                                Some(format!("Read error while skipping '{}': {}", out_rel, e));
                            return Ok(false);
                        }
                    }
                }
                tracker_ref.inc_file_done();
                return Ok(true);
            }

            if let Err(msg) = stream_entry_to_file(
                data,
                &target,
                Some(declared_size),
                archive_file_size,
                &tracker_ref,
                &cancel_ref,
            ) {
                let final_msg = if msg == CANCELLED_ERR {
                    format!(
                        "{} Partial file cleaned up; earlier extracted files may remain in {}.",
                        CANCELLED_ERR,
                        dest_ref.display()
                    )
                } else {
                    msg
                };
                *custom_err_cb.lock().unwrap() = Some(final_msg);
                return Ok(false);
            }

            tracker_ref.inc_file_done();
            Ok(true)
        });

        if let Some(msg) = custom_err.lock().unwrap().take() {
            return Err(msg);
        }
        if let Err(e) = extract_res {
            return Err(format!(
                "7z extraction failed (check password or archive integrity): {}",
                e
            ));
        }

        tracker.emit(true);
    } else if lower.ends_with(".tar.zst") || lower.ends_with(".tzst") {
        let tracker = ProgressTracker::new(app, "Extracting", 0, 0);
        tracker.emit(true);

        let file = File::open(src).map_err(|e| e.to_string())?;
        let decoder =
            zstd::stream::read::Decoder::new(BufReader::with_capacity(STREAM_BUF_SIZE, file))
                .map_err(|e| e.to_string())?;
        let archive = tar::Archive::new(decoder);

        extract_tar_stream(
            archive,
            &dest,
            &canonical_src,
            should_overwrite,
            archive_file_size,
            selected_norm.as_deref(),
            strip_norm.as_deref(),
            &tracker,
            &cancel,
        )
        .map_err(|err| {
            if err == CANCELLED_ERR {
                format!(
                    "{} Partial file cleaned up; earlier extracted files may remain in {}.",
                    CANCELLED_ERR,
                    dest.display()
                )
            } else {
                err
            }
        })?;
        tracker.emit(true);
    } else if lower.ends_with(".tar") {
        let total_hint = if selected_norm.is_some() {
            0
        } else {
            archive_file_size
        };
        let tracker = ProgressTracker::new(app, "Extracting", total_hint, 0);
        tracker.emit(true);

        let file = File::open(src).map_err(|e| e.to_string())?;
        let archive = tar::Archive::new(BufReader::with_capacity(STREAM_BUF_SIZE, file));

        extract_tar_stream(
            archive,
            &dest,
            &canonical_src,
            should_overwrite,
            archive_file_size,
            selected_norm.as_deref(),
            strip_norm.as_deref(),
            &tracker,
            &cancel,
        )
        .map_err(|err| {
            if err == CANCELLED_ERR {
                format!(
                    "{} Partial file cleaned up; earlier extracted files may remain in {}.",
                    CANCELLED_ERR,
                    dest.display()
                )
            } else {
                err
            }
        })?;
        tracker.emit(true);
    } else if lower.ends_with(".zst") {
        let stem = src
            .file_stem()
            .ok_or("Invalid .zst filename")?
            .to_string_lossy()
            .to_string();
        let stem_norm = normalize_archive_path(&stem);
        if !is_selected(&stem_norm, selected_norm.as_deref()) {
            return Ok(dest.to_string_lossy().to_string());
        }

        let target = safe_join(&dest, &stem)?;
        ensure_extract_target(&dest, &target, &canonical_src)?;

        if target.exists() && !should_overwrite {
            return Ok(dest.to_string_lossy().to_string());
        }

        let tracker = ProgressTracker::new(app, "Extracting", 0, 1);
        tracker.set_current_file(&stem);

        let file = File::open(src).map_err(|e| e.to_string())?;
        let mut decoder =
            zstd::stream::read::Decoder::new(BufReader::with_capacity(STREAM_BUF_SIZE, file))
                .map_err(|e| e.to_string())?;

        stream_entry_to_file(
            &mut decoder,
            &target,
            None,
            archive_file_size,
            &tracker,
            &cancel,
        )
        .map_err(|err| {
            if err == CANCELLED_ERR {
                format!("{} Incomplete output file was removed.", CANCELLED_ERR)
            } else {
                err
            }
        })?;
        tracker.inc_file_done();
        tracker.emit(true);
        } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let tracker = ProgressTracker::new(app, "Extracting", 0, 0);
        tracker.emit(true);
        let file = File::open(src).map_err(|e| e.to_string())?;
        let archive = tar::Archive::new(GzDecoder::new(BufReader::with_capacity(STREAM_BUF_SIZE, file)));
        extract_tar_stream(archive, &dest, &canonical_src, should_overwrite, archive_file_size, selected_norm.as_deref(), strip_norm.as_deref(), &tracker, &cancel)?;
        tracker.emit(true);
        } else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
            let tracker = ProgressTracker::new(app, "Extracting", 0, 0);
            tracker.emit(true);
            let file = File::open(src).map_err(|e| e.to_string())?;
            let archive = tar::Archive::new(BzDecoder::new(BufReader::with_capacity(STREAM_BUF_SIZE, file)));
            extract_tar_stream(archive, &dest, &canonical_src, should_overwrite, archive_file_size, selected_norm.as_deref(), strip_norm.as_deref(), &tracker, &cancel)?;
            tracker.emit(true);
        } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
            let tracker = ProgressTracker::new(app, "Extracting", 0, 0);
            tracker.emit(true);
            let file = File::open(src).map_err(|e| e.to_string())?;
            let archive = tar::Archive::new(XzDecoder::new(BufReader::with_capacity(STREAM_BUF_SIZE, file)));
            extract_tar_stream(archive, &dest, &canonical_src, should_overwrite, archive_file_size, selected_norm.as_deref(), strip_norm.as_deref(), &tracker, &cancel)?;
            tracker.emit(true);
        } else if lower.ends_with(".gz") || lower.ends_with(".bz2") || lower.ends_with(".xz") {
        let stem = src.file_stem().ok_or("Invalid filename")?.to_string_lossy().to_string();
        let stem_norm = normalize_archive_path(&stem);
        if !is_selected(&stem_norm, selected_norm.as_deref()) {
            return Ok(dest.to_string_lossy().to_string());
        }
        let target = safe_join(&dest, &stem)?;
        ensure_extract_target(&dest, &target, &canonical_src)?;
        if target.exists() && !should_overwrite {
            return Ok(dest.to_string_lossy().to_string());
        }
        let tracker = ProgressTracker::new(app, "Extracting", 0, 1);
        tracker.set_current_file(&stem);
        let file = File::open(src).map_err(|e| e.to_string())?;
        let reader = BufReader::with_capacity(STREAM_BUF_SIZE, file);
        if lower.ends_with(".gz") {
            let mut dec = GzDecoder::new(reader);
            stream_entry_to_file(&mut dec, &target, None, archive_file_size, &tracker, &cancel)?;
        } else if lower.ends_with(".bz2") {
            let mut dec = BzDecoder::new(reader);
            stream_entry_to_file(&mut dec, &target, None, archive_file_size, &tracker, &cancel)?;
        } else {
            let mut dec = XzDecoder::new(reader);
            stream_entry_to_file(&mut dec, &target, None, archive_file_size, &tracker, &cancel)?;
        }
        tracker.inc_file_done();
        tracker.emit(true);
        } else if lower.ends_with(".iso") {
        iso::extract_iso_archive(
            app,
            cancel,
            src,
            &dest,
            should_overwrite,
            archive_file_size,
            selected_norm.as_deref(),
            strip_norm.as_deref(),
        )?;
        } else {
            return Err("Unsupported archive type. Supported: .zip, .7z, .tar.zst, .tar, .zst".into());
        }

        Ok(dest.to_string_lossy().to_string())
}

// ============================================================================
// DOUBLE-CLICK OPEN, GRID IMAGE THUMBNAILS & NATIVE DRAG-OUT
// ============================================================================

#[tauri::command]
fn check_single_file_input(inputs: Vec<String>) -> bool {
    inputs.len() == 1 && Path::new(&inputs[0]).is_file()
}

fn risky_preview_name(name: &str) -> bool {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let ext = leaf.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase());
    matches!(ext.as_deref(), Some("exe" | "msi" | "msp" | "bat" | "cmd" | "com" | "ps1" | "psm1" | "psd1" | "vbs" | "vbe" | "js" | "jse" | "wsf" | "wsh" | "scr" | "pif" | "hta" | "reg" | "lnk" | "cpl" | "msc" | "jar" | "dll" | "url" | "website" | "scf" | "inf" | "sct" | "chm" | "appref-ms" | "application" | "msix" | "appx" | "msixbundle" | "appxbundle" | "iso" | "img" | "vhd" | "vhdx" | "docm" | "xlsm" | "pptm" | "dotm" | "xlam" | "xltm" | "ppam" | "potm" | "ppsm"))
}

#[tauri::command]
async fn open_archive_entry(
    app: AppHandle,
    cancel_state: State<'_, CancelState>,
    temp_state: State<'_, SessionTempState>,
    archive_path: String,
    entry_path: String,
    password: Option<String>,
    confirmed_risky: Option<bool>,
) -> Result<String, String> {
    safe_join(Path::new("."), &entry_path)?;
    if risky_preview_name(&entry_path) && !confirmed_risky.unwrap_or(false) {
        return Err("Opening this potentially unsafe file requires explicit confirmation.".into());
    }
    let entry_norm = normalize_archive_path(&entry_path);
    if entry_norm.is_empty() {
        return Err("Invalid archive entry.".into());
    }

    let preview_dir = temp_state.next_subdir("preview")?;
    let parent_prefix = entry_norm
        .rfind('/')
        .map(|idx| entry_norm[..idx].to_string());
    let file_name = entry_norm
        .rsplit('/')
        .next()
        .unwrap_or(&entry_norm)
        .to_string();

    let cancel = cancel_state.0.clone();
    cancel.store(false, Ordering::SeqCst);
    let app_for_extract = app.clone();
    let preview_dir_str = preview_dir.to_string_lossy().to_string();
    let cleanup_preview = preview_dir.clone();

    let extracted_file = tauri::async_runtime::spawn_blocking(move || -> Result<PathBuf, String> {
        extract_archive_sync(
            Some(app_for_extract),
            cancel,
            archive_path,
            preview_dir_str,
            password,
            Some(true),
            Some(false),
            Some(vec![entry_norm]),
            parent_prefix,
        )?;
        let target = safe_join(&preview_dir, &file_name)?;
        if !target.exists() {
            return Err("Could not locate extracted file in temporary preview folder.".into());
        }
        Ok(target)
    })
    .await;
    let extracted_file = match extracted_file {
        Ok(Ok(path)) => path,
        Ok(Err(err)) => { let _ = fs::remove_dir_all(&cleanup_preview); return Err(err); }
        Err(err) => { let _ = fs::remove_dir_all(&cleanup_preview); return Err(format!("Background task error: {}", err)); }
    };
    let path_str = extracted_file.to_string_lossy().to_string();
    if let Err(err) = app.opener().open_path(&path_str, None::<&str>) {
        let _ = fs::remove_dir_all(&cleanup_preview);
        return Err(format!("Could not open file with default app: {}", err));
    }

    Ok(path_str)
}

// File-type icons are keyed only by an extension or the folder sentinel.
#[tauri::command]
async fn read_native_icons(keys: Vec<String>, large: bool) -> Result<Vec<Option<String>>, String> {
    if keys.len() > 32 { return Err("Too many icon requests.".into()); }
    tauri::async_runtime::spawn_blocking(move || {
        keys.iter().map(|key| {
            if key != "@folder" && (key.is_empty() || key.len() > 24 || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())) { return None; }
            #[cfg(target_os = "windows")]
            {
                extern "C" { fn konkan_native_icon(key: *const u16, large: i32, output: *mut u8, capacity: usize) -> usize; }
                let wide: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
                let mut bytes = vec![0u8; 128 * 1024];
                let len = unsafe { konkan_native_icon(wide.as_ptr(), if large {1} else {0}, bytes.as_mut_ptr(), bytes.len()) };
                if len > 0 && len <= bytes.len() { return Some(format!("data:image/png;base64,{}", encode_base64(&bytes[..len]))); }
            }
            #[cfg(not(target_os = "windows"))]
            let _ = large;
            None
        }).collect()
    }).await.map_err(|e| format!("Icon task error: {}", e))
}

#[tauri::command]
async fn read_archive_thumbnail(
    archive_path: String,
    entry_path: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Option<String>, String> {
        let lower = archive_path.to_lowercase();
        if !lower.ends_with(".zip") {
            return Ok(None);
        }
        let Some(mime) = image_mime_for_path(&entry_path) else {
            return Ok(None);
        };

        let target_norm = normalize_archive_path(&entry_path);
        let file = File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut archive = ZipArchive::new(BufReader::new(file)).map_err(|e| e.to_string())?;

        let mut match_idx = None;
        for i in 0..archive.len() {
            if let Ok(raw) = archive.by_index_raw(i) {
                if normalize_archive_path(raw.name()) == target_norm {
                    if raw.is_dir() || raw.size() == 0 || raw.size() > MAX_THUMBNAIL_BYTES {
                        return Ok(None);
                    }
                    if raw.encrypted() {
                        return Ok(None);
                    }
                    match_idx = Some(i);
                    break;
                }
            }
        }

        let Some(idx) = match_idx else {
            return Ok(None);
        };

        let mut entry = match archive.by_index(idx) {
            Ok(e) => e,
            Err(_) => return Ok(None),
        };

        let mut buf = Vec::with_capacity(entry.size().min(MAX_THUMBNAIL_BYTES) as usize);
        entry
            .by_ref()
            .take(MAX_THUMBNAIL_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.is_empty() || buf.len() as u64 > MAX_THUMBNAIL_BYTES {
            return Ok(None);
        }

        Ok(Some(format!("data:{};base64,{}", mime, encode_base64(&buf))))
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[derive(serde::Deserialize)]
struct DragEntry {
    path: String,
    size: u64,
    is_dir: bool,
}

#[cfg(target_os = "windows")]
mod virtual_drag {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const MAX_DRAG_ENTRIES: usize = 50_000;

    #[repr(C)]
    struct NativeEntry {
        name: *const u16,
        staged_path: *const u16,
        size: u64,
        directory: i32,
    }

    extern "C" {
        fn konkan_virtual_drag(
            entries: *const NativeEntry,
            count: usize,
            context: *mut c_void,
            prepare: extern "C" fn(*mut c_void) -> i32,
        ) -> i32;
    }

    struct Context {
        app: AppHandle,
        cancel: Arc<AtomicBool>,
        archive: String,
        stage: PathBuf,
        password: Option<String>,
        selected: Vec<String>,
        prefix: Option<String>,
        expected: Vec<(PathBuf, u64, bool)>,
        error: Option<String>,
    }

    fn stage_files(ctx: &Context) -> Result<(), String> {
        extract_archive_sync(
            Some(ctx.app.clone()), ctx.cancel.clone(), ctx.archive.clone(),
            ctx.stage.to_string_lossy().into_owned(), ctx.password.clone(),
            Some(false), Some(false), Some(ctx.selected.clone()), ctx.prefix.clone(),
        )?;
        for (path, size, directory) in &ctx.expected {
            // Synthetic parent directories need not have explicit archive entries.
            if *directory { continue; }
            ensure_safe_target_path(&ctx.stage, path)?;
            let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            if !meta.is_file() || is_symlink_or_reparse(&meta) || meta.len() != *size {
                return Err("Archive contents changed or could not be staged. Reopen the archive and retry.".into());
            }
        }
        Ok(())
    }

    extern "C" fn prepare(context: *mut c_void) -> i32 {
        // Native code waits for this worker to finish and detaches the pointer
        // before returning from konkan_virtual_drag. No other code accesses ctx
        // during this callback.
        let ctx = unsafe { &mut *(context as *mut Context) };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stage_files(ctx))) {
            Ok(Ok(())) => 1,
            Ok(Err(err)) => { ctx.error = Some(err); 0 }
            Err(_) => { ctx.error = Some("Unexpected extraction failure during drag-out.".into()); 0 }
        }
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    pub(super) async fn run(
        window: WebviewWindow, app: AppHandle, cancel: Arc<AtomicBool>, stage: PathBuf,
        archive: String, selected: Vec<String>, prefix: Option<String>,
        password: Option<String>, items: Vec<DragEntry>,
    ) -> Result<String, String> {
        let cleanup = stage.clone();
        let result = async {
            if selected.is_empty() || items.is_empty() || items.len() > MAX_DRAG_ENTRIES {
                return Err("Select 1 to 50,000 files and folders for drag-out, or use Extract Selected.".into());
            }
            let selected = normalize_selection_list(Some(selected))
                .ok_or("No valid items selected.")?;
            let prefix = prefix.map(|p| normalize_archive_path(&p)).filter(|p| !p.is_empty());
            let mut names = Vec::with_capacity(items.len());
            let mut paths = Vec::with_capacity(items.len());
            let mut expected = Vec::with_capacity(items.len());
            let mut seen = HashSet::new();
            for item in items {
                let norm = normalize_archive_path(&item.path);
                if norm.is_empty() || !is_selected(&norm, Some(&selected)) {
                    return Err("Invalid drag selection.".into());
                }
                if let Some(ref parent) = prefix {
                    if !norm.strip_prefix(parent.as_str()).map_or(false, |p| p.starts_with('/')) {
                        return Err("Drag selection is outside the current folder.".into());
                    }
                }
                let rel = apply_strip_prefix(&norm, prefix.as_deref());
                // FILEDESCRIPTORW has a fixed MAX_PATH filename field. Reject
                // names Explorer would normalize or treat as devices/streams.
                if rel.split('/').any(|p| p.is_empty() || p == "." || p == ".." ||
                    p.ends_with([' ', '.']) || p.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c))) {
                    return Err("An item has a filename that Windows cannot safely drag. Use Extract Selected.".into());
                }
                let target = safe_join(&stage, &rel)?;
                let name = rel.replace('/', "\\");
                let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
                if wide.len() > 260 || !seen.insert(name.to_lowercase()) {
                    return Err("Drag selection contains an overlong or duplicate Windows filename. Use Extract Selected.".into());
                }
                names.push(wide);
                paths.push(wide_path(&target));
                expected.push((target, item.size, item.is_dir));
            }
            let mut ctx = Context { app, cancel, archive, stage, password, selected, prefix, expected, error: None };
            let (tx, rx) = mpsc::channel::<Result<String, String>>();
            window.run_on_main_thread(move || {
                let entries: Vec<NativeEntry> = ctx.expected.iter().enumerate().map(|(i, (_, size, dir))| NativeEntry {
                    name: names[i].as_ptr(), staged_path: paths[i].as_ptr(), size: *size, directory: if *dir { 1 } else { 0 },
                }).collect();
                let code = unsafe { konkan_virtual_drag(entries.as_ptr(), entries.len(), (&mut ctx as *mut Context).cast(), prepare) };
                let result = if let Some(error) = ctx.error.take() { Err(error) } else {
                    match code {
                        1 => Ok("dropped".to_string()),
                        0 => Ok("cancelled".to_string()),
                        _ => Err(format!("Windows drag-and-drop failed ({}). Use Extract Selected.", code)),
                    }
                };
                let _ = tx.send(result);
            }).map_err(|e| format!("Failed to start Windows drag: {}", e))?;
            tauri::async_runtime::spawn_blocking(move || rx.recv().unwrap_or_else(|_| Err("Windows drag did not return a result.".into())))
                .await.map_err(|e| format!("Background task error: {}", e))?
        }.await;
        // Retain successful staged data for any open receiving streams until app exit.
        if !matches!(&result, Ok(value) if value == "dropped") {
            let _ = fs::remove_dir_all(&cleanup);
        }
        result
    }
}

#[tauri::command]
async fn drag_archive_items(
    window: WebviewWindow,
    app: AppHandle,
    cancel_state: State<'_, CancelState>,
    temp_state: State<'_, SessionTempState>,
    archive_path: String,
    selected_paths: Vec<String>,
    strip_prefix: Option<String>,
    password: Option<String>,
    items: Vec<DragEntry>,
) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let stage = temp_state.next_subdir("virtual_drag")?;
        let cancel = cancel_state.0.clone();
        cancel.store(false, Ordering::SeqCst);
        virtual_drag::run(window, app, cancel, stage, archive_path, selected_paths, strip_prefix, password, items).await
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, app, cancel_state, temp_state, archive_path, selected_paths, strip_prefix, password, items);
        Err("Native archive drag-out is currently available on Windows. Use Extract Selected.".into())
    }
}

#[tauri::command]
fn cancel_operation(state: State<'_, CancelState>) {
    state.0.store(true, Ordering::SeqCst);
}

#[tauri::command]
async fn list_archive_contents(
    archive_path: String,
    password: Option<String>,
) -> Result<ArchivePreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        list_archive_contents_sync(&archive_path, password)
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn check_extract_conflicts(
    archive_path: String,
    output_dir: String,
    password: Option<String>,
    extract_to_subfolder: Option<bool>,
    selected_paths: Option<Vec<String>>,
    strip_prefix: Option<String>,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dest = resolve_extract_dest(
            Path::new(&archive_path),
            &output_dir,
            extract_to_subfolder.unwrap_or(false),
        )?;
        if !dest.exists() {
            return Ok(vec![]);
        }

        let selected_norm = normalize_selection_list(selected_paths);
        let strip_norm = strip_prefix
            .map(|s| normalize_archive_path(&s))
            .filter(|s| !s.is_empty());

        let preview = list_archive_contents_sync(&archive_path, password)?;
        let mut conflicts = Vec::new();

        for item in preview.items {
            if item.is_dir {
                continue;
            }
            let entry_norm = normalize_archive_path(&item.name);
            if entry_norm.is_empty() || !is_selected(&entry_norm, selected_norm.as_deref()) {
                continue;
            }
            let out_rel = apply_strip_prefix(&entry_norm, strip_norm.as_deref());
            if let Ok(target) = safe_join(&dest, &out_rel) {
                if target.exists() {
                    conflicts.push(out_rel);
                }
            }
        }

        Ok(conflicts)
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn compress_items(
    app: AppHandle,
    state: State<'_, CancelState>,
    inputs: Vec<String>,
    output_path: String,
    format: String,
    password: Option<String>,
    level: Option<u32>,
    encrypt_header: Option<bool>,
) -> Result<String, String> {
    let cancel = state.0.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn_blocking(move || {
        compress_items_sync(
            Some(app),
            cancel,
            inputs,
            output_path,
            format,
            password,
            level,
            encrypt_header,
        )
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn extract_archive(
    app: AppHandle,
    state: State<'_, CancelState>,
    archive_path: String,
    output_dir: String,
    password: Option<String>,
    overwrite: Option<bool>,
    extract_to_subfolder: Option<bool>,
    selected_paths: Option<Vec<String>>,
    strip_prefix: Option<String>,
) -> Result<String, String> {
    let cancel = state.0.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn_blocking(move || {
        extract_archive_sync(
            Some(app),
            cancel,
            archive_path,
            output_dir,
            password,
            overwrite,
            extract_to_subfolder,
            selected_paths,
            strip_prefix,
        )
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn check_add_conflicts(
    archive_path: String,
    inputs: Vec<String>,
    target_folder: Option<String>,
    password: Option<String>,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let incoming = collect_incoming_entries(Path::new(&archive_path), &inputs, &target_folder.unwrap_or_default())?;
        let preview = list_archive_contents_sync(&archive_path, password)?;
        if preview.requires_password && preview.items.is_empty() {
            return Err("Unlock the archive before adding files.".into());
        }
        add_conflicts(&incoming, preview.items.into_iter().map(|item| (item.name, item.is_dir)))
    }).await.map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn add_to_archive(
    app: AppHandle,
    state: State<'_, CancelState>,
    archive_path: String,
    inputs: Vec<String>,
    approved_replacements: Option<Vec<String>>,
    target_folder: Option<String>,
    password: Option<String>,
    level: Option<u32>,
    encrypt_header: Option<bool>,
) -> Result<String, String> {
    if inputs.is_empty() {
        return Err("No files or folders selected to add.".into());
    }
    let cancel = state.0.clone();
    cancel.store(false, Ordering::SeqCst);
    let folder = target_folder.unwrap_or_default();

    tauri::async_runtime::spawn_blocking(move || {
        edit_archive_sync(
            Some(app),
            cancel,
            archive_path,
            EditOp::Add {
                inputs,
                target_folder: folder,
                approved_replacements: approved_replacements.unwrap_or_default(),
            },
            password,
            level,
            encrypt_header,
        )
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn delete_from_archive(
    app: AppHandle,
    state: State<'_, CancelState>,
    archive_path: String,
    target_paths: Vec<String>,
    password: Option<String>,
    level: Option<u32>,
) -> Result<String, String> {
    let targets: Vec<String> = target_paths
        .into_iter()
        .map(|s| normalize_archive_path(&s))
        .filter(|s| !s.is_empty())
        .collect();
    if targets.is_empty() {
        return Err("No items selected to delete.".into());
    }
    let cancel = state.0.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn_blocking(move || {
        edit_archive_sync(
            Some(app),
            cancel,
            archive_path,
            EditOp::Delete { targets },
            password,
            level,
            Some(false),
        )
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}

#[tauri::command]
async fn rename_in_archive(
    app: AppHandle,
    state: State<'_, CancelState>,
    archive_path: String,
    old_path: String,
    new_name: String,
    password: Option<String>,
    level: Option<u32>,
) -> Result<String, String> {
    let old_norm = normalize_archive_path(&old_path);
    if old_norm.is_empty() {
        return Err("Invalid source path.".into());
    }
    let clean_name = validate_single_name(&new_name)?;
    let new_path = match old_norm.rfind('/') {
        Some(idx) => format!("{}/{}", &old_norm[..idx], clean_name),
        None => clean_name,
    };
    if new_path == old_norm {
        return Ok(archive_path);
    }

    let cancel = state.0.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn_blocking(move || {
        edit_archive_sync(
            Some(app),
            cancel,
            archive_path,
            EditOp::Rename {
                old_path: old_norm,
                new_path,
            },
            password,
            level,
            Some(false),
        )
    })
    .await
    .map_err(|e| format!("Background task error: {}", e))?
}
#[derive(Serialize, Clone, Debug, PartialEq)]
struct StartupAction {
    action: String,
    path: String,
    output_path: Option<String>,
}

fn is_compact_action(action: &str) -> bool {
    matches!(
        action,
        "extract-here" | "extract-to-folder" | "compress-zip" | "compress-7z"
    )
}

fn position_bottom_right(window: &WebviewWindow, _logical_w: f64, _logical_h: f64) {
    let _ = window.center();
}

fn is_supported_archive_ext(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".zip")
        || lower.ends_with(".rar")
        || lower.ends_with(".wim")
        || lower.ends_with(".7z")
        || lower.ends_with(".iso")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tzst")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".tbz2")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".txz")
        || lower.ends_with(".tar")
        || lower.ends_with(".zst")
        || lower.ends_with(".gz")
        || lower.ends_with(".bz2")
        || lower.ends_with(".xz")
}

fn next_available_archive_path(input: &Path, ext: &str) -> String {
    let parent = input
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let raw_base = if input.is_dir() {
        input.file_name()
    } else {
        input.file_stem()
    }
    .and_then(|s| s.to_str())
    .unwrap_or("archive")
    .trim()
    .trim_end_matches('.');

    let base = if raw_base.is_empty() || is_windows_reserved_name(raw_base) {
        "archive"
    } else {
        raw_base
    };

    let first = parent.join(format!("{}.{}", base, ext));
    if !first.exists() {
        return first.to_string_lossy().to_string();
    }

    for i in 1..10_000 {
        let candidate = parent.join(format!("{} ({}).{}", base, i, ext));
        if !candidate.exists() {
            return candidate.to_string_lossy().to_string();
        }
    }

    first.to_string_lossy().to_string()
}

fn parse_startup_args(args: &[String]) -> Option<StartupAction> {
    if args.is_empty() {
        return None;
    }

    let first = args[0].as_str();
    if args.len() >= 2 {
        let target = args[1].trim();
        if target.is_empty() {
            return None;
        }
        let target_path = Path::new(target);
        let parent_dir = target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_string_lossy()
            .to_string();

        match first {
            "--extract-here" => {
                return Some(StartupAction {
                    action: "extract-here".into(),
                    path: target.to_string(),
                    output_path: Some(parent_dir),
                });
            }
            "--extract-to-folder" => {
                return Some(StartupAction {
                    action: "extract-to-folder".into(),
                    path: target.to_string(),
                    output_path: Some(parent_dir),
                });
            }
            "--compress-zip" => {
                return Some(StartupAction {
                    action: "compress-zip".into(),
                    path: target.to_string(),
                    output_path: Some(next_available_archive_path(target_path, "zip")),
                });
            }
            "--compress-7z" => {
                return Some(StartupAction {
                    action: "compress-7z".into(),
                    path: target.to_string(),
                    output_path: Some(next_available_archive_path(target_path, "7z")),
                });
            }
            _ => {}
        }
    }

    if is_supported_archive_ext(first) {
        return Some(StartupAction {
            action: "open".into(),
            path: first.to_string(),
            output_path: None,
        });
    }

    None
}

#[tauri::command]
fn get_startup_action() -> Option<StartupAction> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    parse_startup_args(&args)
}

#[tauri::command]
fn get_startup_file() -> Option<String> {
    std::env::args()
        .nth(1)
        .filter(|arg| is_supported_archive_ext(arg))
}

#[tauri::command]
fn show_main_window(window: WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

#[tauri::command]
fn resize_compact_window(window: WebviewWindow, height: f64) {
    let h = height.clamp(120.0, 520.0);
    let _ = window.set_size(tauri::LogicalSize::new(450.0, h));
    position_bottom_right(&window, 450.0, h);
    let _ = window.show();
}

#[tauri::command]
fn close_app_window(window: WebviewWindow) {
    let _ = window.close();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[derive(Serialize, Clone)]
struct UpdateInfo {
    version: String,
    current_version: String,
    body: Option<String>,
}

#[derive(Serialize, Clone)]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

#[tauri::command]
async fn check_for_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let updater = app
        .updater()
        .map_err(|e| format!("Updater initialization failed: {}", e))?;
    let update = updater
        .check()
        .await
        .map_err(|e| format!("Could not check for updates: {}", e))?;

    Ok(update.map(|u| UpdateInfo {
        version: u.version,
        current_version: u.current_version,
        body: u.body,
    }))
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let updater = app
        .updater()
        .map_err(|e| format!("Updater initialization failed: {}", e))?;
    let Some(update) = updater
        .check()
        .await
        .map_err(|e| format!("Could not check for updates: {}", e))?
    else {
        return Err("Konkan Archiver is already up to date.".into());
    };

    let app_for_progress = app.clone();
    let mut downloaded: u64 = 0;

    update
        .download_and_install(
            move |chunk_len, content_len| {
                downloaded = downloaded.saturating_add(chunk_len as u64);
                let _ = app_for_progress.emit(
                    "update-progress",
                    UpdateProgress {
                        downloaded,
                        total: content_len,
                    },
                );
            },
            || {},
        )
        .await
        .map_err(|e| format!("Failed to download or install update: {}", e))?;

    app.restart();
}
pub fn run() {
    let session_dir = unique_sibling_path(&std::env::temp_dir().join("konkan"), "session");
    let session_created = fs::create_dir(&session_dir).is_ok();
    let cleanup_dir = session_dir.clone();

    let app = tauri::Builder::default()
        .manage(CancelState(Arc::new(AtomicBool::new(false))))
        .manage(SessionTempState {
            dir: session_dir,
            counter: AtomicU64::new(1),
            created: session_created,
        })
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            compress_items,
            check_single_file_input,
            extract_archive,
            list_archive_contents,
            check_extract_conflicts,
            check_add_conflicts,
            add_to_archive,
            delete_from_archive,
            rename_in_archive,
            open_archive_entry,
            read_archive_thumbnail,
            read_native_icons,
            drag_archive_items,
            cancel_operation,
            get_startup_action,
            get_startup_file,
            show_main_window,
            resize_compact_window,
            close_app_window,
            check_for_update,
            install_update
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    {
        use tauri::Manager;
        let args: Vec<String> = std::env::args().skip(1).collect();
        let compact = parse_startup_args(&args)
            .map(|a| is_compact_action(&a.action))
            .unwrap_or(false);

        if let Some(win) = app
            .get_webview_window("main")
            .or_else(|| app.webview_windows().into_values().next())
        {
            if compact {
                let _ = win.set_resizable(false);
                let _ = win.set_always_on_top(true);
                let _ = win.set_size(tauri::LogicalSize::new(450.0, 145.0));
                position_bottom_right(&win, 450.0, 145.0);
            } else {
                let _ = win.show();
            }
        }
    }

    app.run(move |_app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if session_created { let _ = fs::remove_dir_all(&cleanup_dir); }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_zip_stores_media_and_deflates_text() {
        let tmp = unique_sibling_path(&std::env::temp_dir().join("konkan-test"), "fast-zip");
        fs::create_dir_all(&tmp).unwrap();
        let media = tmp.join("sample.jpg");
        let text = tmp.join("sample.txt");
        let payload = b"test payload for archive round trip".repeat(100);
        fs::write(&media, &payload).unwrap();
        fs::write(&text, &payload).unwrap();
        let dest = tmp.join("sample.zip");
        compress_items_sync(None, Arc::new(AtomicBool::new(false)), vec![media.to_string_lossy().into_owned(), text.to_string_lossy().into_owned()], dest.to_string_lossy().into_owned(), "zip".into(), None, Some(3), None).unwrap();
        {
            let mut archive = ZipArchive::new(File::open(&dest).unwrap()).unwrap();
            for (name, method) in [("sample.jpg", CompressionMethod::Stored), ("sample.txt", CompressionMethod::Deflated)] {
                let mut entry = archive.by_name(name).unwrap();
                assert_eq!(entry.compression(), method);
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                assert_eq!(bytes, payload);
            }
        }
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn parallel_zip_merge_preserves_names_and_contents() {
        let tmp = unique_sibling_path(&std::env::temp_dir().join("konkan-test"), "parallel-zip");
        fs::create_dir_all(&tmp).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let payload = b"parallel ZIP test data\n".repeat(20_000);
        let tracker = ProgressTracker::new(None, "Compressing", (payload.len() * 2) as u64, 2);
        let mut jobs = Vec::new();
        for name in ["a.txt", "b.txt"] {
            let path = tmp.join(name);
            fs::write(&path, &payload).unwrap();
            jobs.push((path, format!("folder/{}", name)));
        }
        let mut writer = ZipWriter::new(io::Cursor::new(Vec::new()));
        flush_zip_jobs(&mut writer, &mut jobs, 6, &tracker, &cancel).unwrap();
        assert!(jobs.is_empty());
        let mut archive = ZipArchive::new(writer.finish().unwrap()).unwrap();
        assert_eq!(archive.len(), 2);
        for name in ["folder/a.txt", "folder/b.txt"] {
            let mut entry = archive.by_name(name).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            assert_eq!(data, payload);
        }
        assert_eq!(tracker.inner.files_done.load(Ordering::Relaxed), 2);
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn zip_shard_limit_and_cancel_are_enforced() {
        let mut shard = CappedZipShard(io::Cursor::new(Vec::new()));
        io::Seek::seek(&mut shard, io::SeekFrom::Start(ZIP_SHARD_CAP)).unwrap();
        assert!(shard.write_all(b"x").is_err());
        let cancel = Arc::new(AtomicBool::new(true));
        let tracker = ProgressTracker::new(None, "Compressing", 0, 1);
        let mut jobs = vec![(PathBuf::from("unused"), "unused".to_string())];
        let mut writer = ZipWriter::new(io::Cursor::new(Vec::new()));
        assert_eq!(flush_zip_jobs(&mut writer, &mut jobs, 6, &tracker, &cancel).unwrap_err(), CANCELLED_ERR);
    }

    // Run manually in release mode on a disposable local file or folder.
    // This measures Konkan's actual encoder, not a synthetic substitute.
    #[test]
    #[ignore]
    fn benchmark_compression_local() {
        let input = std::env::var("KONKAN_BENCH_INPUT").expect("Set KONKAN_BENCH_INPUT to a local test file or folder");
        let cancel = Arc::new(AtomicBool::new(false));
        let (bytes, files) = scan_inputs_totals(&[input.clone()], &cancel).unwrap();
        assert!(bytes > 0, "Use non-empty input");
        let tmp = unique_sibling_path(&std::env::temp_dir().join("konkan-benchmark"), "run");
        fs::create_dir_all(&tmp).unwrap();
        println!("Input: {} files, {} bytes", files, bytes);
        for format in ["zip", "7z", "tar.zst"] {
            for level in [3, 6, 9] {
                let dest = tmp.join(format!("level-{}.{}", level, format));
                let started = Instant::now();
                compress_items_sync(None, cancel.clone(), vec![input.clone()], dest.to_string_lossy().into_owned(), format.into(), None, Some(level), None).unwrap();
                let elapsed = started.elapsed().as_secs_f64();
                let packed = fs::metadata(&dest).unwrap().len();
                println!("{} level {}: {:.2}s | {} bytes | {:.2}% of original | {:.2} MiB/s", format, level, elapsed, packed, packed as f64 * 100.0 / bytes as f64, bytes as f64 / 1048576.0 / elapsed.max(0.001));
                fs::remove_file(&dest).unwrap();
            }
        }
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn failed_creation_preserves_existing_destination() {
        let tmp = unique_sibling_path(&std::env::temp_dir().join("konkan-test"), "preserve");
        fs::create_dir_all(&tmp).unwrap();
        let source = tmp.join("source.txt");
        let dest = tmp.join("existing.zip");
        fs::write(&source, b"source").unwrap();
        fs::write(&dest, b"keep existing").unwrap();
        for (format, cancelled) in [("invalid", false), ("zip", true)] {
            assert!(compress_items_sync(None, Arc::new(AtomicBool::new(cancelled)), vec![source.to_string_lossy().into_owned()], dest.to_string_lossy().into_owned(), format.into(), None, Some(6), None).is_err());
            assert_eq!(fs::read(&dest).unwrap(), b"keep existing");
        }
        assert!(validate_compression_destination(&[source.to_string_lossy().into_owned()], &source).is_err());
        assert!(validate_compression_destination(&[tmp.to_string_lossy().into_owned()], &dest).is_err());
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 2);
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn bounded_solid_7z_roundtrip() {
        let tmp = unique_sibling_path(&std::env::temp_dir().join("konkan-test"), "solid");
        let source = tmp.join("source");
        fs::create_dir_all(&source).unwrap();
        let payload = b"similar text for solid compression\n".repeat(1000);
        for i in 0..5 { fs::write(source.join(format!("{}.txt", i)), &payload).unwrap(); }
        fs::write(source.join("empty.txt"), b"").unwrap();
        for level in [6, 9] {
            let dest = tmp.join(format!("test-{}.7z", level));
            let cancel = Arc::new(AtomicBool::new(false));
            compress_items_sync(None, cancel.clone(), vec![source.to_string_lossy().into_owned()], dest.to_string_lossy().into_owned(), "7z".into(), None, Some(level), None).unwrap();
            let output = tmp.join(format!("out-{}", level));
            extract_archive_sync(None, cancel, dest.to_string_lossy().into_owned(), output.to_string_lossy().into_owned(), None, Some(true), Some(false), None, None).unwrap();
            for i in 0..5 { assert_eq!(fs::read(output.join("source").join(format!("{}.txt", i))).unwrap(), payload); }
            assert_eq!(fs::read(output.join("source/empty.txt")).unwrap(), b"");
        }
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn safe_join_blocks_traversal_and_unsafe_windows_names() {
        let base = Path::new("C:\\extract_test");
        assert!(safe_join(base, "../evil.txt").is_err());
        assert!(safe_join(base, "sub/../../evil.txt").is_err());
        assert!(safe_join(base, "\\Windows\\System32\\cmd.exe").is_err());
        assert!(safe_join(base, "C:\\Users\\evil.txt").is_err());
        assert!(safe_join(base, "file.txt:hiddenstream").is_err());
        assert!(safe_join(base, "folder/CON.txt").is_err());
        assert!(safe_join(base, "NUL").is_err());
        for name in ["folder/file.txt.", "folder/file.txt ", "folder/COM¹.txt", "LPT²", "CONIN$", "CON .txt", "bad?name", "bad\u{0001}name"] {
            assert!(safe_join(base, name).is_err(), "accepted {name}");
        }
        assert!(safe_join(base, "valid/nested/report.pdf").is_ok());
    }

    #[test]
    fn empty_selection_is_not_extract_all() {
        let selection = normalize_selection_list(Some(vec![String::new()]));
        assert!(!is_selected("file.txt", selection.as_deref()));
        assert!(is_selected("file.txt", None));
    }

    #[test]
    fn failed_extraction_preserves_existing_file() {
        let root = unique_sibling_path(&std::env::temp_dir().join("konkan-test"), "extract-safe");
        fs::create_dir(&root).unwrap();
        let target = root.join("existing.txt");
        fs::write(&target, b"keep").unwrap();
        let tracker = ProgressTracker::new(None, "test", 4, 1);
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(stream_entry_to_file(&mut &b"longer"[..], &target, Some(4), 100, &tracker, &cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        assert!(stream_entry_to_file(&mut &b"x"[..], &target, Some(4), 100, &tracker, &cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        cancel.store(true, Ordering::Relaxed);
        assert!(stream_entry_to_file(&mut &b"new!"[..], &target, Some(4), 100, &tracker, &cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        cancel.store(false, Ordering::Relaxed);
        stream_entry_to_file(&mut &b"new!"[..], &target, Some(4), 100, &tracker, &cancel).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new!");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_cannot_be_its_own_extraction_target() {
        let root = unique_sibling_path(&std::env::temp_dir().join("konkan-test"), "self-extract");
        fs::create_dir(&root).unwrap();
        let source = root.join("archive.zip");
        fs::write(&source, b"keep").unwrap();
        assert!(ensure_extract_target(&root, &source, &fs::canonicalize(&source).unwrap()).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn risky_preview_extensions_are_recognized() {
        for name in ["a.EXE", "a.url", "a.docm", "a.appref-ms", "folder/a.ps1"] { assert!(risky_preview_name(name)); }
        assert!(!risky_preview_name("a.txt"));
    }

    #[test]
    fn archive_folder_stem_handles_compound_extensions() {
        assert_eq!(
            archive_folder_stem(Path::new("C:\\Downloads\\backup.tar.zst")),
            "backup"
        );
        assert_eq!(
            archive_folder_stem(Path::new("C:\\Downloads\\photos.zip")),
            "photos"
        );
        assert_eq!(
            archive_folder_stem(Path::new("C:\\Downloads\\data.7z")),
            "data"
        );
        assert_eq!(
            archive_folder_stem(Path::new("C:\\Downloads\\CON.zip")),
            "extracted_archive"
        );
    }

    #[test]
    fn timestamp_and_base64_helpers_work() {
        assert_eq!(ymd_hms_to_unix(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(ymd_hms_to_unix(2026, 11, 30, 0, 0, 0), Some(1795996800));
        assert_eq!(encode_base64(b"konkan"), "a29ua2Fu");
        assert_eq!(encode_base64(b"a"), "YQ==");
    }

    #[test]
    fn startup_args_parse_context_menu_actions() {
        let ex_here = parse_startup_args(&[
            "--extract-here".into(),
            "D:\\Downloads\\photos.zip".into(),
        ])
        .unwrap();
        assert_eq!(ex_here.action, "extract-here");
        assert!(is_compact_action(&ex_here.action));
        assert_eq!(ex_here.output_path.as_deref(), Some("D:\\Downloads"));

        let ex_folder = parse_startup_args(&[
            "--extract-to-folder".into(),
            "D:\\Downloads\\photos.zip".into(),
        ])
        .unwrap();
        assert_eq!(ex_folder.action, "extract-to-folder");
        assert!(is_compact_action(&ex_folder.action));
        assert_eq!(ex_folder.output_path.as_deref(), Some("D:\\Downloads"));

        let comp_zip = parse_startup_args(&[
            "--compress-zip".into(),
            "D:\\Docs\\report.pdf".into(),
        ])
        .unwrap();
        assert_eq!(comp_zip.action, "compress-zip");
        assert!(is_compact_action(&comp_zip.action));
        assert_eq!(
            comp_zip.output_path.as_deref(),
            Some("D:\\Docs\\report.zip")
        );

        let comp_7z = parse_startup_args(&[
            "--compress-7z".into(),
            "D:\\Docs\\report.pdf".into(),
        ])
        .unwrap();
        assert_eq!(comp_7z.action, "compress-7z");
        assert!(is_compact_action(&comp_7z.action));
        assert_eq!(comp_7z.output_path.as_deref(), Some("D:\\Docs\\report.7z"));

        let open_act = parse_startup_args(&["D:\\Downloads\\backup.7z".into()]).unwrap();
        assert_eq!(open_act.action, "open");
        assert!(!is_compact_action(&open_act.action));
        assert_eq!(open_act.output_path, None);
    }

    #[test]
    fn streaming_zip_roundtrip_and_skip_existing() {
        let tmp = std::env::temp_dir().join(format!("konkan_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src_file = tmp.join("hello.txt");
        fs::write(&src_file, b"konkan streaming test payload").unwrap();

        let zip_path = tmp.join("sample.zip");
        let cancel = Arc::new(AtomicBool::new(false));
        compress_items_sync(
            None,
            cancel.clone(),
            vec![src_file.to_string_lossy().to_string()],
            zip_path.to_string_lossy().to_string(),
            "zip".into(),
            None,
            Some(6),
            Some(false),
        )
        .unwrap();

        let out_dir = tmp.join("out");
        let extracted_to = extract_archive_sync(
            None,
            cancel.clone(),
            zip_path.to_string_lossy().to_string(),
            out_dir.to_string_lossy().to_string(),
            None,
            Some(true),
            Some(true),
            None,
            None,
        )
        .unwrap();

        let extracted_file = Path::new(&extracted_to).join("hello.txt");
        assert_eq!(
            fs::read(&extracted_file).unwrap(),
            b"konkan streaming test payload"
        );

        fs::write(&extracted_file, b"keep-me").unwrap();
        extract_archive_sync(
            None,
            cancel,
            zip_path.to_string_lossy().to_string(),
            out_dir.to_string_lossy().to_string(),
            None,
            Some(false),
            Some(true),
            None,
            None,
        )
        .unwrap();
        assert_eq!(fs::read(&extracted_file).unwrap(), b"keep-me");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn selective_zip_extraction_respects_folder_and_prefix() {
        let tmp = std::env::temp_dir().join(format!("konkan_sel_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let docs = tmp.join("root").join("docs");
        let photos = tmp.join("root").join("photos");
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir_all(&photos).unwrap();

        fs::write(docs.join("keep.txt"), b"wanted").unwrap();
        fs::write(docs.join("skip.txt"), b"unwanted").unwrap();
        fs::write(photos.join("cat.jpg"), b"meow").unwrap();

        let zip_path = tmp.join("multi.zip");
        let cancel = Arc::new(AtomicBool::new(false));
        compress_items_sync(
            None,
            cancel.clone(),
            vec![tmp.join("root").to_string_lossy().to_string()],
            zip_path.to_string_lossy().to_string(),
            "zip".into(),
            None,
            Some(6),
            Some(false),
        )
        .unwrap();

        let out_dir = tmp.join("out");
        extract_archive_sync(
            None,
            cancel,
            zip_path.to_string_lossy().to_string(),
            out_dir.to_string_lossy().to_string(),
            None,
            Some(true),
            Some(false),
            Some(vec!["root/docs/keep.txt".into()]),
            Some("root/docs".into()),
        )
        .unwrap();

        assert_eq!(fs::read(out_dir.join("keep.txt")).unwrap(), b"wanted");
        assert!(!out_dir.join("skip.txt").exists());
        assert!(!out_dir.join("root").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn add_conflicts_require_explicit_approval() {
        let incoming = vec![(PathBuf::from("one.txt"), "docs/one.txt".into(), false, 3)];
        let existing = vec![("docs/one.txt".into(), false)];
        assert_eq!(add_conflicts(&incoming, existing.clone()).unwrap(), vec!["docs/one.txt".to_string()]);
        let mut op = EditOp::Add { inputs: vec![], target_folder: "docs".into(), approved_replacements: vec![] };
        assert!(require_approved_add_conflicts(&op, &incoming, existing.clone()).is_err());
        if let EditOp::Add { approved_replacements, .. } = &mut op { approved_replacements.push("docs/one.txt".into()); }
        assert!(require_approved_add_conflicts(&op, &incoming, existing).is_ok());
        assert!(add_conflicts(&incoming, vec![("docs".into(), false)]).is_err());
        assert!(add_conflicts(&incoming, vec![("docs/ONE.txt".into(), false)]).is_err());
        assert!(add_conflicts(&incoming, vec![("docs/one.txt/child".into(), false)]).is_err());
    }

    #[test]
    fn archive_add_replacement_preserves_unapproved_and_replaces_approved() {
        let tmp = unique_sibling_path(&std::env::temp_dir().join("konkan"), "replace-test");
        fs::create_dir(&tmp).unwrap();
        let source = tmp.join("same.txt");
        let input = source.to_string_lossy().to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        for format in ["zip", "7z"] {
            fs::write(&source, b"original").unwrap();
            let archive = tmp.join(format!("test.{}", format));
            let path = archive.to_string_lossy().to_string();
            compress_items_sync(None, cancel.clone(), vec![input.clone()], path.clone(), format.into(), None, Some(3), Some(false)).unwrap();
            let before = fs::read(&archive).unwrap();
            fs::write(&source, b"replacement").unwrap();
            let add = |approved_replacements| EditOp::Add { inputs: vec![input.clone()], target_folder: String::new(), approved_replacements };
            assert!(edit_archive_sync(None, cancel.clone(), path.clone(), add(vec![]), None, Some(3), Some(false)).is_err());
            assert_eq!(fs::read(&archive).unwrap(), before);
            edit_archive_sync(None, cancel.clone(), path.clone(), add(vec!["same.txt".into()]), None, Some(3), Some(false)).unwrap();
            let out = tmp.join(format!("out-{}", format));
            fs::create_dir(&out).unwrap();
            extract_archive_sync(None, cancel.clone(), path, out.to_string_lossy().to_string(), None, Some(true), Some(false), None, None).unwrap();
            assert_eq!(fs::read(out.join("same.txt")).unwrap(), b"replacement");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn zip_safe_edit_add_rename_delete() {
        let tmp = std::env::temp_dir().join(format!("konkan_edit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let f1 = tmp.join("one.txt");
        let f2 = tmp.join("two.txt");
        fs::write(&f1, b"first").unwrap();
        fs::write(&f2, b"second").unwrap();

        let zip_path = tmp.join("edit.zip");
        let zip_str = zip_path.to_string_lossy().to_string();
        let cancel = Arc::new(AtomicBool::new(false));

        compress_items_sync(
            None,
            cancel.clone(),
            vec![f1.to_string_lossy().to_string()],
            zip_str.clone(),
            "zip".into(),
            None,
            Some(6),
            Some(false),
        )
        .unwrap();

        edit_archive_sync(
            None,
            cancel.clone(),
            zip_str.clone(),
            EditOp::Add {
                inputs: vec![f2.to_string_lossy().to_string()],
                target_folder: "docs".into(),
                approved_replacements: vec![],
            },
            None,
            Some(6),
            Some(false),
        )
        .unwrap();

        edit_archive_sync(
            None,
            cancel.clone(),
            zip_str.clone(),
            EditOp::Rename {
                old_path: "docs/two.txt".into(),
                new_path: "docs/renamed.txt".into(),
            },
            None,
            Some(6),
            Some(false),
        )
        .unwrap();

        edit_archive_sync(
            None,
            cancel,
            zip_str.clone(),
            EditOp::Delete {
                targets: vec!["one.txt".into()],
            },
            None,
            Some(6),
            Some(false),
        )
        .unwrap();

        let preview = list_archive_contents_sync(&zip_str, None).unwrap();
        let names: Vec<String> = preview.items.into_iter().map(|i| i.name).collect();
        assert_eq!(names, vec!["docs/renamed.txt"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sevenz_default_password_allows_browsing_without_password() {
        let tmp = std::env::temp_dir().join(format!("konkan_7z_pw_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src_file = tmp.join("secret.txt");
        fs::write(&src_file, b"classified payload").unwrap();

        let sz_path = tmp.join("browsable.7z");
        let sz_str = sz_path.to_string_lossy().to_string();
        let cancel = Arc::new(AtomicBool::new(false));

        compress_items_sync(
            None,
            cancel,
            vec![src_file.to_string_lossy().to_string()],
            sz_str.clone(),
            "7z".into(),
            Some("pass123".into()),
            Some(3),
            Some(false),
        )
        .unwrap();

        let preview = list_archive_contents_sync(&sz_str, None).unwrap();
        assert!(preview.requires_password);
        assert_eq!(preview.total_files, 1);
        assert_eq!(preview.items[0].name, "secret.txt");

        let _ = fs::remove_dir_all(&tmp);
    }
}