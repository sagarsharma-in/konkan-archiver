//! Read-only Windows Imaging support. No mounts, elevation requests, or subprocesses.
use super::*;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};
    type Handle = *mut c_void;
    const READ: u32 = 0x8000_0000;
    const OPEN_EXISTING: u32 = 3;
    const DIRECTORY: u32 = 0x10;
    const REPARSE: u32 = 0x400;
    const MAX_IMAGES: u32 = 1024;
    #[repr(C)]
    struct FindData {
        attrs: u32, created: [u32; 2], accessed: [u32; 2], modified: [u32; 2],
        size_high: u32, size_low: u32, reserved: [u32; 2], name: [u16; 260], alternate: [u16; 14],
        hash: [u8; 20], security: Handle, streams: Handle, reparse: Handle,
        reparse_size: u32, resource_size: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(name: *const u16, file: Handle, flags: u32) -> Handle;
        fn GetProcAddress(module: Handle, name: *const u8) -> Handle;
        fn FreeLibrary(module: Handle) -> i32;
        fn GetLastError() -> u32;
        fn SetLastError(error: u32);
    }
    struct Library(Handle);
    impl Drop for Library { fn drop(&mut self) { unsafe { FreeLibrary(self.0); } } }
    struct Api {
        _library: Library,
        create: unsafe extern "system" fn(*const u16,u32,u32,u32,u32,*mut u32)->Handle,
        close: unsafe extern "system" fn(Handle)->i32,
        count: unsafe extern "system" fn(Handle)->u32,
        load: unsafe extern "system" fn(Handle,u32)->Handle,
        temp: unsafe extern "system" fn(Handle,*const u16)->i32,
        first: unsafe extern "system" fn(Handle,*const u16,*mut FindData)->Handle,
        next: unsafe extern "system" fn(Handle,*mut FindData)->i32,
        open_file: unsafe extern "system" fn(Handle,*const u16,u32,u32,u32)->Handle,
        read_file: unsafe extern "system" fn(Handle,*mut u8,u32,*mut u32,Handle)->i32,
    }
    fn wide(s: &std::ffi::OsStr) -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() }
    fn wstr(s: &str) -> Vec<u16> { wide(std::ffi::OsStr::new(s)) }
    fn valid(h: Handle) -> bool { !h.is_null() && h as isize != -1 }
    fn err(op: &str, code: u32) -> String { format!("{op}: {} (Windows error {code})", io::Error::from_raw_os_error(code as i32)) }
    impl Api {
        fn new() -> Result<Self,String> {
            // Search System32 only, never the archive directory or PATH.
            let library = Library(unsafe { LoadLibraryExW(wstr("wimgapi.dll").as_ptr(), ptr::null_mut(), 0x800) });
            if !valid(library.0) { return Err("Windows Imaging API is unavailable on this computer.".into()); }
            macro_rules! symbol { ($name:literal) => {{
                let p = unsafe { GetProcAddress(library.0, concat!($name,"\0").as_ptr()) };
                if p.is_null() { return Err(format!("Windows Imaging API lacks {}",$name)); }
                unsafe { std::mem::transmute(p) }
            }}; }
            Ok(Self { create: symbol!("WIMCreateFile"), close: symbol!("WIMCloseHandle"),
                count: symbol!("WIMGetImageCount"), load: symbol!("WIMLoadImage"),
                temp: symbol!("WIMSetTemporaryPath"), first: symbol!("WIMFindFirstImageFile"),
                next: symbol!("WIMFindNextImageFile"), open_file: symbol!("WIMCreateImageFile"),
                read_file: symbol!("WIMReadImageFile"), _library: library })
        }
        fn handle(&self, h: Handle, operation: &str) -> Result<Owned<'_>,String> {
            if !valid(h) { return Err(err(operation, unsafe { GetLastError() })); }
            Ok(Owned { api: self, h })
        }
        fn open(&self, src: &Path, temp: &Path) -> Result<Owned<'_>,String> {
            // Reject split/resource-only WIMs before the Windows library sees them.
            let mut header = [0u8; 48];
            File::open(src).and_then(|mut f| f.read_exact(&mut header)).map_err(|e| e.to_string())?;
            if &header[..8] != b"MSWIM\0\0\0" || u16::from_le_bytes([header[40],header[41]]) != 1 ||
                u16::from_le_bytes([header[42],header[43]]) != 1 {
                return Err("Invalid or split WIM; only standalone WIM archives are supported.".into());
            }
            let h = self.handle(unsafe { (self.create)(wide(src.as_os_str()).as_ptr(),READ,OPEN_EXISTING,0,0,ptr::null_mut()) }, "Open WIM")?;
            if unsafe { (self.temp)(h.h,wide(temp.as_os_str()).as_ptr()) } == 0 {
                return Err(err("Set WIM temporary directory",unsafe { GetLastError() }));
            }
            Ok(h)
        }
    }
    struct Owned<'a> { api: &'a Api, h: Handle }
    impl Drop for Owned<'_> { fn drop(&mut self) { unsafe { (self.api.close)(self.h); } } }
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Result<Self,String> {
            let p = unique_sibling_path(&std::env::temp_dir().join("konkan-wim"),"session");
            fs::create_dir(&p).map_err(|e| e.to_string())?;
            Ok(Self(p))
        }
    }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    #[derive(Clone)]
    struct Entry { index: u32, internal: String, item: ArchiveItemInfo }
    fn checked_component(s: &str) -> Result<(),String> {
        if s.is_empty() || s == "." || s == ".." || s.ends_with([' ','.']) ||
            s.chars().any(|c| c < ' ' || "<>:\"|?*/\\".contains(c)) || is_windows_reserved_name(s) {
            return Err(format!("Unsafe WIM filename: {s}"));
        }
        Ok(())
    }
    fn scan(api: &Api, wim: &Owned<'_>, cancel: Option<&AtomicBool>) -> Result<Vec<Entry>,String> {
        let count = unsafe { (api.count)(wim.h) };
        if count == 0 || count > MAX_IMAGES { return Err("Invalid or excessive WIM image count.".into()); }
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for index in 1..=count {
            let image = api.handle(unsafe { (api.load)(wim.h,index) },"Load WIM image")?;
            let prefix = format!("Image {index}");
            entries.push(Entry { index, internal: String::new(), item: ArchiveItemInfo { name: prefix.clone(), size:0,is_dir:true,encrypted:false,modified:None } });
            let mut pending = vec![String::new()];
            while let Some(folder) = pending.pop() {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { return Err(CANCELLED_ERR.into()); }
                let pattern = format!("{}\\*.*",folder);
                let mut data: FindData = unsafe { std::mem::zeroed() };
                unsafe { SetLastError(0); }
                let raw = unsafe { (api.first)(image.h,wstr(&pattern).as_ptr(),&mut data) };
                if !valid(raw) {
                    let code = unsafe { GetLastError() };
                    if code == 2 || code == 18 { continue; }
                    return Err(err("Enumerate WIM directory",code));
                }
                let find = api.handle(raw,"Enumerate WIM directory")?;
                loop {
                    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { return Err(CANCELLED_ERR.into()); }
                    let len = data.name.iter().position(|&c| c==0).ok_or("Unterminated WIM filename")?;
                    let name = String::from_utf16(&data.name[..len]).map_err(|_| "Invalid Unicode WIM filename")?;
                    if name != "." && name != ".." && data.attrs & REPARSE == 0 {
                        checked_component(&name)?;
                        let internal = format!("{folder}\\{name}");
                        let rel = format!("{prefix}/{}",internal.trim_start_matches('\\').replace('\\',"/"));
                        safe_join(Path::new("."),&rel)?;
                        if entries.len() >= MAX_ENTRIES || !seen.insert(rel.to_lowercase()) { return Err("Excessive or duplicate WIM entries.".into()); }
                        let is_dir = data.attrs & DIRECTORY != 0;
                        let size = if is_dir { 0 } else { ((data.size_high as u64)<<32) | data.size_low as u64 };
                        let ticks = ((data.modified[1] as u64)<<32) | data.modified[0] as u64;
                        let modified = if ticks == 0 { None } else { Some((ticks/10_000_000) as i64 - 11_644_473_600) };
                        if is_dir { pending.push(internal.clone()); }
                        entries.push(Entry { index,internal,item:ArchiveItemInfo { name:rel,size,is_dir,encrypted:false,modified } });
                    }
                    unsafe { SetLastError(0); }
                    if unsafe { (api.next)(find.h,&mut data) } == 0 {
                        let code = unsafe { GetLastError() };
                        if code != 18 { return Err(err("Continue WIM enumeration",code)); }
                        break;
                    }
                }
            }
        }
        Ok(entries)
    }
    pub(super) fn list(src: &Path) -> Result<ArchivePreview,String> {
        let api = Api::new()?; let temp = Temp::new()?; let wim = api.open(src,&temp.0)?;
        let items: Vec<_> = scan(&api,&wim,None)?.into_iter().map(|e|e.item).collect();
        let total_files = items.iter().filter(|e|!e.is_dir).count();
        let total_size = items.iter().try_fold(0u64,|n,e|n.checked_add(e.size)).ok_or("WIM size overflow")?;
        Ok(ArchivePreview { items,total_files,total_size,requires_password:false })
    }
    pub(super) fn extract(app: Option<AppHandle>, cancel: Arc<AtomicBool>, src: &Path, dest: &Path,
        overwrite: bool, archive_size: u64, selected: Option<&[String]>, strip: Option<&str>) -> Result<(),String> {
        let meta = fs::symlink_metadata(dest).map_err(|e|e.to_string())?;
        if !meta.is_dir() || is_symlink_or_reparse(&meta) { return Err("Unsafe WIM extraction root.".into()); }
        let api = Api::new()?; let temp = Temp::new()?; let wim = api.open(src,&temp.0)?;
        let entries = scan(&api,&wim,Some(cancel.as_ref()))?;
        let source = fs::canonicalize(src).map_err(|e|e.to_string())?;
        let mut jobs = Vec::new(); let mut seen = HashSet::new(); let mut total = 0u64; let mut files = 0;
        for entry in entries {
            if !is_selected(&entry.item.name,selected) { continue; }
            let rel = apply_strip_prefix(&entry.item.name,strip);
            let target = safe_join(dest,&rel)?; ensure_safe_target_path(dest,&target)?;
            if !seen.insert(rel.to_lowercase()) { return Err("Conflicting WIM output paths.".into()); }
            if let Ok(m) = fs::symlink_metadata(&target) {
                if is_symlink_or_reparse(&m) || (entry.item.is_dir && !m.is_dir()) || (!entry.item.is_dir && !m.is_file()) ||
                    fs::canonicalize(&target).ok().as_ref() == Some(&source) { return Err("Unsafe or conflicting WIM output.".into()); }
            }
            if !entry.item.is_dir { total = total.checked_add(entry.item.size).ok_or("WIM size overflow")?; files += 1; }
            jobs.push((entry,target));
        }
        check_bomb_ratio(total,archive_size)?;
        let tracker = ProgressTracker::new(app,"Extracting",total,files); tracker.emit(true);
        let mut image = None; let mut current = 0;
        for (entry,target) in jobs {
            if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
            ensure_safe_target_path(dest,&target)?;
            if entry.item.is_dir { fs::create_dir_all(&target).map_err(|e|e.to_string())?; continue; }
            tracker.set_current_file(&entry.item.name);
            if target.exists() && !overwrite { tracker.add_bytes(entry.item.size); tracker.inc_file_done(); continue; }
            if current != entry.index {
                drop(image.take()); image = Some(api.handle(unsafe { (api.load)(wim.h,entry.index) },"Load WIM image")?); current=entry.index;
            }
            let h = api.handle(unsafe { (api.open_file)(image.as_ref().unwrap().h,wstr(&entry.internal).as_ptr(),READ,OPEN_EXISTING,0) },"Open WIM file")?;
            let parent = target.parent().ok_or("Invalid WIM output path")?;
            fs::create_dir_all(parent).map_err(|e|e.to_string())?; ensure_safe_target_path(dest,&target)?;
            let tmp = unique_sibling_path(&parent.join("konkan-output"),"wim");
            let file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e|e.to_string())?;
            let result = (|| -> Result<(),String> {
                let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE,file);
                let mut buf = vec![0u8;STREAM_BUF_SIZE]; let mut remaining = entry.item.size;
                while remaining > 0 {
                    if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
                    let requested = remaining.min(buf.len() as u64) as u32; let mut got = 0u32;
                    if unsafe { (api.read_file)(h.h,buf.as_mut_ptr(),requested,&mut got,ptr::null_mut()) } == 0 { return Err(err("Read WIM file",unsafe { GetLastError() })); }
                    if got == 0 || got > requested { return Err("WIM file length mismatch.".into()); }
                    writer.write_all(&buf[..got as usize]).map_err(|e|e.to_string())?;
                    remaining -= got as u64; check_bomb_ratio(tracker.add_bytes(got as u64),archive_size)?;
                }
                writer.flush().map_err(|e|e.to_string())?; drop(writer);
                if cancel.load(Ordering::Relaxed) { return Err(CANCELLED_ERR.into()); }
                ensure_safe_target_path(dest,&target)?;
                if target.exists() {
                    if !overwrite || !target.is_file() || fs::canonicalize(&target).ok().as_ref() == Some(&source) { return Err("Unsafe or newly appeared WIM destination.".into()); }
                    atomic_replace_file(&tmp,&target)?;
                } else { fs::rename(&tmp,&target).map_err(|e|e.to_string())?; }
                Ok(())
            })();
            if result.is_err() { let _ = fs::remove_file(&tmp); }
            result?; tracker.inc_file_done();
        }
        tracker.emit(true); Ok(())
    }
}
#[cfg(windows)]
pub(super) fn list(src: &Path) -> Result<ArchivePreview,String> { platform::list(src) }
#[cfg(windows)]
pub(super) fn extract(app: Option<AppHandle>, cancel: Arc<AtomicBool>, src: &Path, dest: &Path,
    overwrite: bool, archive_size: u64, selected: Option<&[String]>, strip: Option<&str>) -> Result<(),String> {
    platform::extract(app,cancel,src,dest,overwrite,archive_size,selected,strip)
}
#[cfg(not(windows))]
pub(super) fn list(_: &Path) -> Result<ArchivePreview,String> { Err("WIM support currently requires Windows.".into()) }
#[cfg(not(windows))]
pub(super) fn extract(_: Option<AppHandle>, _: Arc<AtomicBool>, _: &Path, _: &Path, _: bool, _: u64, _: Option<&[String]>, _: Option<&str>) -> Result<(),String> { Err("WIM support currently requires Windows.".into()) }
