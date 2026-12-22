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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Copy,
    Edit,
    Export,
    Scan,
}

pub struct Work(Job, Option<crate::content::Reader>);
pub struct Ready {
    job: Job,
    output: Output,
    copy_input: Option<crate::content::Selection>,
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
    pub(crate) protected_key: Option<String>,
}

impl Output {
    pub fn generated(composite: Vec<u8>) -> Self {
        Self {
            composite,
            ..Default::default()
        }
    }
    fn protect(&mut self) -> Result<(), i32> {
        if self.markup.is_some() {
            self.protected_key = Some(andthen_storage::clipboard::index::match_key(
                "",
                Some(&self.composite),
                None,
            )?);
        }
        Ok(())
    }
    /// Only publish the final pixels and a normalized seal. Editable marks,
    /// original pixels and labels never reach the pasteboard or its history.
    pub fn captured(picture: crate::markup::portable::Picture) -> Option<Self> {
        Self::flattened(
            picture.png,
            picture.markup.as_deref(),
            picture.width,
            picture.height,
        )
    }
    pub fn flattened(png: Vec<u8>, markup: Option<&[u8]>, width: u32, height: u32) -> Option<Self> {
        let mut output = Self::generated(png);
        if let Some(bytes) = markup {
            let sealed = crate::markup::flattened(bytes, width, height)?;
            output.markup = (!sealed.is_empty()).then_some(sealed);
            output.protect().ok()?;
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
        let allowed = job.card.picture
            || (want == Want::Copy
                && (job.card.files
                    || job
                        .event
                        .as_ref()
                        .is_some_and(|e| e.format.as_deref() != Some("纯文本"))));
        let reader = if job.card.picture || (want == Want::Copy && job.card.files) {
            Some(DesktopWorkspace::application()?.tasks.reader().ok()?)
        } else {
            None
        };
        allowed.then_some(Self(job, reader))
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
        let mut output = job.output().map_err(|code| {
            if code == STALE {
                return issue(code, en);
            }
            if job.card.offline || code == MISSING {
                return job.card.offline_issue(en);
            }
            if code == -1902 {
                return if en {
                    "Original format unavailable."
                } else {
                    "原格式不可用，请尝试复制纯文本。"
                }
                .into();
            }
            if en {
                "Could not read this item."
            } else {
                "无法读取该条目。"
            }
            .into()
        })?;
        let mut copy_input = None;
        if let Some(reader) = self.1 {
            let reference = crate::content::ContentRef::new(
                Uuid::from_bytes(job.card.key),
                job.card.version as u64,
            )
            .map_err(|_| issue(STALE, en))?;
            let event = job.event.as_ref().map(|e| e.id);
            let selection = if job.card.kind == "clipboard" {
                reader.history(reference, event)
            } else {
                reader.select(reference, event, None)
            }
            .map_err(|_| issue(STALE, en))?;
            if job.want == Want::Copy {
                if job.card.files {
                    output.text = None;
                }
                copy_input = Some(selection);
            } else {
                output.selected_image = Some(selection);
            }
        }
        let invalid = || {
            if en {
                "Could not process this image."
            } else {
                "无法处理这张图片。"
            }
        };
        if matches!(job.want, Want::Copy | Want::Qr)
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
        if job.want == Want::Copy {
            output.protect().map_err(|_| invalid())?;
        }
        if job.card.picture {
            // Decoding or converting a large image can outlive its source.
            let item = job.load().map_err(|code| issue(code, en))?;
            job.check(&item, false).map_err(|_| issue(STALE, en))?;
        }
        Ok(Ready {
            job,
            output,
            copy_input,
        })
    }
}

impl Ready {
    /// A card owns the codec output, never the right to dispatch it. Reserve
    /// the exact stored revision before calling the native clipboard writer.
    pub async fn copy(
        self,
        en: bool,
        write: impl FnOnce(&Output) -> crate::input::output::Write,
    ) -> Result<crate::input::output::Receipt, String> {
        use crate::{
            operations::Builtin, operations::Capabilities, operations::OperationId, workspace::jobs,
        };
        let stale = || issue(STALE, en);
        let app = DesktopWorkspace::application().ok_or_else(stale)?;
        let current = || {
            DesktopWorkspace::application().is_some_and(|now| std::rc::Rc::ptr_eq(&app, &now))
                && app
                    .store()
                    .is_some_and(|store| Arc::ptr_eq(&store, &self.job.store))
                && self.job.is_current(&app.library, false)
        };
        if self.job.want != Want::Copy || !current() {
            return Err(stale());
        }
        let input = self.copy_input.as_ref().ok_or_else(stale)?;
        let history = app.tasks.history_access();
        let caps = Capabilities {
            clipboard_write: true,
            ..Default::default()
        };
        let choice = app
            .tasks
            .available(input, &caps)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Builtin(Builtin::Copy))
            .ok_or_else(stale)?;
        let batch = app
            .tasks
            .begin_delivery(Uuid::new_v4(), &choice, input.clone(), &caps)
            .map_err(|e| e.message(en))?;
        app.tasks.release(batch.id());
        let transfer = jobs::runtime()
            .ok_or_else(stale)?
            .spawn_blocking(move || batch.prepare(0))
            .await
            .map_err(|_| stale())?
            .map_err(|e| e.message(en))?;
        if !current() {
            transfer.abandon().settle_background();
            return Err(stale());
        }
        let (receipt, report) = transfer
            .dispatch(|_, material| {
                let same = if self.job.card.kind == "clipboard" {
                    material.member() == Some(0)
                        && self.output.history_event.is_some()
                        && material.event() == self.output.history_event
                } else {
                    material.reference().id() == self.output.id
                        && material.reference().version() == Some(self.output.version as u64)
                        && material.event() == self.job.event.as_ref().map(|e| e.id)
                };
                let receipt = if same {
                    if self.job.card.files {
                        app.copy_file_card(history, material, &self.output, write)
                    } else {
                        app.copy_library(self.output, write)
                    }
                } else {
                    crate::input::output::Receipt::Failed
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
    pub fn finish(self, en: bool) -> Result<(Intent, Output), String> {
        let current = DesktopWorkspace::application().is_some_and(|app| {
            app.store()
                .is_some_and(|live| Arc::ptr_eq(&live, &self.job.store))
                && self.job.is_current(&app.library, false)
        });
        if !current {
            return Err(issue(STALE, en));
        }
        let intent = match self.job.want {
            Want::Edit => Intent::Edit,
            Want::Qr => Intent::Scan,
            Want::Copy => Intent::Copy,
            Want::Export => Intent::Export,
            _ => return Err(issue(STALE, en)),
        };
        Ok((intent, self.output))
    }
}

impl Job {
    pub(super) fn output(&self) -> Result<Output, i32> {
        if !matches!(
            self.want,
            Want::Copy | Want::Plain | Want::Qr | Want::Edit | Want::Export
        ) {
            return Err(STALE);
        }
        let item = self.load()?;
        let copying = matches!(self.want, Want::Copy | Want::Plain);
        let payload = self.check(&item, self.want == Want::Copy && item.image.is_none())?;
        let mut out = Output {
            id: Uuid::from_bytes(self.card.key),
            version: self.card.version,
            log_copy: copying && self.card.kind == "clipboard",
            history_event: self.event.as_ref().map(|e| e.id),
            rich: payload,
            ..Default::default()
        };
        if let Some(digest) = item.image.as_deref() {
            let original = item.original.as_deref().unwrap_or(digest);
            out.composite = self.bytes(digest)?;
            if self.want == Want::Edit && original != digest {
                out.base = Some(self.bytes(original)?);
            }
            self.check(&item, false)?;
            if self.want == Want::Export {
                out.title = (self.card.kind == "capture").then_some(item.title);
            } else {
                out.markup = self.image_markup(digest)?;
                if self.want == Want::Edit {
                    out.app = item.source;
                    out.edit_existing = self.card.kind == "capture";
                    if out.edit_existing {
                        out.original = Some(original.to_owned());
                        out.image = item.image;
                    } else {
                        out.id = Uuid::new_v4();
                    }
                } else if self.want == Want::Qr {
                    out.image = item.image;
                }
            }
        } else if copying {
            out.text = Some(self.note.as_deref().map(str::to_owned).unwrap_or(item.text));
            out.files = item.paths;
        } else {
            return Err(STALE);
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
