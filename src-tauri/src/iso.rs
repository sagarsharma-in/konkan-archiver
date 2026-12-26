use super::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Seek, SeekFrom};

const SECTOR_SIZE: usize = 2048;
const MAX_ISO_FILE_SIZE: u64 = u32::MAX as u64; // ISO 9660 single-extent limit (~4 GB)

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn write_u16_both(buf: &mut [u8], off: usize, val: u16) {
    buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    buf[off + 2..off + 4].copy_from_slice(&val.to_be_bytes());
}

fn write_u32_both(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    buf[off + 4..off + 8].copy_from_slice(&val.to_be_bytes());
}

fn decode_iso_datetime(b: &[u8]) -> Option<i64> {
    if b.len() < 7 || (b[0] == 0 && b[1] == 0 && b[2] == 0) {
        return None;
    }
    let year = 1900 + b[0] as i64;
    let month = b[1] as i64;
    let day = b[2] as i64;
    let hour = b[3] as i64;
    let min = b[4] as i64;
    let sec = b[5] as i64;
    let tz_quarters = b[6] as i8 as i64;
    let base = ymd_hms_to_unix(year, month, day, hour, min, sec)?;
    Some(base - tz_quarters * 900)
}

fn encode_iso_datetime(unix_secs: Option<u64>) -> [u8; 7] {
    // Default to 2026-01-01 00:00:00 UTC if timestamp unavailable
    let secs = unix_secs.unwrap_or(1767225600);
    let days = (secs / 86400) as i64;
    let rem = (secs % 86400) as u64;
    let hour = (rem / 3600) as u8;
    let min = ((rem % 3600) / 60) as u8;
    let sec = (rem % 60) as u8;

    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = (y + if m <= 2 { 1 } else { 0 }).clamp(1900, 2155);

    [(year - 1900) as u8, m, d, hour, min, sec, 0]
}

fn decode_entry_name(raw: &[u8], is_joliet: bool, is_dir: bool) -> String {
    let mut name = if is_joliet {
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        raw.iter().map(|&b| b as char).collect()
    };

    if let Some(idx) = name.rfind(';') {
        name.truncate(idx);
    }
    if !is_dir && name.ends_with('.') {
        name.pop();
    }
    name
}

struct IsoReadEntry {
    path: String,
    lba: u32,
    size: u32,
    is_dir: bool,
    modified: Option<i64>,
}

fn read_iso_entries(file: &mut File) -> Result<Vec<IsoReadEntry>, String> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut pvd_root: Option<(u32, u32)> = None;
    let mut joliet_root: Option<(u32, u32)> = None;
    let mut sector = [0u8; SECTOR_SIZE];

    for sec_idx in 16u64..128 {
        let offset = sec_idx * SECTOR_SIZE as u64;
        if offset + SECTOR_SIZE as u64 > file_len {
            break;
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        file.read_exact(&mut sector).map_err(|e| e.to_string())?;

        if &sector[1..6] != b"CD001" {
            break;
        }
        match sector[0] {
            1 => {
                let lba = read_u32_le(&sector, 156 + 2);
                let size = read_u32_le(&sector, 156 + 10);
                pvd_root = Some((lba, size));
            }
            2 => {
                let esc = &sector[88..91];
                if esc == [0x25, 0x2F, 0x40]
                    || esc == [0x25, 0x2F, 0x43]
                    || esc == [0x25, 0x2F, 0x45]
                {
                    let lba = read_u32_le(&sector, 156 + 2);
                    let size = read_u32_le(&sector, 156 + 10);
                    joliet_root = Some((lba, size));
                }
            }
            255 => break,
            _ => {}
        }
    }

    let (root_lba, root_size, is_joliet) = if let Some((lba, size)) = joliet_root {
        (lba, size, true)
    } else if let Some((lba, size)) = pvd_root {
        (lba, size, false)
    } else {
        return Err("Not a valid ISO 9660 disc image (Primary Volume Descriptor not found).".into());
    };

    let mut out = Vec::new();
    let mut visited_dirs = HashSet::new();
    let mut queue = VecDeque::new();
    visited_dirs.insert(root_lba);
    queue.push_back((root_lba, root_size, String::new(), 0usize));

    while let Some((dir_lba, dir_size, prefix, depth)) = queue.pop_front() {
        if depth > MAX_PATH_DEPTH {
            return Err("Security block: ISO directory depth exceeds safety limit.".into());
        }
        let dir_offset = dir_lba as u64 * SECTOR_SIZE as u64;
        if dir_offset >= file_len {
            continue;
        }
        let read_len = (dir_size as u64).min(file_len - dir_offset) as usize;
        let mut dir_buf = vec![0u8; read_len];
        file.seek(SeekFrom::Start(dir_offset))
            .map_err(|e| e.to_string())?;
        file.read_exact(&mut dir_buf).map_err(|e| e.to_string())?;

        let mut pos = 0usize;
        while pos < dir_buf.len() {
            let rec_len = dir_buf[pos] as usize;
            if rec_len == 0 {
                pos = ((pos / SECTOR_SIZE) + 1) * SECTOR_SIZE;
                continue;
            }
            if pos + rec_len > dir_buf.len() || rec_len < 34 {
                break;
            }

            let rec = &dir_buf[pos..pos + rec_len];
            pos += rec_len;

            let id_len = rec[32] as usize;
            if 33 + id_len > rec_len {
                continue;
            }
            let id_bytes = &rec[33..33 + id_len];
            if id_bytes == [0x00] || id_bytes == [0x01] {
                continue;
            }

            let lba = read_u32_le(rec, 2);
            let size = read_u32_le(rec, 10);
            let modified = decode_iso_datetime(&rec[18..25]);
            let is_dir = (rec[25] & 0x02) != 0;
            let name = decode_entry_name(id_bytes, is_joliet, is_dir);
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }

            let full_path = if prefix.is_empty() {
                name
            } else {
                format!("{}/{}", prefix, name)
            };

            if out.len() >= MAX_ENTRIES {
                return Err(format!(
                    "Security block: ISO contains more than {} entries.",
                    MAX_ENTRIES
                ));
            }

            out.push(IsoReadEntry {
                path: full_path.clone(),
                lba,
                size,
                is_dir,
                modified,
            });

            if is_dir && visited_dirs.insert(lba) {
                queue.push_back((lba, size, full_path, depth + 1));
            }
        }
    }

    Ok(out)
}

pub(crate) fn list_iso_contents(src: &Path) -> Result<ArchivePreview, String> {
    let mut file = File::open(src).map_err(|e| e.to_string())?;
    let entries = read_iso_entries(&mut file)?;
    let mut items = Vec::with_capacity(entries.len());
    let mut total_files = 0usize;
    let mut total_size = 0u64;

    for e in entries {
        if !e.is_dir {
            total_files += 1;
            total_size = total_size.saturating_add(e.size as u64);
        }
        items.push(ArchiveItemInfo {
            name: e.path,
            size: e.size as u64,
            is_dir: e.is_dir,
            encrypted: false,
            modified: e.modified,
        });
    }

    Ok(ArchivePreview {
        items,
        total_files,
        total_size,
        requires_password: false,
    })
}

pub(crate) fn extract_iso_archive(
    app: Option<AppHandle>,
    cancel: Arc<AtomicBool>,
    src: &Path,
    dest: &Path,
    should_overwrite: bool,
    archive_file_size: u64,
    selected_norm: Option<&[String]>,
    strip_norm: Option<&str>,
) -> Result<(), String> {
    let mut file = File::open(src).map_err(|e| e.to_string())?;
    let entries = read_iso_entries(&mut file)?;
    let canonical_src = fs::canonicalize(src).map_err(|e| e.to_string())?;

    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    for e in &entries {
        let norm = normalize_archive_path(&e.path);
        if !e.is_dir && !norm.is_empty() && is_selected(&norm, selected_norm) {
            total_files += 1;
            total_bytes = total_bytes.saturating_add(e.size as u64);
        }
    }

    let tracker = ProgressTracker::new(app, "Extracting", total_bytes, total_files);
    tracker.emit(true);

    for e in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(format!(
                "{} Earlier extracted files may remain in {}.",
                CANCELLED_ERR,
                dest.display()
            ));
        }
        let norm = normalize_archive_path(&e.path);
        if norm.is_empty() || !is_selected(&norm, selected_norm) {
            continue;
        }
        let out_rel = apply_strip_prefix(&norm, strip_norm);
        if out_rel.is_empty() {
            continue;
        }

        let target = safe_join(dest, &out_rel)?;
        ensure_extract_target(dest, &target, &canonical_src)?;

        if e.is_dir {
            fs::create_dir_all(&target).map_err(|err| err.to_string())?;
        } else {
            tracker.set_current_file(&out_rel);
            if target.exists() && !should_overwrite {
                tracker.add_bytes(e.size as u64);
                tracker.inc_file_done();
                continue;
            }
            let offset = e.lba as u64 * SECTOR_SIZE as u64;
            file.seek(SeekFrom::Start(offset))
                .map_err(|err| err.to_string())?;
            let mut limited = (&mut file).take(e.size as u64);
            stream_entry_to_file(
                &mut limited,
                &target,
                Some(e.size as u64),
                archive_file_size,
                &tracker,
                &cancel,
            )?;
            tracker.inc_file_done();
        }
    }

    tracker.emit(true);
    Ok(())
}

// ============================================================================
// ISO 9660 + JOLIET (UNICODE) WRITER
// ============================================================================

struct IsoWriteFile {
    disk_path: PathBuf,
    size: u32,
    modified: [u8; 7],
    iso_name: Vec<u8>,
    joliet_name: Vec<u8>,
    lba: u32,
}

struct IsoWriteDir {
    iso_name: Vec<u8>,
    joliet_name: Vec<u8>,
    modified: [u8; 7],
    parent_idx: usize,
    child_dirs: Vec<usize>,
    files: Vec<IsoWriteFile>,
    iso_lba: u32,
    iso_size: u32,
    joliet_lba: u32,
    joliet_size: u32,
}

fn sanitize_iso_ident(name: &str, is_dir: bool, used: &mut HashSet<String>) -> Vec<u8> {
    let clean_char = |c: char| -> char {
        let u = c.to_ascii_uppercase();
        if u.is_ascii_uppercase() || u.is_ascii_digit() || u == '_' {
            u
        } else {
            '_'
        }
    };

    let (raw_stem, raw_ext) = if is_dir {
        (name, "")
    } else if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot < name.len() - 1 {
            (&name[..dot], &name[dot + 1..])
        } else {
            (name, "")
        }
    } else {
        (name, "")
    };

    let stem_clean: String = raw_stem.chars().map(clean_char).take(20).collect();
    let ext_clean: String = raw_ext.chars().map(clean_char).take(8).collect();
    let base_stem = if stem_clean.is_empty() {
        "ITEM".to_string()
    } else {
        stem_clean
    };

    let mut candidate = if is_dir || ext_clean.is_empty() {
        base_stem.clone()
    } else {
        format!("{}.{}", base_stem, ext_clean)
    };

    let mut counter = 1usize;
    while !used.insert(candidate.clone()) {
        let suffix = format!("_{}", counter);
        let trunc: String = base_stem.chars().take(20usize.saturating_sub(suffix.len())).collect();
        candidate = if is_dir || ext_clean.is_empty() {
            format!("{}{}", trunc, suffix)
        } else {
            format!("{}{}.{}", trunc, suffix, ext_clean)
        };
        counter += 1;
    }

    if !is_dir {
        candidate.push_str(";1");
    }
    candidate.into_bytes()
}

fn encode_joliet_ident(name: &str, is_dir: bool) -> Vec<u8> {
    // Joliet allows up to 64 UCS-2 characters (128 bytes); reserve 2 chars for ";1" on files
    let max_chars = if is_dir { 64 } else { 62 };
    let mut units: Vec<u16> = name.encode_utf16().take(max_chars).collect();
    if !is_dir {
        units.push(b';' as u16);
        units.push(b'1' as u16);
    }
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_be_bytes());
    }
    bytes
}

fn build_dir_record(lba: u32, size: u32, date: [u8; 7], is_dir: bool, id: &[u8]) -> Vec<u8> {
    let mut rec_len = 33 + id.len();
    if id.len() % 2 == 0 {
        rec_len += 1;
    }
    let mut rec = vec![0u8; rec_len];
    rec[0] = rec_len as u8;
    write_u32_both(&mut rec, 2, lba);
    write_u32_both(&mut rec, 10, size);
    rec[18..25].copy_from_slice(&date);
    rec[25] = if is_dir { 0x02 } else { 0x00 };
    write_u16_both(&mut rec, 28, 1);
    rec[32] = id.len() as u8;
    rec[33..33 + id.len()].copy_from_slice(id);
    rec
}

fn serialize_dir_sectors(dirs: &[IsoWriteDir], idx: usize, joliet: bool) -> Vec<u8> {
    let dir = &dirs[idx];
    let parent = &dirs[dir.parent_idx];
    let (self_lba, self_size) = if joliet {
        (dir.joliet_lba, dir.joliet_size)
    } else {
        (dir.iso_lba, dir.iso_size)
    };
    let (par_lba, par_size) = if joliet {
        (parent.joliet_lba, parent.joliet_size)
    } else {
        (parent.iso_lba, parent.iso_size)
    };

    let mut records = Vec::new();
    records.push(build_dir_record(self_lba, self_size, dir.modified, true, &[0x00]));
    records.push(build_dir_record(par_lba, par_size, parent.modified, true, &[0x01]));

    for &child_idx in &dir.child_dirs {
        let c = &dirs[child_idx];
        let (clba, csize, cid) = if joliet {
            (c.joliet_lba, c.joliet_size, c.joliet_name.as_slice())
        } else {
            (c.iso_lba, c.iso_size, c.iso_name.as_slice())
        };
        records.push(build_dir_record(clba, csize, c.modified, true, cid));
    }

    for f in &dir.files {
        let fid = if joliet {
            f.joliet_name.as_slice()
        } else {
            f.iso_name.as_slice()
        };
        records.push(build_dir_record(f.lba, f.size, f.modified, false, fid));
    }

    let mut out = Vec::new();
    for rec in records {
        let in_sec = out.len() % SECTOR_SIZE;
        if in_sec + rec.len() > SECTOR_SIZE {
            out.resize(out.len() + (SECTOR_SIZE - in_sec), 0);
        }
        out.extend_from_slice(&rec);
    }
    let rem = out.len() % SECTOR_SIZE;
    if rem != 0 || out.is_empty() {
        out.resize(out.len() + (SECTOR_SIZE - rem), 0);
    }
    out
}

fn build_path_table(dirs: &[IsoWriteDir], joliet: bool, big_endian: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, d) in dirs.iter().enumerate() {
        let id = if i == 0 {
            &[0x00u8][..]
        } else if joliet {
            d.joliet_name.as_slice()
        } else {
            d.iso_name.as_slice()
        };
        let lba = if joliet { d.joliet_lba } else { d.iso_lba };
        let parent_num = (d.parent_idx + 1) as u16;

        out.push(id.len() as u8);
        out.push(0);
        if big_endian {
            out.extend_from_slice(&lba.to_be_bytes());
            out.extend_from_slice(&parent_num.to_be_bytes());
        } else {
            out.extend_from_slice(&lba.to_le_bytes());
            out.extend_from_slice(&parent_num.to_le_bytes());
        }
        out.extend_from_slice(id);
        if id.len() % 2 == 1 {
            out.push(0);
        }
    }
    out
}

fn write_padded_ascii(buf: &mut [u8], off: usize, len: usize, text: &str) {
    for b in &mut buf[off..off + len] {
        *b = b' ';
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(len);
    buf[off..off + n].copy_from_slice(&bytes[..n]);
}

fn write_padded_ucs2(buf: &mut [u8], off: usize, len: usize, text: &str) {
    for chunk in buf[off..off + len].chunks_exact_mut(2) {
        chunk[0] = 0x00;
        chunk[1] = 0x20;
    }
    let mut pos = off;
    for u in text.encode_utf16() {
        if pos + 2 > off + len {
            break;
        }
        buf[pos..pos + 2].copy_from_slice(&u.to_be_bytes());
        pos += 2;
    }
}

fn build_volume_descriptor(
    joliet: bool,
    vol_label: &str,
    total_sectors: u32,
    pt_size: u32,
    pt_l_lba: u32,
    pt_m_lba: u32,
    root: &IsoWriteDir,
) -> [u8; SECTOR_SIZE] {
    let mut s = [0u8; SECTOR_SIZE];
    s[0] = if joliet { 2 } else { 1 };
    s[1..6].copy_from_slice(b"CD001");
    s[6] = 1;

    if joliet {
        write_padded_ucs2(&mut s, 8, 32, "");
        write_padded_ucs2(&mut s, 40, 32, vol_label);
        s[88..91].copy_from_slice(&[0x25, 0x2F, 0x45]); // Joliet Level 3
        write_padded_ucs2(&mut s, 190, 128, "");
        write_padded_ucs2(&mut s, 318, 128, "");
        write_padded_ucs2(&mut s, 446, 128, "");
        write_padded_ucs2(&mut s, 574, 128, "Konkan Archiver");
    } else {
        write_padded_ascii(&mut s, 8, 32, "");
        let upper_label: String = vol_label
            .chars()
            .map(|c| {
                let u = c.to_ascii_uppercase();
                if u.is_ascii_uppercase() || u.is_ascii_digit() || u == '_' {
                    u
                } else {
                    '_'
                }
            })
            .take(32)
            .collect();
        write_padded_ascii(&mut s, 40, 32, &upper_label);
        write_padded_ascii(&mut s, 190, 128, "");
        write_padded_ascii(&mut s, 318, 128, "");
        write_padded_ascii(&mut s, 446, 128, "");
        write_padded_ascii(&mut s, 574, 128, "KONKAN ARCHIVER");
    }

    write_u32_both(&mut s, 80, total_sectors);
    write_u16_both(&mut s, 120, 1);
    write_u16_both(&mut s, 124, 1);
    write_u16_both(&mut s, 128, SECTOR_SIZE as u16);
    write_u32_both(&mut s, 132, pt_size);
    s[140..144].copy_from_slice(&pt_l_lba.to_le_bytes());
    s[148..152].copy_from_slice(&pt_m_lba.to_be_bytes());

    let (rlba, rsize) = if joliet {
        (root.joliet_lba, root.joliet_size)
    } else {
        (root.iso_lba, root.iso_size)
    };
    let root_rec = build_dir_record(rlba, rsize, root.modified, true, &[0x00]);
    s[156..156 + root_rec.len()].copy_from_slice(&root_rec);

    let now_str = b"2026010100000000\0";
    let zero_str = b"0000000000000000\0";
    s[813..830].copy_from_slice(now_str);
    s[830..847].copy_from_slice(now_str);
    s[847..864].copy_from_slice(zero_str);
    s[864..881].copy_from_slice(zero_str);
    s[881] = 1;
    s
}

pub(crate) fn create_iso_image(
    inputs: &[String],
    out_path: &Path,
    tracker: &ProgressTracker,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs());
    let default_date = encode_iso_datetime(now_secs);

    let mut dirs: Vec<IsoWriteDir> = vec![IsoWriteDir {
        iso_name: vec![0x00],
        joliet_name: vec![0x00],
        modified: default_date,
        parent_idx: 0,
        child_dirs: Vec::new(),
        files: Vec::new(),
        iso_lba: 0,
        iso_size: 0,
        joliet_lba: 0,
        joliet_size: 0,
    }];
    let mut path_to_dir: HashMap<String, usize> = HashMap::new();
    let mut used_iso_names: HashMap<usize, HashSet<String>> = HashMap::new();
    path_to_dir.insert(String::new(), 0);
    used_iso_names.insert(0, HashSet::new());

    let ensure_dir = |dirs: &mut Vec<IsoWriteDir>,
                      path_to_dir: &mut HashMap<String, usize>,
                      used_iso_names: &mut HashMap<usize, HashSet<String>>,
                      rel_path: &str,
                      date: [u8; 7]|
     -> usize {
        if let Some(&idx) = path_to_dir.get(rel_path) {
            return idx;
        }
        let mut cur = String::new();
        let mut parent_idx = 0usize;
        for part in rel_path.split('/').filter(|p| !p.is_empty()) {
            cur = if cur.is_empty() {
                part.to_string()
            } else {
                format!("{}/{}", cur, part)
            };
            if let Some(&idx) = path_to_dir.get(&cur) {
                parent_idx = idx;
            } else {
                let used = used_iso_names.entry(parent_idx).or_default();
                let iso_name = sanitize_iso_ident(part, true, used);
                let joliet_name = encode_joliet_ident(part, true);
                let new_idx = dirs.len();
                dirs.push(IsoWriteDir {
                    iso_name,
                    joliet_name,
                    modified: date,
                    parent_idx,
                    child_dirs: Vec::new(),
                    files: Vec::new(),
                    iso_lba: 0,
                    iso_size: 0,
                    joliet_lba: 0,
                    joliet_size: 0,
                });
                dirs[parent_idx].child_dirs.push(new_idx);
                path_to_dir.insert(cur.clone(), new_idx);
                used_iso_names.insert(new_idx, HashSet::new());
                parent_idx = new_idx;
            }
        }
        parent_idx
    };

    for input in inputs {
        let src = Path::new(input);
        if src.is_file() {
            let meta = fs::metadata(src).map_err(|e| e.to_string())?;
            if meta.len() > MAX_ISO_FILE_SIZE {
                return Err(format!(
                    "'{}' exceeds the 4 GB ISO 9660 single-file limit. Use .7z or .zip instead.",
                    src.display()
                ));
            }
            let name = src
                .file_name()
                .ok_or("Invalid filename")?
                .to_string_lossy()
                .to_string();
            let date = encode_iso_datetime(
                meta.modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs()),
            );
            let used = used_iso_names.entry(0).or_default();
            let iso_name = sanitize_iso_ident(&name, false, used);
            let joliet_name = encode_joliet_ident(&name, false);
            dirs[0].files.push(IsoWriteFile {
                disk_path: src.to_path_buf(),
                size: meta.len() as u32,
                modified: date,
                iso_name,
                joliet_name,
                lba: 0,
            });
        } else if src.is_dir() {
            let parent = src.parent().unwrap_or_else(|| Path::new(""));
            for entry_res in WalkDir::new(src) {
                let entry = entry_res.map_err(|e| format!("Failed reading folder: {}", e))?;
                let p = entry.path();
                let rel = p
                    .strip_prefix(parent)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let meta = entry.metadata().map_err(|e| e.to_string())?;
                let date = encode_iso_datetime(
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs()),
                );

                if p.is_dir() {
                    ensure_dir(&mut dirs, &mut path_to_dir, &mut used_iso_names, &rel, date);
                } else {
                    if meta.len() > MAX_ISO_FILE_SIZE {
                        return Err(format!(
                            "'{}' exceeds the 4 GB ISO 9660 single-file limit. Use .7z or .zip instead.",
                            p.display()
                        ));
                    }
                    let (dir_rel, file_name) = match rel.rfind('/') {
                        Some(idx) => (&rel[..idx], &rel[idx + 1..]),
                        None => ("", rel.as_str()),
                    };
                    let dir_idx = ensure_dir(
                        &mut dirs,
                        &mut path_to_dir,
                        &mut used_iso_names,
                        dir_rel,
                        date,
                    );
                    let used = used_iso_names.entry(dir_idx).or_default();
                    let iso_name = sanitize_iso_ident(file_name, false, used);
                    let joliet_name = encode_joliet_ident(file_name, false);
                    dirs[dir_idx].files.push(IsoWriteFile {
                        disk_path: p.to_path_buf(),
                        size: meta.len() as u32,
                        modified: date,
                        iso_name,
                        joliet_name,
                        lba: 0,
                    });
                }
            }
        }
    }

    // 1. Measure directory sizes (dummy pass)
    for i in 0..dirs.len() {
        dirs[i].iso_size = serialize_dir_sectors(&dirs, i, false).len() as u32;
        dirs[i].joliet_size = serialize_dir_sectors(&dirs, i, true).len() as u32;
    }

    // 2. Assign LBAs starting at sector 19 (after 16 system + PVD + SVD + Terminator)
    let mut next_lba: u32 = 19;

    let iso_pt_size = build_path_table(&dirs, false, false).len() as u32;
    let iso_pt_sectors = (iso_pt_size + SECTOR_SIZE as u32 - 1) / SECTOR_SIZE as u32;
    let iso_pt_l_lba = next_lba;
    next_lba += iso_pt_sectors;
    let iso_pt_m_lba = next_lba;
    next_lba += iso_pt_sectors;

    let joliet_pt_size = build_path_table(&dirs, true, false).len() as u32;
    let joliet_pt_sectors = (joliet_pt_size + SECTOR_SIZE as u32 - 1) / SECTOR_SIZE as u32;
    let joliet_pt_l_lba = next_lba;
    next_lba += joliet_pt_sectors;
    let joliet_pt_m_lba = next_lba;
    next_lba += joliet_pt_sectors;

    for d in &mut dirs {
        d.iso_lba = next_lba;
        next_lba += d.iso_size / SECTOR_SIZE as u32;
    }
    for d in &mut dirs {
        d.joliet_lba = next_lba;
        next_lba += d.joliet_size / SECTOR_SIZE as u32;
    }
    for d in &mut dirs {
        for f in &mut d.files {
            f.lba = next_lba;
            let sectors = if f.size == 0 {
                0
            } else {
                (f.size + SECTOR_SIZE as u32 - 1) / SECTOR_SIZE as u32
            };
            next_lba = next_lba
                .checked_add(sectors)
                .ok_or("Total ISO image size exceeds ISO 9660 limits.")?;
        }
    }

    let total_sectors = next_lba;
    let vol_label = out_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("KONKAN_ISO");

    let file = File::create(out_path).map_err(|e| e.to_string())?;
    let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, file);

    // 3. System area (16 zeroed sectors)
    let zero_sector = [0u8; SECTOR_SIZE];
    for _ in 0..16 {
        writer.write_all(&zero_sector).map_err(|e| e.to_string())?;
    }

    // 4. Primary Volume Descriptor, Joliet SVD, and Terminator
    let pvd = build_volume_descriptor(
        false,
        vol_label,
        total_sectors,
        iso_pt_size,
        iso_pt_l_lba,
        iso_pt_m_lba,
        &dirs[0],
    );
    let svd = build_volume_descriptor(
        true,
        vol_label,
        total_sectors,
        joliet_pt_size,
        joliet_pt_l_lba,
        joliet_pt_m_lba,
        &dirs[0],
    );
    let mut term = [0u8; SECTOR_SIZE];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;

    writer.write_all(&pvd).map_err(|e| e.to_string())?;
    writer.write_all(&svd).map_err(|e| e.to_string())?;
    writer.write_all(&term).map_err(|e| e.to_string())?;

    // 5. Path Tables (padded to sector boundaries)
    let write_padded_table = |w: &mut BufWriter<File>, mut data: Vec<u8>| -> Result<(), String> {
        let rem = data.len() % SECTOR_SIZE;
        if rem != 0 {
            data.resize(data.len() + (SECTOR_SIZE - rem), 0);
        }
        w.write_all(&data).map_err(|e| e.to_string())
    };
    write_padded_table(&mut writer, build_path_table(&dirs, false, false))?;
    write_padded_table(&mut writer, build_path_table(&dirs, false, true))?;
    write_padded_table(&mut writer, build_path_table(&dirs, true, false))?;
    write_padded_table(&mut writer, build_path_table(&dirs, true, true))?;

    // 6. Directory Sectors (ISO 9660 then Joliet)
    for i in 0..dirs.len() {
        writer
            .write_all(&serialize_dir_sectors(&dirs, i, false))
            .map_err(|e| e.to_string())?;
    }
    for i in 0..dirs.len() {
        writer
            .write_all(&serialize_dir_sectors(&dirs, i, true))
            .map_err(|e| e.to_string())?;
    }

    // 7. Stream File Data Sectors directly from disk
    let mut copy_buf = vec![0u8; STREAM_BUF_SIZE];
    for d in &dirs {
        for f in &d.files {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED_ERR.into());
            }
            let display_name = f
                .disk_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            tracker.set_current_file(&display_name);

            let mut src_f = BufReader::with_capacity(
                STREAM_BUF_SIZE,
                File::open(&f.disk_path).map_err(|e| e.to_string())?,
            );
            let mut written = 0u64;
            while written < f.size as u64 {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED_ERR.into());
                }
                let to_read = ((f.size as u64 - written) as usize).min(copy_buf.len());
                let n = src_f
                    .read(&mut copy_buf[..to_read])
                    .map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&copy_buf[..n])
                    .map_err(|e| e.to_string())?;
                written += n as u64;
                tracker.add_bytes(n as u64);
            }

            let rem = (written as usize) % SECTOR_SIZE;
            if rem != 0 {
                let pad = SECTOR_SIZE - rem;
                writer
                    .write_all(&zero_sector[..pad])
                    .map_err(|e| e.to_string())?;
            }
            tracker.inc_file_done();
        }
    }

    writer.flush().map_err(|e| e.to_string())?;
    Ok(())
}