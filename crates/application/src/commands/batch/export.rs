//! One writer per selected destination. The card authorizes its exact
//! composite and mask. An editable original is never an export fallback.
use crate::{
    content::Selected, delivery::Batch, delivery::Outcome, operations::Delivery, pages::Card,
};
use andthen_storage::live::Live;
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};
use unicode_segmentation::UnicodeSegmentation;

const INVALID: i32 = -2;
const MISSING: i32 = -201;
const CHANGED: i32 = -202;
const DIRECTORY: i32 = -203;
const WRITE: i32 = -204;
const EXHAUSTED: i32 = -205;
pub(super) const UNKNOWN: i32 = -206;
const TARGET_EXISTS: i32 = -207;

#[derive(Deserialize)]
struct Picture {
    id: String,
    kind: String,
    version: i64,
    title: String,
    #[serde(rename = "imageID")]
    digest: String,
    markup: Option<serde::de::IgnoredAny>,
}

fn material(store: &Live, card: &Card) -> Result<(String, Vec<u8>), i32> {
    let frozen: Picture = serde_json::from_slice(&card.payload.body).map_err(|_| INVALID)?;
    if frozen.id != card.id
        || frozen.kind != card.kind
        || frozen.version != card.version
        || frozen.markup.is_some()
        || uuid::Uuid::from_bytes(card.key)
            .to_string()
            .to_ascii_uppercase()
            != frozen.id
    {
        return Err(INVALID);
    }
    store.check()?;
    let bytes = store.read(|db, reserved| {
        let mut seen = false;
        db.browse(std::slice::from_ref(&card.id), false, |_, row| {
            let live: Picture = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            if live.id != frozen.id
                || live.kind != frozen.kind
                || live.version != frozen.version
                || live.digest != frozen.digest
                || live.markup.is_some()
                || row.markup != card.payload.markup.as_deref()
            {
                return Err(CHANGED);
            }
            seen = true;
            Ok(())
        })?;
        if !seen {
            return Err(MISSING);
        }
        db.original_for_paste(store.root(), &frozen.digest, reserved)?
            .ok_or(MISSING)
    })?;
    Ok((frozen.title, bytes))
}

pub(crate) struct Exporter {
    path: PathBuf,
    #[cfg(any(target_os = "macos", windows))]
    directory: File,
    #[cfg(unix)]
    stamp: (u64, u64),
    suffixes: HashMap<String, usize>,
    reserved: std::collections::HashSet<String>,
    en: bool,
}
#[cfg(unix)]
fn stamp(info: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (info.dev(), info.ino())
}

#[cfg(windows)]
fn windows_identity(path: &Path) -> Result<(u64, u64), i32> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let handle = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| DIRECTORY)?;
    crate::recording::output::file_id(&handle).map_err(|_| DIRECTORY)
}

impl Exporter {
    pub(crate) fn new(path: &Path, en: bool, expected: Option<(u64, u64)>) -> Result<Self, i32> {
        let selected = fs::symlink_metadata(path).map_err(|_| DIRECTORY)?;
        if !path.is_absolute() || !selected.is_dir() {
            return Err(DIRECTORY);
        }
        #[cfg(unix)]
        let selected = stamp(&selected);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if selected.file_attributes() & 0x400 != 0 {
                return Err(DIRECTORY);
            }
        }
        let path = path.canonicalize().map_err(|_| DIRECTORY)?;
        #[cfg(target_os = "macos")]
        let directory = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&path)
                .map_err(|_| DIRECTORY)?
        };
        #[cfg(windows)]
        let directory = {
            use std::os::windows::fs::OpenOptionsExt;
            // Deny deletion and renaming for the lifetime of the batch.
            OpenOptions::new()
                .read(true)
                .share_mode(3)
                .custom_flags(0x0200_0000 | 0x0020_0000)
                .open(&path)
                .map_err(|_| DIRECTORY)?
        };
        #[cfg(target_os = "macos")]
        let stamp = stamp(&directory.metadata().map_err(|_| DIRECTORY)?);
        #[cfg(all(unix, not(target_os = "macos")))]
        let stamp = stamp(&path.metadata().map_err(|_| DIRECTORY)?);
        #[cfg(unix)]
        if stamp != selected || expected.is_some_and(|value| value != stamp) {
            return Err(DIRECTORY);
        }
        #[cfg(windows)]
        {
            let stamp = crate::recording::output::file_id(&directory).map_err(|_| DIRECTORY)?;
            if expected.is_some_and(|value| value != stamp) {
                return Err(DIRECTORY);
            }
        }
        #[cfg(not(any(unix, windows)))]
        if expected.is_some() {
            return Err(DIRECTORY);
        }
        let writer = Self {
            path,
            #[cfg(any(target_os = "macos", windows))]
            directory,
            #[cfg(unix)]
            stamp,
            suffixes: HashMap::new(),
            reserved: Default::default(),
            en,
        };
        writer.check()?;
        Ok(writer)
    }

    pub(super) fn checked_directory(&self) -> Result<PathBuf, i32> {
        self.check()?;
        Ok(self.path.clone())
    }

    fn check(&self) -> Result<(), i32> {
        let current = self.path.symlink_metadata().map_err(|_| DIRECTORY)?;
        if !current.is_dir() {
            return Err(DIRECTORY);
        }
        #[cfg(unix)]
        if stamp(&current) != self.stamp {
            return Err(DIRECTORY);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if current.file_attributes() & 0x400 != 0
                || windows_identity(&self.path)?
                    != crate::recording::output::file_id(&self.directory).map_err(|_| DIRECTORY)?
                || self.path.canonicalize().map_err(|_| DIRECTORY)? != self.path
            {
                return Err(DIRECTORY);
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn create(&self, name: &str) -> io::Result<File> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let component = std::ffi::CString::new(name)?;
        // SAFETY: the descriptor remains live for this call, the candidate is
        // a single component and a successful open returns a new owned fd.
        let fd = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                component.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
    #[cfg(not(target_os = "macos"))]
    fn create(&self, name: &str) -> io::Result<File> {
        let mut options = OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_GENERIC_WRITE, FILE_SHARE_READ,
            };
            // Keep this exact file open against replacement until sync or
            // deletion by handle. No cleanup by filename on Windows.
            options
                .access_mode(FILE_GENERIC_WRITE | DELETE)
                .share_mode(FILE_SHARE_READ);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .write(true)
            .create_new(true)
            .open(self.path.join(name))
    }

    /// Reserve a name inside this plan only. Nothing is created until the
    /// caller presents the exact reviewed plan and a delivery permission.
    pub(super) fn target(&mut self, store: &Live, card: &Card) -> Result<String, i32> {
        self.check()?;
        let (title, bytes) = material(store, card)?;
        let (base, ext) = filename(&title, &bytes, if self.en { "Image" } else { "图片" })?;
        self.reserve(&base, &ext)
    }

    fn reserve(&mut self, base: &str, ext: &str) -> Result<String, i32> {
        let original = format!("{base}.{ext}");
        let start = self.suffixes.get(&original).copied().unwrap_or(1);
        for i in start..=100_000 {
            let name = if i == 1 {
                original.clone()
            } else {
                format!("{base} ({i}).{ext}")
            };
            self.check()?;
            if self.reserved.contains(&name.to_lowercase()) {
                continue;
            }
            match self.path.join(&name).symlink_metadata() {
                Ok(_) => continue,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(DIRECTORY),
            }
            self.reserved.insert(name.to_lowercase());
            self.suffixes.insert(original, i + 1);
            return Ok(name);
        }
        Err(EXHAUSTED)
    }

    fn write_as(&self, store: &Live, card: &Card, name: &str) -> Result<String, i32> {
        self.check()?;
        if !self.reserved.contains(&name.to_lowercase()) || name.contains(['/', '\\']) {
            return Err(INVALID);
        }
        let (_, bytes) = material(store, card)?;
        self.write_stream(name, &mut bytes.as_slice())?;
        Ok(name.to_owned())
    }

    /// The result panel has already encoded the selected representation.
    /// Retry only an exclusive-create collision, before reading any input.
    pub(crate) fn write_result(
        &mut self,
        title: &str,
        extension: &str,
        mut data: impl Read,
    ) -> Outcome {
        let ext = extension.to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "txt" | "rtf" | "html" | "png" | "mp4" | "mov" | "m4v"
        ) {
            return Outcome::Failed;
        }
        let base = stem(title, &ext, if self.en { "Result" } else { "结果" });
        loop {
            let Ok(name) = self.reserve(&base, &ext) else {
                return Outcome::Failed;
            };
            match self.write_stream(&name, &mut data) {
                Ok(()) => return Outcome::Confirmed,
                Err(TARGET_EXISTS) => continue,
                Err(UNKNOWN) => return Outcome::Unknown,
                Err(_) => return Outcome::Failed,
            }
        }
    }

    fn write_stream(&self, name: &str, data: &mut impl Read) -> Result<(), i32> {
        self.check()?;
        let mut file = self.create(name).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                TARGET_EXISTS
            } else {
                WRITE
            }
        })?;
        self.owned(name, &file)?;
        let written = io::copy(data, &mut file).and_then(|length| {
            file.sync_all()?;
            Ok(length)
        });
        let length = self.owned(name, &file)?;
        match written {
            Ok(expected) if expected == length => Ok(()),
            Ok(_) => Err(UNKNOWN),
            Err(_) => {
                self.discard(name, &file)?;
                Err(WRITE)
            }
        }
    }

    // Once create succeeded an uncertain result cannot be retried. Never
    // unlink or overwrite a path which another actor could have replaced.
    fn owned(&self, name: &str, file: &File) -> Result<u64, i32> {
        self.check().map_err(|_| UNKNOWN)?;
        let path = self.path.join(name);
        let info = path.symlink_metadata().map_err(|_| UNKNOWN)?;
        if !info.is_file() {
            return Err(UNKNOWN);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if info.nlink() != 1 || stamp(&info) != stamp(&file.metadata().map_err(|_| UNKNOWN)?) {
                return Err(UNKNOWN);
            }
        }
        #[cfg(windows)]
        if windows_identity(&path).map_err(|_| UNKNOWN)?
            != crate::recording::output::file_id(file).map_err(|_| UNKNOWN)?
        {
            return Err(UNKNOWN);
        }
        Ok(file.metadata().map_err(|_| UNKNOWN)?.len())
    }

    fn discard(&self, name: &str, file: &File) -> Result<(), i32> {
        self.owned(name, file)?;
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
            };
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: the exclusive handle and disposition structure remain
            // valid throughout the synchronous request.
            if unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileDispositionInfo,
                    std::ptr::from_ref(&info).cast(),
                    std::mem::size_of_val(&info) as u32,
                )
            } == 0
            {
                return Err(UNKNOWN);
            }
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            let component = std::ffi::CString::new(name).map_err(|_| UNKNOWN)?;
            // SAFETY: use the same pinned directory and single component
            // as exclusive creation. Both borrows outlive this call.
            if unsafe { libc::unlinkat(self.directory.as_raw_fd(), component.as_ptr(), 0) } != 0 {
                return Err(UNKNOWN);
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        fs::remove_file(self.path.join(name)).map_err(|_| UNKNOWN)?;
        Ok(())
    }

    pub(super) fn deliver(
        &self,
        store: &Live,
        card: &Card,
        name: &str,
        batch: Batch,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<String, i32> {
        let transfer = batch.prepare(0).map_err(|_| CHANGED)?;
        let (result, report) = transfer
            .dispatch(|op, item| {
                let result = if op != Delivery::Export
                    || cancelled.load(std::sync::atomic::Ordering::Acquire)
                    || !matches_card(store, card, item)
                {
                    Err(CHANGED)
                } else {
                    self.write_as(store, card, name)
                };
                let outcome = match &result {
                    Ok(_) => Outcome::Confirmed,
                    Err(UNKNOWN) => Outcome::Unknown,
                    Err(_) => Outcome::Failed,
                };
                (result, outcome)
            })
            .map_err(|_| CHANGED)?;
        // A receipt error queues bookkeeping only. The filesystem result
        // remains authoritative and cannot turn into a second file write.
        let _ = report.settle();
        result
    }
}

fn matches_card(store: &Live, card: &Card, item: &Selected) -> bool {
    let reference = item.reference();
    item.valid()
        && reference.id().as_bytes() == &card.key
        && reference.version().and_then(|v| i64::try_from(v).ok()) == Some(card.version)
        && item
            .asset()
            .is_some_and(|image| Some(&image.digest) == card.payload.image.as_ref())
        && store.read(|db, _| db.validate_frozen_input(item)).is_ok()
}

#[cfg(test)]
impl Exporter {
    fn write(&mut self, store: &Live, card: &Card) -> Result<String, i32> {
        let name = self.target(store, card)?;
        self.write_as(store, card, &name)
    }
}

fn filename(title: &str, bytes: &[u8], fallback: &str) -> Result<(String, String), i32> {
    let alias = title
        .trim()
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_ascii_lowercase();
    let ext = extension(bytes, &alias).ok_or(INVALID)?;
    if ext.is_empty() || ext.len() > 24 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(INVALID);
    }
    Ok((stem(title, &ext, fallback), ext))
}

fn stem(title: &str, ext: &str, fallback: &str) -> String {
    let safe = title.replace(
        |c: char| c.is_control() || matches!(c, '/' | ':' | '\\' | '<' | '>' | '"' | '|' | '?' | '*' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        "-",
    );
    let edge = |c: char| c == '.' || c.is_whitespace();
    let safe = safe.trim_matches(edge);
    let base = safe
        .rsplit_once('.')
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
        .map_or(safe, |(base, _)| base.trim_matches(edge));
    let mut name = String::new();
    for cluster in base.graphemes(true).take(70) {
        if name.len() + cluster.len() > 215 {
            break;
        }
        name.push_str(cluster);
    }
    if name.is_empty() {
        name.push_str(fallback);
    }
    {
        let token = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        if matches!(
            token.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|key| {
            token
                .strip_prefix(key)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        }) {
            name.insert(0, '_');
        }
    }
    name
}

#[cfg(not(target_os = "macos"))]
fn extension(bytes: &[u8], alias: &str) -> Option<String> {
    let kind = image::guess_format(bytes).ok()?;
    let image = image::load_from_memory_with_format(bytes, kind).ok()?;
    if image.width() == 0 || image.height() == 0 {
        return None;
    }
    let extensions = kind.extensions_str();
    Some(
        if extensions.contains(&alias) {
            alias
        } else {
            *extensions.first()?
        }
        .to_owned(),
    )
}

#[cfg(target_os = "macos")]
fn extension(bytes: &[u8], alias: &str) -> Option<String> {
    use std::ffi::{CStr, CString, c_char, c_void};
    type Raw = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFAllocatorNull: Raw;
        fn CFDataCreateWithBytesNoCopy(
            allocator: Raw,
            bytes: *const u8,
            count: isize,
            free: Raw,
        ) -> Raw;
        fn CFRelease(value: Raw);
        fn CFStringGetCString(value: Raw, buffer: *mut c_char, max: isize, encoding: u32) -> u8;
        fn CFStringCreateWithCString(allocator: Raw, bytes: *const c_char, encoding: u32) -> Raw;
        fn CFEqual(a: Raw, b: Raw) -> u8;
    }
    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageSourceCreateWithData(data: Raw, options: Raw) -> Raw;
        fn CGImageSourceGetType(source: Raw) -> Raw;
        fn CGImageSourceGetCount(source: Raw) -> usize;
        fn CGImageSourceGetStatus(source: Raw) -> i32;
        fn CGImageSourceCreateImageAtIndex(source: Raw, index: usize, options: Raw) -> Raw;
        fn CGImageSourceGetStatusAtIndex(source: Raw, index: usize) -> i32;
    }
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        static kUTTagClassFilenameExtension: Raw;
        fn UTTypeCopyPreferredTagWithClass(uti: Raw, class: Raw) -> Raw;
        fn UTTypeCreatePreferredIdentifierForTag(class: Raw, value: Raw, conforming: Raw) -> Raw;
    }
    struct Owned(Raw);
    impl Owned {
        fn take(raw: Raw) -> Option<Self> {
            (!raw.is_null()).then_some(raw).map(Self)
        }
    }
    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) }
        }
    }
    // SAFETY: all Create/Copy objects are retained until the final ImageIO
    // query and dropped before leaving the borrow of the image bytes.
    unsafe {
        let null = std::ptr::null();
        let data = Owned::take(CFDataCreateWithBytesNoCopy(
            null,
            bytes.as_ptr(),
            bytes.len() as isize,
            kCFAllocatorNull,
        ))?;
        let source = Owned::take(CGImageSourceCreateWithData(data.0, null))?;
        let kind = CGImageSourceGetType(source.0);
        if kind.is_null()
            || CGImageSourceGetCount(source.0) == 0
            || CGImageSourceGetStatus(source.0) != 0
        {
            return None;
        }
        let _image = Owned::take(CGImageSourceCreateImageAtIndex(source.0, 0, null))?;
        if CGImageSourceGetStatusAtIndex(source.0, 0) != 0 {
            return None;
        }
        let class = kUTTagClassFilenameExtension;
        let ext = Owned::take(UTTypeCopyPreferredTagWithClass(kind, class))?;
        let mut buf = [0; 32];
        if CFStringGetCString(ext.0, buf.as_mut_ptr(), buf.len() as isize, UTF8) == 0 {
            return None;
        }
        let preferred = CStr::from_ptr(buf.as_ptr()).to_str().ok()?;
        if preferred == "png" && !bytes.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82") {
            return None;
        }
        if !alias.is_empty()
            && alias.len() <= 24
            && alias.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            let raw = CString::new(alias).ok()?;
            let tag = Owned::take(CFStringCreateWithCString(null, raw.as_ptr(), UTF8))?;
            if let Some(other) =
                Owned::take(UTTypeCreatePreferredIdentifierForTag(class, tag.0, null))
                && CFEqual(other.0, kind) != 0
            {
                return Some(alias.into());
            }
        }
        Some(preferred.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        images::publication::Render,
        library::new_record_id,
        pages::{Title, catalog::Payload},
    };
    use image::ImageEncoder;

    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[1, 2, 3, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }
    fn card(store: &Live, title: &str, bytes: &[u8]) -> Card {
        let id = new_record_id();
        let mut render =
            Render::import(id.clone(), title.into(), "1×1".into(), bytes, b"thumbnail");
        render.original = b"hidden original";
        render.markup = Some(b"sealed");
        let record = render.publish(store).unwrap().record;
        let mut payload = Payload::default();
        payload.body = record.body;
        payload.markup = Some(b"sealed".to_vec());
        Card {
            key: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
            id,
            kind: "capture".into(),
            title: Title::Image,
            subtitle: String::new(),
            favorite: false,
            version: record.version,
            picture: true,
            files: false,
            offline: false,
            video: false,
            day: String::new(),
            time: String::new(),
            thumbnail: None,
            payload,
        }
    }
    #[test]
    fn frozen_mask_and_exclusive_directory_survive_concurrent_names() {
        let root = std::env::temp_dir().join(new_record_id());
        let store = Live::open(&root, false, 1 << 27).unwrap();
        let folder = root.join("out");
        fs::create_dir(&folder).unwrap();
        let mut writer = Exporter::new(&folder, false, None).unwrap();
        let bytes = png();
        let mut first = card(&store, "海边.PNG", &bytes);
        fs::write(folder.join("海边.png"), b"keep").unwrap();
        assert_eq!(writer.write(&store, &first).unwrap(), "海边 (2).png");
        assert_eq!(fs::read(folder.join("海边 (2).png")).unwrap(), bytes);
        fs::write(folder.join("海边 (3).png"), b"another").unwrap();
        assert_eq!(writer.write(&store, &first).unwrap(), "海边 (4).png");
        assert_eq!(fs::read(folder.join("海边.png")).unwrap(), b"keep");
        assert_eq!(fs::read(folder.join("海边 (3).png")).unwrap(), b"another");
        first.payload.markup = None;
        assert_eq!(writer.write(&store, &first), Err(CHANGED));
        first.payload.markup = Some(b"sealed".to_vec());
        let other = card(&store, "../../另一个", &bytes);
        store
            .publish_record(false, |repo| repo.remove(std::slice::from_ref(&other.id)))
            .unwrap();
        assert_eq!(writer.write(&store, &other), Err(MISSING));
        let broken = card(&store, "truncated", &bytes[..32]);
        assert_eq!(writer.write(&store, &broken), Err(INVALID));
        assert_eq!(folder.read_dir().unwrap().count(), 4);
        #[cfg(unix)]
        {
            let expected = Some(writer.stamp);
            assert!(Exporter::new(&folder, true, expected).is_ok());
            fs::rename(&folder, root.join("moved")).unwrap();
            fs::create_dir(&folder).unwrap();
            assert!(matches!(
                Exporter::new(&folder, false, expected),
                Err(DIRECTORY)
            ));
            assert_eq!(writer.write(&store, &first), Err(DIRECTORY));
            assert_eq!(folder.read_dir().unwrap().count(), 0);
            assert!(Exporter::new(&root.join("missing"), false, None).is_err());
        }
        drop(writer);
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn names_preserve_unicode_boundaries_and_stay_in_selected_folder() {
        let bytes = png();
        let (base, ext) = filename("../海:边/雪\\\n.PNG", &bytes, "图片").unwrap();
        assert!(!base.contains(['/', '\\', ':', '\n']));
        assert_eq!(ext, "png");
        assert_eq!(filename(" .. ", &bytes, "Image").unwrap().0, "Image");
        let cluster = "👨‍👩‍👧‍👦";
        let name = filename(&cluster.repeat(100), &bytes, "Image").unwrap().0;
        assert!(name.len() <= 215 && name.graphemes(true).all(|c| c == cluster));
    }

    #[test]
    fn results_stay_in_the_selected_directory_and_never_replace_existing_names() {
        let root = std::env::temp_dir().join(new_record_id());
        let folder = root.join("out");
        fs::create_dir_all(&folder).unwrap();
        let mut writer = Exporter::new(&folder, true, None).unwrap();
        fs::write(folder.join("note.txt"), b"previous").unwrap();
        assert_eq!(
            writer.write_result("note.TXT", "txt", "文字\0".as_bytes()),
            Outcome::Confirmed
        );
        assert_eq!(fs::read(folder.join("note.txt")).unwrap(), b"previous");
        assert_eq!(
            fs::read(folder.join("note (2).txt")).unwrap(),
            "文字\0".as_bytes()
        );
        for ext in ["../txt", "/png", "exe", "mp4:other", ""] {
            assert_eq!(
                writer.write_result("result", ext, io::empty()),
                Outcome::Failed
            );
        }
        for ext in ["rtf", "html", "png", "mp4", "mov", "m4v"] {
            let bytes = vec![42; 128 * 1024 + 3];
            assert_eq!(
                writer.write_result("../unsafe", ext, bytes.as_slice()),
                Outcome::Confirmed
            );
            assert!(!root.join(format!("unsafe.{ext}")).exists());
            assert_eq!(
                fs::read(folder.join(format!("-unsafe.{ext}"))).unwrap(),
                bytes
            );
        }
        assert_eq!(folder.read_dir().unwrap().count(), 8);
        assert_eq!(stem("NUL.txt", "txt", "Result"), "_NUL");
        assert_eq!(stem("... ", "mp4", "Result"), "Result");
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    struct InterruptedExport(Option<Box<dyn FnOnce()>>);
    impl Read for InterruptedExport {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            if let Some(action) = self.0.take() {
                action();
            }
            Err(io::Error::other("read failed"))
        }
    }

    #[test]
    fn failed_stream_discards_only_the_file_created_by_this_writer() {
        let root = std::env::temp_dir().join(new_record_id());
        fs::create_dir(&root).unwrap();
        let mut writer = Exporter::new(&root, true, None).unwrap();
        let data = b"partial".as_slice().chain(InterruptedExport(None));
        assert_eq!(writer.write_result("answer", "txt", data), Outcome::Failed);
        assert!(!root.join("answer.txt").exists());
        #[cfg(unix)]
        {
            let target = root.join("renamed.mov");
            let replacement = target.clone();
            let data = b"partial"
                .as_slice()
                .chain(InterruptedExport(Some(Box::new(move || {
                    fs::remove_file(&replacement).unwrap();
                    fs::write(&replacement, b"other writer").unwrap();
                }))));
            assert_eq!(
                writer.write_result("renamed", "mov", data),
                Outcome::Unknown
            );
            assert_eq!(fs::read(target).unwrap(), b"other writer");
            assert_eq!(root.read_dir().unwrap().count(), 1);
        }
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn result_export_skips_symlinks_and_rejects_replaced_directories() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(new_record_id());
        let folder = root.join("out");
        fs::create_dir_all(&folder).unwrap();
        symlink(&folder, root.join("redirect")).unwrap();
        assert!(Exporter::new(&root.join("redirect"), true, None).is_err());
        let mut writer = Exporter::new(&folder, true, None).unwrap();
        let outside = root.join("outside");
        symlink(&outside, folder.join("file.txt")).unwrap();
        assert_eq!(
            writer.write_result("file", "txt", b"inside".as_slice()),
            Outcome::Confirmed
        );
        assert!(!outside.exists());
        assert_eq!(fs::read(folder.join("file (2).txt")).unwrap(), b"inside");
        fs::rename(&folder, root.join("moved")).unwrap();
        fs::create_dir(&folder).unwrap();
        assert_eq!(
            writer.write_result("file", "txt", io::empty()),
            Outcome::Failed
        );
        assert_eq!(folder.read_dir().unwrap().count(), 0);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }
}
