//! Read-only RAR support. The decoder writes only through our bounded writer.
use super::*;
use rar_reader::{Archive as RarArchive, Limits};

type Reader = RarArchive<BufReader<File>>;

fn open(src: &Path) -> Result<Reader, String> {
    let mut limits = Limits::default();
    limits.max_entries = MAX_ENTRIES as u32;
    limits.max_memory = 320 * 1024 * 1024;
    // Single-volume only: never discover or open another file automatically.
    let file = File::open(src).map_err(|e| e.to_string())?;
    let archive = RarArchive::with_limits(BufReader::new(file), limits)
        .map_err(|e| format!("Cannot read RAR (encrypted headers and some RAR variants are not supported): {e}"))?;
    if archive.is_multi_volume() {
        return Err("Multi-volume RAR archives are not supported in this build.".into());
    }
    Ok(archive)
}

fn checked_name(entry: &rar_reader::Entry) -> Result<String, String> {
    let name = entry.sanitized_path().map_err(|e| format!("Unsafe RAR path: {e}"))?;
    let name = name.trim_end_matches('/').to_string();
    if name.is_empty() || name.split('/').any(|p| p.is_empty() || p == "." || p == ".." ||
        p.ends_with([' ', '.']) || p.chars().any(|c| c < ' ' || "<>:\"|?*\\".contains(c))) {
        return Err(format!("Unsafe Windows filename in RAR: {name}"));
    }
    safe_join(Path::new("."), &name)?;
    Ok(name)
}

pub(super) fn list(src: &Path) -> Result<ArchivePreview, String> {
    let archive = open(src)?;
    let mut items = Vec::new();
    let mut total_files = 0usize;
    let mut total_size = 0u64;
    let mut requires_password = false;
    for entry in archive.entries() {
        // Do not advertise links as regular files; extraction rejects them.
        if !entry.is_file() && !entry.is_dir() { continue; }
        let name = checked_name(entry)?;
        if entry.is_file() {
            total_files += 1;
            total_size = total_size.saturating_add(entry.size);
        }
        requires_password |= entry.encrypted;
        items.push(ArchiveItemInfo { name, size: entry.size, is_dir: entry.is_dir(),
            encrypted: entry.encrypted, modified: entry.modified.map(|dt| dt.unix_seconds()) });
    }
    Ok(ArchivePreview { items, total_files, total_size, requires_password })
}

struct BoundedWriter<'a> {
    file: BufWriter<File>, written: u64, limit: u64, archive_size: u64,
    tracker: &'a ProgressTracker, cancel: &'a AtomicBool,
}
impl Write for BoundedWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) { return Err(io::Error::other(CANCELLED_ERR)); }
        let next = self.written.checked_add(buf.len() as u64)
            .ok_or_else(|| io::Error::other("RAR size overflow"))?;
        if next > self.limit { return Err(io::Error::other("RAR entry exceeded declared size")); }
        let total = self.tracker.inner.processed_bytes.load(Ordering::Relaxed)
            .saturating_add(buf.len() as u64);
        check_bomb_ratio(total, self.archive_size).map_err(io::Error::other)?;
        let n = self.file.write(buf)?;
        self.written += n as u64;
        self.tracker.add_bytes(n as u64);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> { self.file.flush() }
}

pub(super) fn extract(app: Option<AppHandle>, cancel: Arc<AtomicBool>, src: &Path,
    dest: &Path, overwrite: bool, archive_size: u64, selected: Option<&[String]>,
    strip: Option<&str>) -> Result<(), String> {
    let dest_meta = fs::symlink_metadata(dest).map_err(|e| e.to_string())?;
    if !dest_meta.is_dir() || is_symlink_or_reparse(&dest_meta) { return Err("Unsafe extraction root.".into()); }
    let mut archive = open(src)?;
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    let mut files = 0usize;
    let canonical_src = fs::canonicalize(src).map_err(|e| e.to_string())?;
    for (index, entry) in archive.entries().iter().enumerate() {
        if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
        let norm = normalize_archive_path(&entry.name);
        if !is_selected(&norm, selected) { continue; }
        if !entry.is_file() && !entry.is_dir() { return Err("RAR links and special entries cannot be extracted safely.".into()); }
        if entry.encrypted { return Err("Password-protected RAR extraction is not supported in this build.".into()); }
        let name = checked_name(entry)?;
        let rel = apply_strip_prefix(&name, strip);
        let target = safe_join(dest, &rel)?;
        ensure_safe_target_path(dest, &target)?;
        if !seen.insert(rel.to_lowercase()) { return Err(format!("Duplicate Windows RAR path: {rel}")); }
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if is_symlink_or_reparse(&meta) || (entry.is_dir() && !meta.is_dir()) || (entry.is_file() && !meta.is_file()) {
                return Err(format!("Unsafe or conflicting destination: {}", target.display()));
            }
            if fs::canonicalize(&target).ok().as_ref() == Some(&canonical_src) {
                return Err("Cannot extract over the source archive.".into());
            }
        }
        if entry.is_file() {
            total = total.checked_add(entry.size).ok_or("RAR size overflow")?;
            files += 1;
        }
        jobs.push((index, name, target, entry.size, entry.is_dir()));
    }
    check_bomb_ratio(total, archive_size)?;
    let tracker = ProgressTracker::new(app, "Extracting", total, files);
    tracker.emit(true);
    for (index, name, target, size, is_dir) in jobs {
        if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
        ensure_safe_target_path(dest, &target)?;
        if is_dir { fs::create_dir_all(&target).map_err(|e| e.to_string())?; continue; }
        tracker.set_current_file(&name);
        if target.exists() && !overwrite { tracker.add_bytes(size); tracker.inc_file_done(); continue; }
        let parent = target.parent().ok_or("Invalid extraction destination")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        ensure_safe_target_path(dest, &target)?;
        // Decode to a sibling temporary file. Publish only after checksum and size checks.
        let tmp = unique_sibling_path(&parent.join("konkan-output"), "rar");
        let file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
            .map_err(|e| format!("Cannot create temporary extraction file: {e}"))?;
        let result = (|| -> Result<(), String> {
            let mut writer = BoundedWriter { file: BufWriter::with_capacity(STREAM_BUF_SIZE, file),
                written: 0, limit: size, archive_size, tracker: &tracker, cancel: &cancel };
            let decoded = archive.extract(index, &mut writer).map_err(|e| format!("RAR extraction failed for {name}: {e}"))?;
            if decoded != size || writer.written != size { return Err(format!("RAR size mismatch for {name}")); }
            writer.flush().map_err(|e| e.to_string())?;
            drop(writer);
            if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
            ensure_safe_target_path(dest, &target)?;
            if target.exists() {
                if !overwrite { return Err("Destination appeared during extraction; retry with conflict handling.".into()); }
                if !target.is_file() || fs::canonicalize(&target).ok().as_ref() == Some(&canonical_src) {
                    return Err("Unsafe extraction destination.".into());
                }
                atomic_replace_file(&tmp, &target)?;
            } else {
                fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        if result.is_err() { let _ = fs::remove_file(&tmp); }
        result?;
        tracker.inc_file_done();
    }
    tracker.emit(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stored_rar_browse_extract_and_skip() {
        for fixture in [include_bytes!("../../tests/fixtures/stored.rar").as_slice(),
                        include_bytes!("../../tests/fixtures/stored-rar5.rar").as_slice()] {
        let root = unique_sibling_path(&std::env::temp_dir().join("konkan_rar_test"), "test");
        fs::create_dir_all(&root).unwrap();
        let src = root.join("fixture.rar");
        fs::write(&src, fixture).unwrap();
        let preview = list(&src).unwrap();
        assert_eq!(preview.total_files, 2);
        assert!(preview.items.iter().any(|e| e.name == "folder/hello.txt"));
        let dest = root.join("out"); fs::create_dir(&dest).unwrap();
        let selected = vec!["folder/hello.txt".to_string()];
        extract(None, Arc::new(AtomicBool::new(false)), &src, &dest, false,
            fs::metadata(&src).unwrap().len(), Some(&selected), Some("folder")).unwrap();
        assert_eq!(fs::read(dest.join("hello.txt")).unwrap(), b"hello RAR\n");
        assert!(!dest.join("other.txt").exists());
        fs::write(dest.join("hello.txt"), b"keep").unwrap();
        extract(None, Arc::new(AtomicBool::new(false)), &src, &dest, false,
            fs::metadata(&src).unwrap().len(), Some(&selected), Some("folder")).unwrap();
        assert_eq!(fs::read(dest.join("hello.txt")).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
        }
    }
}
