//! The foreground owns an activity lease. Workers only hold the exact frozen
//! card, the mounted store and the bytes needed for this operation.
use super::*;
use crate::BrowserEffect;
use crate::workspace::tasks::WriteSnapshot;
use andthen_storage::content::{freeze_file, open_reviewed};
use std::path::PathBuf;

/// A lease belongs to both the publishing task and its foreground receipt.
/// Losing the receiver cannot let a switch race an admitted transaction.
#[derive(Clone)]
pub struct Activity {
    _lease: Arc<()>,
}
impl Library {
    pub fn begin_transfer(&self) -> Activity {
        Activity {
            _lease: self.transfers.clone(),
        }
    }
}

impl Card {
    pub fn offline_issue(&self, en: bool) -> String {
        let numbers = self.payload.missing();
        if numbers.is_empty() {
            return if en {
                "Original offline. Check image volumes in Storage."
            } else {
                "原件离线，请在存储管理中检查图片卷。"
            }
            .into();
        }
        let volumes = numbers
            .iter()
            .map(|n| format!("#{n:03}"))
            .collect::<Vec<_>>()
            .join(if en { ", " } else { "、" });
        if en {
            format!("Original offline. Reconnect volume {volumes}")
        } else {
            format!("原件离线，请接回图片卷 {volumes}")
        }
    }
}

pub struct Work(Job, crate::content::Reader);
pub struct Ready {
    job: Job,
    output: Output,
}
#[derive(Default)]
pub struct Output {
    pub id: Uuid,
    pub version: i64,
    pub text: Option<String>,
    pub rich: Option<Vec<u8>>,
    pub files: Vec<String>,
    pub composite: Vec<u8>,
    pub base: Option<Vec<u8>>,
    pub markup: Option<Vec<u8>>,
    pub image: Option<String>,
    pub revision: Option<Vec<u8>>,
    pub original: Option<String>,
    pub title: Option<String>,
    pub app: Option<String>,
    pub log_copy: bool,
    pub history_event: Option<Uuid>,
    pub edit_existing: bool,
    pub selected_image: Option<crate::content::Selection>,
}

impl Output {
    pub fn generated(composite: Vec<u8>) -> Self {
        Self {
            composite,
            ..Default::default()
        }
    }
    /// Only publish the final pixels and a normalized seal. Editable marks,
    /// original pixels and labels never reach the pasteboard or its history.
    pub fn flattened(png: Vec<u8>, markup: Option<&[u8]>, width: u32, height: u32) -> Option<Self> {
        let mut output = Self::generated(png);
        if let Some(bytes) = markup {
            let sealed = crate::markup::flattened(bytes, width, height)?;
            output.markup = (!sealed.is_empty()).then_some(sealed);
        }
        Some(output)
    }
    pub fn rich_formats(&self) -> Option<plist::Dictionary> {
        plist::Value::from_reader(std::io::Cursor::new(self.rich.as_deref()?))
            .ok()?
            .into_dictionary()
    }
}

impl Work {
    pub fn plan(id: Uuid, effect: &BrowserEffect) -> Option<Self> {
        let want = match effect {
            BrowserEffect::Copy => Want::Copy,
            BrowserEffect::Edit => Want::Edit,
            BrowserEffect::Export => Want::Export,
            BrowserEffect::Qr => Want::Qr,
            _ => return None,
        };
        let job = Job::prepare(
            DesktopWorkspace::library()?.as_ref(),
            DesktopWorkspace::store()?,
            id,
            want,
        )?;
        if want == Want::Copy && job.card.kind == "clipboard" {
            return None;
        }
        if !job.card.picture && !(want == Want::Copy && job.card.files) {
            return None;
        }
        Some(Self(
            job,
            DesktopWorkspace::application()?.tasks.reader().ok()?,
        ))
    }

    /// Decode only in the editable branch, before rechecking the card on
    /// the UI thread. Never substitute the composite for a missing original.
    pub fn prepare_editor<T>(
        self,
        en: bool,
        decode: impl FnOnce(&[u8], Option<&[u8]>) -> Option<T>,
    ) -> Result<(Ready, T), String> {
        if self.0.want != Want::Edit {
            return Err(issue(STALE, en));
        }
        let ready = self.load(en, |_, _| None, |_| None)?;
        let base = ready
            .output
            .base
            .as_deref()
            .unwrap_or(&ready.output.composite);
        let image = decode(base, ready.output.markup.as_deref()).ok_or_else(|| {
            if en {
                "Could not open the editable image."
            } else {
                "无法打开可编辑原图。"
            }
            .to_string()
        })?;
        Ok((ready, image))
    }

    pub fn load(
        self,
        en: bool,
        flatten: impl FnOnce(&[u8], &[u8]) -> Option<Vec<u8>>,
        png: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<Ready, String> {
        let job = self.0;
        let input = job.selection(&self.1).map_err(|code| issue(code, en))?;
        let mut output = job.output(&input).map_err(|code| {
            if code == STALE {
                return issue(code, en);
            }
            if job.card.offline || code == MISSING {
                return job.card.offline_issue(en);
            }
            if en {
                "Could not read this item."
            } else {
                "无法读取该条目。"
            }
            .into()
        })?;
        output.selected_image = Some(input);
        let invalid = || {
            if en {
                "Could not process this image."
            } else {
                "无法处理这张图片。"
            }
        };
        if matches!(job.want, Want::Qr | Want::Copy)
            && let Some(marks) = output.markup.take()
            && !marks.is_empty()
        {
            let sealed = flatten(&output.composite, &marks).ok_or_else(invalid)?;
            if job.want == Want::Qr {
                output.revision = Some(marks);
            }
            output.markup = (!sealed.is_empty()).then_some(sealed);
        }
        if job.want == Want::Export
            || (job.want == Want::Copy
                && job.card.picture
                && !output.composite.starts_with(b"\x89PNG\r\n\x1a\n"))
        {
            output.composite = png(&output.composite).ok_or_else(invalid)?;
        }
        if matches!(job.want, Want::Qr | Want::Export) {
            // Decoding or converting a large image can outlive its source.
            let item = job.load().map_err(|code| issue(code, en))?;
            job.check(&item).map_err(|_| issue(STALE, en))?;
        }
        Ok(Ready { job, output })
    }
}

impl Ready {
    /// Keep the prepared composite through the write. The shared clipboard
    /// journal owns recovery and never needs to reload a card or its pixels.
    pub async fn copy(
        mut self,
        en: bool,
        write: impl FnOnce(&Output) -> crate::input::output::Write,
    ) -> Result<crate::input::output::Receipt, String> {
        let stale = || issue(STALE, en);
        let app = DesktopWorkspace::application().ok_or_else(stale)?;
        if self.job.want != Want::Copy {
            return Err(stale());
        }
        let input = self.output.selected_image.take().ok_or_else(stale)?;
        let history = app.tasks.history_access();
        let transfer = app
            .tasks
            .prepare_copy(input)
            .await
            .map_err(|e| e.message(en))?;
        let (receipt, report) = transfer
            .dispatch(|_, material| {
                let receipt = if self.job.card.files {
                    app.copy_file_card(history, material, &self.output, write)
                } else {
                    app.copy_library(self.output, write)
                };
                let outcome = receipt.outcome();
                (receipt, outcome)
            })
            .map_err(|e| e.message(en))?;
        report.settle_background();
        Ok(receipt)
    }

    pub fn files(&self) -> &[String] {
        &self.output.files
    }
    pub fn composite(&self) -> &[u8] {
        &self.output.composite
    }
    pub fn finish(self, en: bool) -> Result<Output, String> {
        let current = DesktopWorkspace::application().is_some_and(|app| {
            app.store()
                .is_some_and(|live| Arc::ptr_eq(&live, &self.job.store))
                && self.job.is_current(&app.library, false)
        });
        if !current {
            return Err(issue(STALE, en));
        }
        Ok(self.output)
    }
}

impl Job {
    pub(super) fn output(&self, input: &crate::content::Selection) -> Result<Output, i32> {
        if !matches!(self.want, Want::Copy | Want::Qr | Want::Edit | Want::Export) {
            return Err(STALE);
        }
        let selected = input.single().ok_or(STALE)?;
        let mut out = Output {
            id: Uuid::from_bytes(self.card.key),
            version: self.card.version,
            history_event: selected.event(),
            log_copy: self.want == Want::Copy && self.card.kind == "clipboard",
            ..Default::default()
        };
        if self.want == Want::Copy
            && let Some(files) = selected.files()
        {
            out.files = files
                .iter()
                .map(|f| f.path.to_str().map(str::to_owned).ok_or(INVALID))
                .collect::<Result<_, _>>()?;
            return Ok(out);
        }
        let digest = &selected.asset().ok_or(STALE)?.digest;
        out.composite = self.bytes(digest)?;
        if self.want != Want::Export {
            out.markup = self.image_markup(digest)?;
        }
        match self.want {
            Want::Qr => out.image = Some(digest.clone()),
            Want::Edit => {
                let item = self.load()?;
                let original = item.original.as_ref().unwrap_or(digest);
                if original != digest {
                    out.base = Some(self.bytes(original)?);
                }
                // Editing binds the displayed revision and its local original.
                self.check(&item)?;
                out.app = item.source;
                out.edit_existing = self.card.kind == "capture";
                if out.edit_existing {
                    out.original = Some(original.clone());
                    out.image = Some(digest.clone());
                } else {
                    out.id = Uuid::new_v4();
                }
            }
            Want::Export if self.card.kind == "capture" => out.title = Some(self.load()?.title),
            _ => {}
        }
        Ok(out)
    }
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub thumbnail: Vec<u8>,
}

pub struct Imported {
    pub id: Uuid,
    pub version: i64,
    pub digest: String,
}

/// Only one file dialog may be outstanding for a library view. A close
/// retires the weak slot; a late drop cannot release a reopened view's lease.
pub struct Picker(());
impl Library {
    pub fn reserve_import_picker(&self) -> Option<std::rc::Rc<Picker>> {
        let mut active = self.import_picker.borrow_mut();
        if active.upgrade().is_some() {
            return None;
        }
        let lease = std::rc::Rc::new(Picker(()));
        *active = std::rc::Rc::downgrade(&lease);
        Some(lease)
    }
}

pub struct Import {
    access: WriteSnapshot,
    store: Arc<Live>,
    en: bool,
    epoch: u64,
    selection: andthen_core::browse::navigation::Selection,
    pub first: Option<Uuid>,
    completed: usize,
    failures: Vec<String>,
    _guard: Activity,
}
impl Import {
    pub fn begin(en: bool) -> Option<Self> {
        let library = DesktopWorkspace::library()?;
        let app = DesktopWorkspace::application()?;
        app.tasks.check_open().ok()?;
        let access = app.tasks.history_access();
        if !access.valid() {
            return None;
        }
        Some(Self {
            access,
            store: DesktopWorkspace::store()?,
            en,
            epoch: library.navigation_epoch(),
            selection: library.selection(),
            first: None,
            completed: 0,
            failures: vec![],
            _guard: library.begin_transfer(),
        })
    }
    pub fn current(&self) -> bool {
        DesktopWorkspace::store().is_some_and(|s| Arc::ptr_eq(&self.store, &s))
    }
    pub fn prepare(&self, path: PathBuf) -> File {
        File {
            file: freeze_file(path),
            access: self.access.clone(),
            en: self.en,
            store: self.store.clone(),
        }
    }
    pub fn accept(&mut self, result: Result<Imported, String>) -> Option<Imported> {
        match result {
            Ok(item) => {
                self.completed += 1;
                self.first.get_or_insert(item.id);
                Some(item)
            }
            Err(reason) => {
                self.failures.push(reason);
                None
            }
        }
    }
    pub fn finish(self) -> Option<(Option<Uuid>, bool, String)> {
        if !self.current() {
            return None;
        }
        let lib = DesktopWorkspace::library()?;
        let first = self
            .first
            .filter(|_| lib.navigation_epoch() == self.epoch && lib.selection() == self.selection);
        let ok = self.completed;
        let bad = self.failures.len();
        let message = if bad == 0 {
            if self.en {
                format!("Imported {ok} image(s).")
            } else {
                format!("已导入 {ok} 张图片")
            }
        } else {
            let errors = self.failures.join("\n");
            if self.en {
                format!("Imported {ok}, {bad} failed.\n{errors}")
            } else {
                format!("已导入 {ok} 张，{bad} 张未能导入。\n{errors}")
            }
        };
        if first.is_none() && ok > 0 {
            lib.notify_commit();
        }
        Some((first, bad == 0, message))
    }
}

pub struct File {
    store: Arc<Live>,
    file: andthen_core::content::FileRef,
    access: WriteSnapshot,
    en: bool,
}
impl File {
    /// The platform only inspects bytes, keeping the original profile,
    /// orientation and compressed data exactly as they were read.
    pub fn publish(self, inspect: impl FnOnce(&[u8]) -> Option<Image>) -> Result<Imported, String> {
        self.publish_as(isize::MAX as u64, |bytes| Some((inspect(&bytes)?, bytes)))
    }

    pub fn publish_png(self) -> Result<Imported, String> {
        self.publish_as(64 * 1024 * 1024, |bytes| crate::local::import_png(&bytes))
    }

    fn publish_as(
        self,
        limit: u64,
        inspect: impl FnOnce(Vec<u8>) -> Option<(Image, Vec<u8>)>,
    ) -> Result<Imported, String> {
        use crate::images::publication::Render;
        let title = self
            .file
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let fail = |zh: &str, en: &str| format!("{title} · {}", if self.en { en } else { zh });
        if !self.access.valid() {
            return Err(fail("写入授权已失效", "Write permission expired"));
        }
        let bytes = self
            .read(limit)
            .map_err(|_| fail("文件无法读取", "Cannot read this file"))?;
        let (img, bytes) =
            inspect(bytes).ok_or_else(|| fail("图片格式无效", "Unsupported or invalid image"))?;
        if !(1..=32768).contains(&img.width)
            || !(1..=32768).contains(&img.height)
            || u64::from(img.width) * u64::from(img.height) > 96_000_000
        {
            return Err(fail("图片尺寸过大", "Image too large"));
        }
        if img.thumbnail.is_empty() {
            return Err(fail("无法生成缩略图", "Could not create a thumbnail"));
        }
        let id = Uuid::new_v4();
        let mut render = Render::import(
            id.to_string().to_ascii_uppercase(),
            title.to_string(),
            format!("{} × {} px", img.width, img.height),
            &bytes,
            &img.thumbnail,
        );
        render.details.source = Some(
            if self.en {
                "Image Import"
            } else {
                "图片导入"
            }
            .into(),
        );
        let item = render
            .publish_authorized(&self.store, None, None, || {
                self.access.valid() && open_reviewed(&self.file).is_ok()
            })
            .map_err(|_| {
                fail(
                    "无法保存，请检查资料库和图片卷",
                    "Unable to save. Check the library and image volume.",
                )
            })?
            .record;
        Ok(Imported {
            id,
            version: item.version,
            digest: item.digest,
        })
    }
}
impl File {
    fn read(&self, limit: u64) -> Result<Vec<u8>, ()> {
        use std::io::Read;
        let mut file = open_reviewed(&self.file).map_err(|_| ())?;
        let meta = file.metadata().map_err(|_| ())?;
        let size = meta.len();
        if !meta.is_file() || size == 0 || size > limit {
            return Err(());
        }
        let mut data = Vec::new();
        data.try_reserve_exact(size as usize).map_err(|_| ())?;
        file.by_ref()
            .take(size)
            .read_to_end(&mut data)
            .map_err(|_| ())?;
        let after = file.metadata().map_err(|_| ())?;
        if !self.access.valid()
            || open_reviewed(&self.file).is_err()
            || data.len() as u64 != size
            || after.len() != size
            || after.modified().ok() != meta.modified().ok()
        {
            return Err(());
        }
        Ok(data)
    }
}

#[cfg(test)]
#[test]
fn import_rejects_replaced_objects_and_expired_write_permissions() {
    use std::fs;
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    let live = Live::open(&root, false, 1 << 28).unwrap();
    let _ui = DesktopWorkspace::isolated(live.clone());
    let batch = Import::begin(false).unwrap();
    let file = root.join("picked.png");
    let original = root.join("original");
    fs::write(&file, b"picked").unwrap();
    let job = batch.prepare(file.clone());
    fs::rename(&file, &original).unwrap();
    fs::write(&file, b"other").unwrap();
    assert!(job.publish(|_| panic!("read replacement")).is_err());
    fs::remove_file(&file).unwrap();
    fs::rename(&original, &file).unwrap();
    let job = batch.prepare(file.clone());
    fs::rename(&file, &original).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(job.publish(|_| panic!("read directory")).is_err());
    fs::remove_dir(&file).unwrap();
    fs::rename(&original, &file).unwrap();
    #[cfg(unix)]
    {
        let job = batch.prepare(file.clone());
        fs::rename(&file, &original).unwrap();
        std::os::unix::fs::symlink(&original, &file).unwrap();
        assert!(job.publish(|_| panic!("followed link")).is_err());
        fs::remove_file(&file).unwrap();
        fs::rename(&original, &file).unwrap();
    }
    let app = DesktopWorkspace::application().unwrap();
    let result = batch.prepare(file.clone()).publish(|bytes| {
        assert_eq!(bytes, b"picked");
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        Some(Image {
            width: 1,
            height: 1,
            thumbnail: vec![9],
        })
    });
    assert!(result.is_err());
    assert!(
        batch
            .prepare(file)
            .publish(|_| panic!("old batch"))
            .is_err()
    );
    assert_eq!(
        app.tasks
            .reader()
            .unwrap()
            .search(&Default::default(), 10, 0)
            .unwrap()
            .total,
        0
    );
    drop((batch, app, _ui, live));
    fs::remove_dir_all(root).unwrap();
}
