//! The native clipboard is a set of positions, not a digest lookup. One
//! position can expose several formats. A file list also has inner positions.
use super::{Application, ClipboardWrite, CopyIntent, Write};
use crate::{
    input::monitor::{Monitor, NativeSnapshot},
    platform::{ClipboardContent, ContentKind, ReadError, Sequence},
    workspace::DesktopWorkspace,
};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    Mac,
    Windows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Plain,
    Rtf,
    Html,
    Png,
    Tiff,
    Jpeg,
    Heic,
    Bitmap,
    BitmapV5,
    ItemIndex,
    FileUrl,
    DropFiles,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub material: usize,
    pub file: Option<usize>,
    pub item: usize,
    pub format: Format,
    pub offset: Option<usize>,
}

/// Device observation captured before decoding. Never derive these facts
/// from a converted snapshot or the formats the writer would have used.
pub struct NativeRead {
    pub material: NativeSnapshot,
    pub positions: Vec<Position>,
}

/// The QR composer still owns its edit revision. A pin owns an independent
/// first-frame receipt, even if the triggering window has gone away.
pub enum ClipboardItem {
    Qr(crate::content::Selection),
    Pin(crate::workspace::tasks::Subscription),
}

impl NativeRead {
    pub(crate) fn verified(
        self,
        app: &Application,
        generation: i64,
    ) -> Result<NativeSnapshot, i32> {
        let items = match &self.material {
            NativeSnapshot::Group(group) => group.as_slice(),
            one => std::slice::from_ref(one),
        };
        app.verify_clipboard_read(generation, &self.positions, items)?;
        Ok(self.material)
    }
}

impl Layout {
    pub(crate) fn supports(self, input: &andthen_core::content::Selection) -> bool {
        use andthen_core::content::Representation::*;
        let windows = self == Self::Windows;
        let items = input.items();
        (1..=if windows { 1 } else { 512 }).contains(&items.len())
            && items.iter().all(|item| match item.representation() {
                RichText if windows && item.restriction() == Some(RichText) => false,
                PlainText | FilePaths | OcrText | RichText => item
                    .text()
                    .is_some_and(|text| !text.is_empty() && !(windows && text.contains('\0'))),
                RenderedImage => true,
                Files | Video => {
                    items.len() == 1
                        && item.files().is_some_and(|files| {
                            (1..=512).contains(&files.len())
                                && files.iter().all(|f| {
                                    f.path.to_str().is_some_and(|path| {
                                        !path.is_empty() && !path.contains('\0')
                                    })
                                })
                        })
                }
                _ => false,
            })
    }

    /// Derive the required native positions *before* requesting ownership.
    /// The standard Win32 formats describe one material, including HDROP.
    pub fn positions(self, items: &[NativeSnapshot]) -> Option<Vec<Position>> {
        if items.is_empty() || items.len() > 512 || (self == Self::Windows && items.len() != 1) {
            return None;
        }
        let mut positions = Vec::new();
        for (material, value) in items.iter().enumerate() {
            let mut add = |format, item, file, offset| {
                positions.push(Position {
                    material,
                    file,
                    item,
                    format,
                    offset,
                })
            };
            match value {
                NativeSnapshot::Text { text, rtf, html } => {
                    if text.is_empty()
                        || (self == Self::Windows
                            && (text.contains('\0') || rtf.is_some() || html.is_some()))
                    {
                        return None;
                    }
                    add(Format::Plain, material, None, None);
                    if rtf.is_some() {
                        add(Format::Rtf, material, None, None);
                    }
                    if html.is_some() {
                        add(Format::Html, material, None, None);
                    }
                }
                NativeSnapshot::Image { data, .. } => {
                    if data.is_empty() {
                        return None;
                    }
                    add(Format::Png, material, None, None);
                    if self == Self::Windows {
                        add(Format::Bitmap, material, None, None);
                    } else if items.len() > 1 {
                        add(Format::ItemIndex, material, None, Some(material));
                    }
                }
                NativeSnapshot::Files { paths, .. } => {
                    // Consecutive URL groups have no native group boundary.
                    if items.len() != 1 || !(1..=512).contains(&paths.len()) {
                        return None;
                    }
                    for (i, path) in paths.iter().enumerate() {
                        if path.is_empty() || path.contains('\0') {
                            return None;
                        }
                        match self {
                            Self::Mac => add(Format::FileUrl, i, Some(i), None),
                            Self::Windows => add(Format::DropFiles, 0, Some(i), Some(i)),
                        }
                    }
                }
                NativeSnapshot::Group(_) => return None,
            }
        }
        Some(positions)
    }
}

pub enum NativeWrite {
    Failed,
    Unsupported,
    Cleared(i64),
    Written {
        generation: i64,
        application: Option<String>,
        positions: Vec<Position>,
    },
}

impl NativeWrite {
    pub fn settle(self, expected: &[Position]) -> Write {
        match self {
            Self::Failed => Write::Failed,
            Self::Unsupported => Write::Unsupported,
            Self::Cleared(generation) => Write::Cleared(generation),
            Self::Written {
                generation,
                application,
                positions,
            } => {
                if !expected.is_empty() && expected == positions && generation >= 0 {
                    Write::Published {
                        generation,
                        application,
                    }
                } else {
                    Write::Unknown(generation)
                }
            }
        }
    }
}

pub trait ClipboardDevice {
    fn sequence(&self) -> Option<Sequence>;
    fn layout(&self) -> Layout;
    fn write(&self, items: &[NativeSnapshot], intent: CopyIntent) -> NativeWrite;
}

// A file list contributes one native position per path. Other materials
// may expose several formats, in the order reported by the device.
fn complete(items: &[NativeSnapshot], mut positions: &[Position]) -> bool {
    if !(1..=512).contains(&items.len()) {
        return false;
    }
    for (index, item) in items.iter().enumerate() {
        let count = positions.iter().take_while(|p| p.material == index).count();
        if count == 0 {
            return false;
        }
        let (group, rest) = positions.split_at(count);
        positions = rest;
        if let NativeSnapshot::Files { paths, .. } = item {
            if items.len() != 1
                || paths.len() != count
                || count > 512
                || !group.iter().enumerate().all(|(i, p)| {
                    p.file == Some(i)
                        && p.format == group[0].format
                        && match p.format {
                            Format::FileUrl => p.item == i && p.offset.is_none(),
                            Format::DropFiles => p.item == 0 && p.offset == Some(i),
                            _ => false,
                        }
                })
            {
                return false;
            }
            continue;
        }
        if group.iter().any(|p| {
            p.item != index
                || p.file.is_some()
                || p.offset != (p.format == Format::ItemIndex).then_some(index)
        }) {
            return false;
        }
        let mut formats = group.iter().map(|p| p.format).peekable();
        match item {
            NativeSnapshot::Text { text, rtf, html } => {
                formats.next_if_eq(&Format::Plain);
                if text.is_empty()
                    || formats.next_if_eq(&Format::Rtf).is_some() != rtf.is_some()
                    || formats.next_if_eq(&Format::Html).is_some() != html.is_some()
                {
                    return false;
                }
            }
            NativeSnapshot::Image { data, .. } if !data.is_empty() => match formats.next() {
                Some(Format::Png) if items.len() == 1 => {
                    formats.next_if_eq(&Format::Bitmap);
                }
                Some(Format::Png | Format::Tiff | Format::Jpeg | Format::Heic) => {
                    formats.next_if_eq(&Format::ItemIndex);
                }
                Some(Format::Bitmap | Format::BitmapV5) if items.len() == 1 => (),
                _ => return false,
            },
            _ => return false,
        }
        if formats.next().is_some() {
            return false;
        }
    }
    positions.is_empty()
}

pub(in crate::input) struct Writing<'a> {
    writing: &'a Cell<bool>,
    _pending: Option<crate::input::archive::order::Reservation>,
}
impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.writing.set(false);
    }
}

impl Monitor {
    pub(in crate::input) fn writing(&self) -> Option<Writing<'_>> {
        let hold = if self.allowed(None) {
            Some(self.orders.reserve().ok()?)
        } else {
            None
        };
        if self.writing.replace(true) {
            return None;
        }
        Some(Writing {
            writing: &self.writing,
            _pending: hold,
        })
    }
    /// Only native positions survive a write. An empty receipt records an
    /// incomplete publication until the next observed clipboard generation.
    pub(in crate::input) fn published(&self, generation: i64, positions: Vec<Position>) {
        self.own_write(generation);
        if self.state.get().observed() == generation {
            self.receipt.replace(Some((generation, positions)));
        }
    }

    pub(in crate::input) fn published_image(&self, generation: i64) {
        let positions = std::iter::once(Format::Png)
            .chain(cfg!(windows).then_some(Format::Bitmap))
            .map(|format| Position {
                material: 0,
                file: None,
                item: 0,
                format,
                offset: None,
            })
            .collect();
        self.published(generation, positions);
    }

    fn accepts_read(&self, generation: i64, matches: impl FnOnce(&[Position]) -> bool) -> bool {
        if self.writing.get() {
            return false;
        }
        let receipt = self.receipt.borrow();
        match receipt.as_ref() {
            Some((g, positions)) if *g == generation || *g < 0 => {
                !positions.is_empty() && matches(positions)
            }
            _ => true,
        }
    }
}

impl Application {
    fn check_plain_read(&self, expected: Sequence) -> Result<(), ReadError> {
        let generation = i64::try_from(expected.0).map_err(|_| ReadError::Changed)?;
        let monitor = self.clipboard(generation);
        if monitor.writing.get()
            || !DesktopWorkspace::application()
                .is_some_and(|owner| std::ptr::eq(self, owner.as_ref()))
            || self.tasks.check_open().is_err()
        {
            return Err(ReadError::Changed);
        }
        if !monitor.accepts_read(generation, |positions| {
            positions
                .iter()
                .all(|p| p.material == 0 && p.item == 0 && p.file.is_none())
                && positions.iter().any(|p| p.format == Format::Plain)
        }) {
            return Err(ReadError::Unsupported);
        }
        Ok(())
    }

    pub fn ai_clipboard(
        &self,
        source: &impl crate::platform::ClipboardSource,
    ) -> Option<crate::ai::delivery::Clipboard> {
        let expected = source.sequence().ok()?;
        self.check_plain_read(expected).ok()?;
        let ClipboardContent::Text(text) = source.read(expected, ContentKind::PlainText).ok()?
        else {
            return None;
        };
        if source.sequence().ok()? != expected {
            return None;
        }
        self.check_plain_read(expected).ok()?;
        Some(crate::ai::delivery::Clipboard {
            text: Some(text),
            app: None,
        })
    }

    pub async fn qr_clipboard(
        &self,
        expected: Sequence,
        read: impl Future<Output = Result<ClipboardContent, ReadError>>,
        sequence: impl Fn() -> Result<Sequence, ReadError>,
    ) -> Result<crate::content::Selection, ReadError> {
        self.check_plain_read(expected)?;
        let ClipboardContent::Text(text) = read.await? else {
            return Err(ReadError::Unsupported);
        };
        if sequence()? != expected {
            return Err(ReadError::Changed);
        }
        self.check_plain_read(expected)?;
        let input = self
            .preview_verified(NativeSnapshot::plain(text))
            .await
            .map_err(|_| ReadError::Unsupported)?;
        if sequence()? != expected {
            return Err(ReadError::Changed);
        }
        self.check_plain_read(expected)?;
        Ok(input)
    }

    /// Accept exactly the positions returned by one synchronous authorized read.
    /// The caller has already checked the native sequence on both sides.
    pub(crate) fn verify_clipboard_read(
        &self,
        generation: i64,
        positions: &[Position],
        items: &[NativeSnapshot],
    ) -> Result<(), i32> {
        if generation < 0
            || !DesktopWorkspace::application()
                .is_some_and(|owner| std::ptr::eq(self, owner.as_ref()))
            || self.tasks.check_open().is_err()
            || !complete(items, positions)
            || !self
                .clipboard(generation)
                .accepts_read(generation, |expected| expected == positions)
        {
            return Err(-602);
        }
        Ok(())
    }

    /// Both QR-or-pin shortcuts carry the sequence sampled at the gesture.
    /// The device's asynchronous read and the subsequent decode can each be
    /// overtaken by a newer copy or a workspace switch.
    pub async fn open_clipboard_item(
        &self,
        expected: Sequence,
        read: impl Future<Output = Result<NativeRead, ReadError>>,
        sequence: impl Fn() -> Result<Sequence, ReadError>,
    ) -> Result<ClipboardItem, ReadError> {
        let input = self
            .clipboard_preview(read.await?, expected, sequence()?)
            .await?;
        if !DesktopWorkspace::application().is_some_and(|app| std::ptr::eq(self, app.as_ref()))
            || sequence()? != expected
        {
            return Err(ReadError::Changed);
        }
        let one = input.single().ok_or(ReadError::Unsupported)?;
        if one.text().is_some() {
            return Ok(ClipboardItem::Qr(input));
        }
        self.pin_selection(input)
            .map(ClipboardItem::Pin)
            .map_err(|_| ReadError::Unsupported)
    }

    /// Explicit preview and hotkey reads share native evidence. Both generation
    /// samples are taken by the device, outside the clipboard borrow.
    async fn clipboard_preview(
        &self,
        read: NativeRead,
        expected: Sequence,
        current: Sequence,
    ) -> Result<crate::content::Selection, ReadError> {
        if expected != current {
            return Err(ReadError::Changed);
        }
        let material = read
            .verified(self, expected.0 as i64)
            .map_err(|_| ReadError::Unsupported)?;
        if !matches!(
            material,
            NativeSnapshot::Image { .. } | NativeSnapshot::Text { .. }
        ) {
            return Err(ReadError::Unsupported);
        }
        self.preview_verified(material)
            .await
            .map_err(|_| ReadError::Unsupported)
    }

    pub(in crate::input) async fn preview_verified(
        &self,
        material: NativeSnapshot,
    ) -> Result<crate::content::Selection, crate::workspace::tasks::Error> {
        use crate::workspace::{jobs, tasks::Error};
        let reader = self.tasks.reader()?;
        let selection = jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || reader.preview(material))
            .await
            .map_err(|_| Error::Retired)??;
        self.tasks.bind(selection)
    }

    /// The caller owns authorization, the journal decision and any paste
    /// continuation. Keep only the actual native receipt for this sequence.
    pub fn write_clipboard(
        &self,
        intent: CopyIntent,
        board: &impl ClipboardDevice,
        materials: ClipboardWrite<'_>,
    ) -> Write {
        self.write_clipboard_at(intent, board, materials, board.sequence())
    }

    /// A caller with a cancellable acquisition checks it immediately after
    /// the final device sequence query, which can synchronously re-enter.
    pub(in crate::input) fn write_clipboard_at(
        &self,
        intent: CopyIntent,
        board: &impl ClipboardDevice,
        materials: ClipboardWrite<'_>,
        observed: Option<Sequence>,
    ) -> Write {
        let ClipboardWrite { items, selected } = materials;
        let Some(expected) = board.layout().positions(items) else {
            return Write::Unsupported;
        };
        let Some(sequence) = observed else {
            return Write::Failed;
        };
        if !DesktopWorkspace::application().is_some_and(|owner| std::ptr::eq(self, owner.as_ref()))
        {
            return Write::Failed;
        }
        let monitor = self.clipboard(sequence.0 as i64);
        let Some(_writing) = monitor.writing() else {
            return Write::Failed;
        };
        if self.tasks.check_open().is_err()
            || selected
                .iter()
                .any(|item| !self.tasks.content.owns_result(item))
            || !intent.consume(Some(sequence))
        {
            return Write::Failed;
        }
        match board.write(items, intent) {
            NativeWrite::Failed => Write::Failed,
            NativeWrite::Unsupported => Write::Unsupported,
            NativeWrite::Cleared(g) => {
                monitor.own_write(g);
                Write::Cleared(g)
            }
            NativeWrite::Written {
                generation,
                application,
                positions,
            } => {
                if positions != expected || generation < 0 || generation as u64 == sequence.0 {
                    monitor.published(generation, vec![]);
                    return Write::Unknown(generation);
                }
                monitor.published(generation, positions);
                Write::Published {
                    generation,
                    application,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NativeSnapshot as Item;
    use andthen_storage::live::Live;
    use std::sync::Arc;

    fn pixels() -> Arc<[u8]> {
        crate::content::media::transform::Pool::new(&Default::default(), Default::default())
            .png(20, 10, png::ColorType::Rgba, |_, row| row.fill(128))
            .unwrap()
            .png
    }

    fn seal(x: f64) -> Arc<[u8]> {
        crate::input::archive::encode_seal(&[andthen_core::Rect::new(x, 0., 0.2, 0.5)])
            .unwrap()
            .into()
    }

    fn image(pixels: &[u8]) -> Item {
        Item::image(Arc::new(pixels.to_vec()), |_| None)
    }
    struct Board {
        layout: Layout,
        writes: Cell<i64>,
        incomplete: Cell<bool>,
    }
    impl ClipboardDevice for Board {
        fn layout(&self) -> Layout {
            self.layout
        }
        fn sequence(&self) -> Option<Sequence> {
            Some(Sequence(self.writes.get() as u64 + 14))
        }
        fn write(&self, items: &[Item], _: CopyIntent) -> NativeWrite {
            self.writes.set(self.writes.get() + 1);
            let generation = self.sequence().unwrap().0 as i64;
            let app = DesktopWorkspace::application().unwrap();
            let monitor = app.clipboard(0);
            assert!(monitor.writing().is_none());
            assert!(!monitor.accepts_read(generation, |_| true));
            assert!(
                items
                    .iter()
                    .all(|v| matches!(v, Item::Image { data, .. } if !data.is_empty()))
            );
            let mut positions = self.layout.positions(items).unwrap();
            if self.incomplete.get() {
                positions.pop();
            }
            NativeWrite::Written {
                generation,
                application: None,
                positions,
            }
        }
    }

    #[test]
    fn explicit_add_uses_only_visible_pixels_and_rechecks_write_access_after_read() {
        use crate::{
            local::{Library, Session, browser::Surface},
            workspace::jobs,
        };
        struct Index(Cell<usize>);
        impl Surface for Index {
            fn active(&self) -> bool {
                true
            }
            fn render(&self, _: Option<andthen_core::browse::navigation::Mode>) {}
            fn index(&self, _: crate::input::monitor::Recognition) {
                self.0.set(self.0.get() + 1);
            }
            fn warn(&self, issue: &'static str) {
                panic!("{issue}")
            }
        }
        let path = std::env::temp_dir().join(crate::library::new_record_id());
        let settings = path.join("settings");
        let profile = crate::preferences::Profile::open(&settings);
        let library = Library::open(&path.join("library")).unwrap();
        let storage = library.store();
        let mut session = Session::attach(
            crate::startup::Catalog {
                library,
                settings,
                trial: true,
            },
            profile,
        )
        .unwrap();
        assert!(session.bind_desktop(false, |_, _| true, |_| false));
        let app = DesktopWorkspace::application().unwrap();
        app.clipboard(14);
        let board = Board {
            layout: Layout::Windows,
            writes: Cell::new(0),
            incomplete: Cell::new(false),
        };
        let png = pixels();
        let source = [image(&png)];
        let positions = board.layout.positions(&source).unwrap();
        let write = || {
            assert!(matches!(
                app.write_clipboard(
                    CopyIntent::issue(board.sequence()),
                    &board,
                    ClipboardWrite::fixture(&source)
                ),
                Write::Published { .. }
            ))
        };
        let renew = || {
            app.tasks.set_library_writable(false).unwrap();
            app.tasks.set_library_writable(true).unwrap();
        };
        let port = Index(Cell::new(0));
        for step in 0..4 {
            write();
            if step == 0 {
                renew();
            }
            let generation = board.sequence().unwrap();
            let before = storage.revision();
            let result = jobs::runtime().unwrap().block_on(session.clipboard(
                Ok(generation),
                async {
                    if step == 1 {
                        renew();
                    }
                    Ok(NativeRead {
                        material: image(&png),
                        positions: positions.clone(),
                    })
                },
                || {
                    Ok(if step == 2 {
                        Sequence(generation.0 + 1)
                    } else {
                        generation
                    })
                },
                &port,
            ));
            if matches!(step, 1 | 2) {
                assert_eq!(result, Err(ReadError::Changed));
                assert_eq!(storage.revision(), before);
                assert_eq!(port.0.get(), 1);
                continue;
            }
            result.unwrap();
            assert!(storage.revision() > before);
            let rows = storage
                .read(|db, _| db.clipboard_snapshot("", "all", true))
                .unwrap()
                .0;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].observations.len(), port.0.get());
            let saved = storage
                .read(|db, _| db.read_revision(rows[0].observations[0].members[0]))
                .unwrap()
                .unwrap();
            assert!(saved.markup.is_none());
        }
        assert_eq!(port.0.get(), 2);
        // Retiring the sender cannot invalidate a later explicit board read.
        let source = app.authorize_import(uuid::Uuid::new_v4()).unwrap();
        let received = app
            .begin_import(&source, uuid::Uuid::new_v4())
            .unwrap()
            .with_copy(&board)
            .unwrap()
            .read(|| {
                Ok(crate::input::incoming::Imported::Image {
                    pixels: png.clone(),
                    protection: Some(seal(0.5)),
                })
            })
            .unwrap();
        assert!(matches!(
            received.copy(&app, &board),
            Ok(Write::Published { .. })
        ));
        let generation = board.sequence().unwrap();
        let before = storage.revision();
        jobs::runtime()
            .unwrap()
            .block_on(session.clipboard(
                Ok(generation),
                async {
                    source.revoke();
                    Ok(NativeRead {
                        material: image(&png),
                        positions,
                    })
                },
                || Ok(generation),
                &port,
            ))
            .unwrap();
        assert!(storage.revision() > before);
        assert_eq!(port.0.get(), 3);
        drop(session);
        drop(app);
        drop(storage);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn windows_preview_verifies_native_evidence_and_never_archives_the_frame() {
        use crate::{platform::ReadError, workspace::jobs};
        let path = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let storage = Live::open(&path, false, 4096).unwrap();
            let owner = DesktopWorkspace::isolated(storage.clone());
            let app = DesktopWorkspace::application().unwrap();
            let _monitor = app.clipboard(14);
            let baseline = storage.revision();
            let board = Board {
                layout: Layout::Windows,
                writes: Cell::new(0),
                incomplete: Cell::new(false),
            };
            let png = pixels();
            let positions = board.layout.positions(&[image(&png)]).unwrap();
            let grant = app.authorize_import(uuid::Uuid::new_v4()).unwrap();
            let received = app
                .begin_import(&grant, uuid::Uuid::new_v4())
                .unwrap()
                .with_copy(&board)
                .unwrap()
                .read(|| {
                    Ok(crate::input::incoming::Imported::Image {
                        pixels: png.clone(),
                        protection: Some(seal(0.5)),
                    })
                })
                .unwrap();
            assert!(matches!(
                received.copy(&app, &board),
                Ok(Write::Published { generation: 15, .. })
            ));
            drop(received);
            let load = |positions, expected, current| {
                jobs::runtime().unwrap().block_on(app.clipboard_preview(
                    NativeRead {
                        material: image(&png),
                        positions,
                    },
                    Sequence(expected),
                    Sequence(current),
                ))
            };
            assert!(matches!(
                load(positions.clone(), 15, 16),
                Err(ReadError::Changed)
            ));
            assert!(load(vec![], 15, 15).is_err());
            let mut wrong = positions.clone();
            wrong[1].format = Format::BitmapV5;
            assert!(load(wrong, 15, 15).is_err());
            let selected = load(positions.clone(), 15, 15).unwrap();
            grant.revoke();
            assert!(selected.valid());
            let frame = selected.single().unwrap().session_image().unwrap();
            assert_eq!(frame.pixels, png);
            assert!(frame.markup.is_none());
            let external = load(positions, 16, 16).unwrap();
            assert_ne!(
                selected.single().unwrap().reference(),
                external.single().unwrap().reference()
            );
            assert!(
                external
                    .single()
                    .unwrap()
                    .session_image()
                    .unwrap()
                    .markup
                    .is_none()
            );
            assert_eq!(storage.revision(), baseline);
            drop(owner);
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn repeated_images_require_exact_native_receipts_without_persisting_masks() {
        let path = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let storage = Live::open(&path, false, 4096).unwrap();
            let revision = storage.revision();
            let _owner = DesktopWorkspace::isolated(storage.clone());
            let app = DesktopWorkspace::application().unwrap();
            let monitor = app.clipboard(14);
            let mut board = Board {
                layout: Layout::Windows,
                writes: Cell::new(0),
                incomplete: Cell::new(false),
            };
            let reader = app.tasks.reader().unwrap();
            let png = pixels();
            let source = |mask| {
                reader.temporary_image(png.clone(), Some(mask), crate::content::Origin::Screenshot)
            };
            let masks = [seal(0.5), seal(0.), seal(0.5)];
            let original = crate::content::Selection::new(
                masks
                    .iter()
                    .map(|s| source(s.clone()).unwrap().single().unwrap().clone())
                    .collect(),
            )
            .unwrap();
            let items = reader.native_items(&original).unwrap();
            let copy = CopyIntent::fixture();
            assert!(matches!(
                app.write_clipboard(copy, &board, ClipboardWrite::fixture(&items)),
                Write::Unsupported
            ));
            assert_eq!(board.writes.get(), 0);
            board.layout = Layout::Mac;
            assert!(source(Arc::from([1, 2, 3])).is_err());
            assert!(matches!(
                app.write_clipboard(copy, &board, ClipboardWrite::fixture(&[image(&[])])),
                Write::Unsupported
            ));
            assert_eq!(board.writes.get(), 0);
            assert!(matches!(
                app.write_clipboard(copy, &board, ClipboardWrite::fixture(&items)),
                Write::Published { generation: 15, .. }
            ));
            assert!(matches!(
                app.write_clipboard(copy, &board, ClipboardWrite::fixture(&items)),
                Write::Failed
            ));
            assert_eq!(board.writes.get(), 1);
            let positions = board.layout.positions(&items).unwrap();
            let read = |generation, positions: &[Position]| {
                app.verify_clipboard_read(generation, positions, &items)?;
                let copy = reader.preview(Item::Group(items.clone())).unwrap();
                assert_eq!(copy.items().len(), 3);
                for item in copy.items() {
                    let image = item.session_image().unwrap();
                    assert_eq!(image.pixels, png);
                    assert!(image.markup.is_none());
                }
                Ok::<_, i32>(())
            };
            read(15, &positions).unwrap();
            for (item, mask) in original.items().iter().zip(masks) {
                assert_eq!(item.session_image().unwrap().markup.as_ref(), Some(&mask));
            }
            let invalid = [image(&png), image(&[]), image(&png)];
            assert!(app.verify_clipboard_read(15, &positions, &invalid).is_err());
            let mut swapped = positions.clone();
            swapped.swap(0, 1);
            assert!(read(15, &swapped).is_err());
            swapped[1].format = Format::Bitmap;
            assert!(read(15, &swapped).is_err());
            board.incomplete.set(true);
            let copy = CopyIntent::issue(board.sequence());
            assert!(matches!(
                app.write_clipboard(copy, &board, ClipboardWrite::fixture(&items)),
                Write::Unknown(16)
            ));
            assert!(read(16, &positions).is_err());
            monitor.resume(17);
            read(17, &positions).unwrap();
            assert_eq!(storage.revision(), revision);
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn incomplete_text_write_rejects_current_generation_but_not_the_next_copy() {
        struct Partial;
        impl ClipboardDevice for Partial {
            fn layout(&self) -> Layout {
                Layout::Mac
            }
            fn sequence(&self) -> Option<Sequence> {
                Some(Sequence(7))
            }
            fn write(&self, items: &[Item], _: CopyIntent) -> NativeWrite {
                assert_eq!(items[0].text(), Some("private"));
                NativeWrite::Written {
                    generation: 8,
                    application: None,
                    positions: Vec::new(),
                }
            }
        }
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let owner = DesktopWorkspace::isolated(Live::open(&root, false, 4096).unwrap());
        let app = DesktopWorkspace::application().unwrap();
        let grant = app.authorize_import(uuid::Uuid::new_v4()).unwrap();
        let incoming = app
            .begin_import(&grant, uuid::Uuid::new_v4())
            .unwrap()
            .with_copy(&Partial)
            .unwrap()
            .read(|| Ok(crate::input::incoming::Imported::Text("private".into())))
            .unwrap();
        let read = |generation| {
            let items = [Item::plain("private".into())];
            let positions = Layout::Mac.positions(&items).unwrap();
            app.verify_clipboard_read(generation, &positions, &items)
        };
        assert!(read(7).is_ok());
        assert!(matches!(
            incoming.copy(&app, &Partial),
            Ok(Write::Unknown(8))
        ));
        assert!(read(8).is_err());
        assert!(app.check_plain_read(Sequence(8)).is_err());
        assert!(read(9).is_ok());
        assert!(app.check_plain_read(Sequence(9)).is_ok());
        drop(app);
        drop(owner);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn same_native_generation_remains_an_independent_picture_after_switch_and_reopen() {
        let path = std::env::temp_dir().join(crate::library::new_record_id());
        let other = path.join("other");
        let png = pixels();
        let items = [image(&png)];
        let positions = Layout::Mac.positions(&items).unwrap();
        let board = Board {
            layout: Layout::Mac,
            writes: Cell::new(0),
            incomplete: Cell::new(false),
        };
        {
            let _owner = DesktopWorkspace::isolated(Live::open(&path, false, 4096).unwrap());
            let app = DesktopWorkspace::application().unwrap();
            let copy = CopyIntent::issue(board.sequence());
            assert!(matches!(
                app.write_clipboard(copy, &board, ClipboardWrite::fixture(&items)),
                Write::Published { generation: 15, .. }
            ));
            assert!(app.verify_clipboard_read(15, &positions, &items).is_ok());
        }
        for (root, existing) in [(&other, false), (&path, true)] {
            let _owner = DesktopWorkspace::isolated(Live::open(root, existing, 4096).unwrap());
            let app = DesktopWorkspace::application().unwrap();
            app.clipboard(15).resume(15);
            app.verify_clipboard_read(15, &positions, &items).unwrap();
            let copy = app
                .tasks
                .reader()
                .unwrap()
                .preview(items[0].clone())
                .unwrap();
            let frame = copy.single().unwrap().session_image().unwrap();
            assert_eq!(frame.pixels, png);
            assert!(frame.markup.is_none());
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn native_positions_keep_file_list_offsets_and_rich_representations() {
        let files = Item::Files {
            paths: vec!["/a".into(), "/b".into(), "/a".into()],
            describe: |_| None,
        };
        for layout in [Layout::Windows, Layout::Mac] {
            assert!(layout.positions(&[files.clone(), files.clone()]).is_none());
            let positions = layout.positions(std::slice::from_ref(&files)).unwrap();
            assert_eq!(positions.len(), 3);
            for (index, p) in positions.iter().enumerate() {
                assert_eq!(p.file, Some(index));
                match layout {
                    Layout::Windows => assert_eq!(
                        (p.item, p.format, p.offset),
                        (0, Format::DropFiles, Some(index))
                    ),
                    Layout::Mac => {
                        assert_eq!((p.item, p.format, p.offset), (index, Format::FileUrl, None))
                    }
                }
            }
        }
        let rich = [Item::Text {
            text: "title".into(),
            rtf: Some(vec![1]),
            html: Some(vec![2]),
        }];
        assert!(Layout::Windows.positions(&rich).is_none());
        let positions = Layout::Mac.positions(&rich).unwrap();
        assert_eq!(
            positions.iter().map(|v| v.format).collect::<Vec<_>>(),
            [Format::Plain, Format::Rtf, Format::Html]
        );
        assert!(positions.iter().all(|p| p.material == 0 && p.item == 0));
    }
}
