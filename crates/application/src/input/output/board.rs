//! The native clipboard is a set of positions, not a digest lookup. One
//! position can expose several formats. A file list also has inner positions.
use super::{Application, CopyIntent, Write};
use crate::{
    input::{
        archive::validate_seal,
        monitor::{Monitor, NativeSnapshot},
    },
    platform::{ReadError, Sequence},
    workspace::DesktopWorkspace,
};
use andthen_core::content::RecognitionGrant;
use andthen_storage::pins::digest;
use std::{cell::Cell, sync::Arc};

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
    Qr(String),
    Pin(crate::workspace::tasks::Subscription),
}

impl NativeRead {
    pub(crate) fn verified(
        mut self,
        app: &Application,
        generation: i64,
    ) -> Result<(NativeSnapshot, RecognitionGrant), i32> {
        let items = match &mut self.material {
            NativeSnapshot::Group(group) => group.as_mut_slice(),
            one => std::slice::from_mut(one),
        };
        let grant = app.verify_clipboard_read(generation, &self.positions, items)?;
        Ok((self.material, grant))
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
                NativeSnapshot::Image { data, masks, .. } => {
                    if data.is_empty()
                        || masks.as_deref().is_some_and(|m| validate_seal(m).is_err())
                    {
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

#[derive(Clone)]
struct Seal {
    digest: String,
    masks: Option<Arc<[u8]>>,
}

impl Seal {
    fn new(data: &[u8], masks: Option<&[u8]>) -> Self {
        Self {
            digest: digest(data),
            masks: masks.map(Into::into),
        }
    }
}

#[derive(Clone)]
pub(in crate::input) struct Proof {
    generation: i64,
    positions: Vec<Position>,
    seals: Vec<Option<Seal>>,
    recognition: Option<RecognitionGrant>,
}
impl Proof {
    // Startup, library changes, and incomplete writes do not establish the
    // absence of redaction. This sentinel never stores image bytes.
    pub(in crate::input) fn unknown(generation: i64) -> Self {
        Self {
            generation,
            positions: vec![],
            seals: vec![],
            recognition: None,
        }
    }
    pub(in crate::input) fn single(
        generation: i64,
        pixels: &[u8],
        masks: Option<&[u8]>,
        grant: RecognitionGrant,
    ) -> Self {
        Self {
            generation,
            positions: std::iter::once(Format::Png)
                .chain(cfg!(windows).then_some(Format::Bitmap))
                .map(|format| Position {
                    material: 0,
                    file: None,
                    item: 0,
                    format,
                    offset: None,
                })
                .collect(),
            seals: vec![Some(Seal::new(pixels, masks))],
            recognition: Some(grant),
        }
    }
    pub(in crate::input) fn generation(&self) -> i64 {
        self.generation
    }

    fn apply(&self, items: &mut [NativeSnapshot], positions: &[Position]) -> Result<(), i32> {
        if self.seals.len() != items.len() || self.positions != positions {
            return Err(-602);
        }
        for (item, expected) in items.iter().zip(&self.seals) {
            match (item, expected) {
                (NativeSnapshot::Image { data, masks, .. }, Some(proof)) => {
                    if digest(data.as_slice()) != proof.digest {
                        return Err(-602);
                    }
                    if let Some(seal) = proof.masks.as_deref() {
                        validate_seal(seal)?;
                    }
                    if masks.is_some() && masks.as_deref() != proof.masks.as_deref() {
                        return Err(-602);
                    }
                }
                (NativeSnapshot::Text { .. } | NativeSnapshot::Files { .. }, None) => (),
                _ => return Err(-602),
            }
        }
        for (item, expected) in items.iter_mut().zip(&self.seals) {
            if let (NativeSnapshot::Image { masks, .. }, Some(proof)) = (item, expected) {
                *masks = proof.masks.as_deref().map(<[u8]>::to_vec);
            }
        }
        Ok(())
    }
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
    pub(in crate::input) fn remember_proof(&self, proof: Proof) {
        let generation = proof.generation;
        self.own_write(generation);
        if self.state.get().observed() == generation {
            self.protection.replace(Some(proof));
        }
    }

    pub(in crate::input) fn restrict_recognition(&self, generation: i64, grant: &RecognitionGrant) {
        if !grant.valid()
            && let Some(proof) = self
                .protection
                .borrow_mut()
                .as_mut()
                .filter(|p| p.generation == generation)
        {
            proof.recognition = Some(grant.clone());
        }
    }

    /// Used only after one explicit read has passed attribution and the
    /// pre/post sequence checks. Never look up former protections by pixels.
    pub(in crate::input) fn protect_read(
        &self,
        generation: i64,
        items: &mut [NativeSnapshot],
        positions: &[Position],
    ) -> Result<(), i32> {
        if self.writing.get() {
            return Err(-602);
        }
        let proof = self.protection.borrow();
        if let Some(proof) = proof
            .as_ref()
            .filter(|p| p.generation == generation || p.generation < 0)
            && (items
                .iter()
                .any(|item| matches!(item, NativeSnapshot::Image { .. }))
                || proof.seals.iter().any(Option::is_some))
        {
            proof.apply(items, positions)?;
        }
        Ok(())
    }
}

impl Application {
    /// Accept exactly the positions returned by one synchronous authorized read.
    /// The caller has already checked the native sequence on both sides.
    pub(crate) fn verify_clipboard_read(
        &self,
        generation: i64,
        positions: &[Position],
        items: &mut [NativeSnapshot],
    ) -> Result<RecognitionGrant, i32> {
        if generation < 0
            || !DesktopWorkspace::application()
                .is_some_and(|owner| std::ptr::eq(self, owner.as_ref()))
        {
            return Err(-602);
        }
        if items.is_empty()
            || items.len() > 512
            || positions.is_empty()
            || positions.iter().any(|p| p.material >= items.len())
            || (0..items.len()).any(|i| !positions.iter().any(|p| p.material == i))
        {
            return Err(-602);
        }
        let monitor = self.clipboard(generation);
        monitor.protect_read(generation, items, positions)?;
        if monitor
            .protection
            .borrow()
            .as_ref()
            .is_some_and(|proof| proof.generation != generation)
        {
            monitor.protection.take();
        }
        let grant = monitor
            .protection
            .borrow()
            .as_ref()
            .and_then(|proof| proof.recognition.clone())
            .unwrap_or_else(|| self.tasks.recognition_grant());
        Ok(grant)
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
        if let Some(text) = one.text() {
            return Ok(ClipboardItem::Qr(text.to_owned()));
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
        let (material, grant) = read
            .verified(self, expected.0 as i64)
            .map_err(|_| ReadError::Unsupported)?;
        if !matches!(
            material,
            NativeSnapshot::Image { .. } | NativeSnapshot::Text { .. }
        ) {
            return Err(ReadError::Unsupported);
        }
        self.preview_verified(material, grant)
            .await
            .map_err(|_| ReadError::Unsupported)
    }

    pub(in crate::input) async fn preview_verified(
        &self,
        material: NativeSnapshot,
        grant: RecognitionGrant,
    ) -> Result<crate::content::Selection, crate::workspace::tasks::Error> {
        use crate::workspace::{jobs, tasks::Error};
        let reader = self.tasks.reader()?;
        let selection = jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || reader.preview(material, grant))
            .await
            .map_err(|_| Error::Retired)??;
        self.tasks.bind(selection)
    }

    /// The caller owns authorization, the journal decision and any paste
    /// continuation. This step only settles the write and hands off protection.
    pub fn write_clipboard(
        &self,
        intent: CopyIntent,
        board: &impl ClipboardDevice,
        items: &[NativeSnapshot],
    ) -> Write {
        let Some(expected) = board.layout().positions(items) else {
            return Write::Unsupported;
        };
        let seals = items
            .iter()
            .map(|item| match item {
                NativeSnapshot::Image { data, masks, .. } => {
                    Some(Seal::new(data, masks.as_deref()))
                }
                _ => None,
            })
            .collect();
        let Some(sequence) = board.sequence().filter(|seq| intent.accepts(Some(*seq))) else {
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
        if !intent.consume(Some(sequence)) {
            return Write::Failed;
        }
        // Only native representations cross the device boundary. The
        // protection payload stays with the workspace even on partial writes.
        let native = items
            .iter()
            .map(|item| match item {
                NativeSnapshot::Image { data, preview, .. } => NativeSnapshot::Image {
                    data: data.clone(),
                    masks: None,
                    preview: *preview,
                },
                other => other.clone(),
            })
            .collect::<Vec<_>>();
        let grant = self.tasks.recognition_grant();
        match board.write(&native, intent) {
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
                    monitor.remember_proof(Proof::unknown(generation));
                    return Write::Unknown(generation);
                }
                monitor.remember_proof(Proof {
                    generation,
                    positions,
                    seals,
                    recognition: Some(grant),
                });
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

    fn seal(x: f64) -> Vec<u8> {
        let mut bytes = Vec::new();
        plist::to_writer_binary(
            &mut bytes,
            &serde_json::json!({"version":1,"marks":[],"sealedMasks":[[[x,0.],[0.2,0.5]]]}),
        )
        .unwrap();
        bytes
    }
    fn image(masks: Option<Vec<u8>>) -> Item {
        Item::Image {
            data: Arc::new(b"same pixels".to_vec()),
            masks,
            preview: |_| None,
        }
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
            assert!(
                monitor
                    .protect_read(generation, &mut [image(None)], &[])
                    .is_err()
            );
            assert!(
                items
                    .iter()
                    .all(|v| matches!(v, Item::Image { masks: None, .. }))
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
    fn windows_preview_verifies_native_evidence_and_never_archives_the_frame() {
        use crate::{content::media::transform::Pool, platform::ReadError, workspace::jobs};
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
            let png = Pool::new(&Default::default(), Default::default())
                .png(20, 10, png::ColorType::Rgba, |_, row| row.fill(128))
                .unwrap();
            let png = Arc::new(png.png.to_vec());
            let picture = |masks| Item::Image {
                data: png.clone(),
                masks,
                preview: |_| None,
            };
            let archived =
                crate::input::archive::encode_seal(&[andthen_core::Rect::new(0.5, 0., 0.2, 0.5)])
                    .unwrap();
            let source = [picture(Some(archived.clone()))];
            let positions = board.layout.positions(&source).unwrap();
            assert!(matches!(
                app.write_clipboard(CopyIntent::issue(board.sequence()), &board, &source),
                Write::Published { generation: 15, .. }
            ));
            drop(source);
            let load = |positions, expected, current| {
                jobs::runtime().unwrap().block_on(app.clipboard_preview(
                    NativeRead {
                        material: picture(None),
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
            let frame = selected.single().unwrap().session_image().unwrap();
            assert_eq!(frame.pixels.as_ref(), png.as_slice());
            assert_eq!(frame.markup.as_deref(), Some(archived.as_slice()));
            let external = load(positions, 16, 16).unwrap();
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
            let masks = [Some(seal(0.5)), Some(seal(0.0)), Some(seal(0.5))];
            let items = masks.clone().map(image);
            let copy = CopyIntent::fixture();
            assert!(matches!(
                app.write_clipboard(copy, &board, &items),
                Write::Unsupported
            ));
            assert_eq!(board.writes.get(), 0);
            board.layout = Layout::Mac;
            assert!(matches!(
                app.write_clipboard(copy, &board, &[image(Some(vec![1, 2, 3]))]),
                Write::Unsupported
            ));
            assert_eq!(board.writes.get(), 0);
            assert!(matches!(
                app.write_clipboard(copy, &board, &items),
                Write::Published { generation: 15, .. }
            ));
            assert!(matches!(
                app.write_clipboard(copy, &board, &items),
                Write::Failed
            ));
            assert_eq!(board.writes.get(), 1);
            let positions = board.layout.positions(&items).unwrap();
            let read = |monitor: &Monitor, generation, positions: &[Position]| {
                let mut items = [image(None), image(None), image(None)];
                monitor.protect_read(generation, &mut items, positions)?;
                Ok::<_, i32>(items.map(|v| match v {
                    Item::Image { masks, .. } => masks,
                    _ => unreachable!(),
                }))
            };
            assert_eq!(read(&monitor, 15, &positions), Ok(masks));
            let mut invalid = [image(None), image(Some(vec![0])), image(None)];
            assert!(
                app.verify_clipboard_read(15, &positions, &mut invalid)
                    .is_err()
            );
            assert!(matches!(invalid[0], Item::Image { masks: None, .. }));
            let mut swapped = positions.clone();
            swapped.swap(0, 1);
            assert!(read(&monitor, 15, &swapped).is_err());
            swapped[1].format = Format::Bitmap;
            assert!(read(&monitor, 15, &swapped).is_err());
            assert!(read(&Monitor::new(15), 15, &positions).is_err());
            board.incomplete.set(true);
            let copy = CopyIntent::issue(board.sequence());
            assert!(matches!(
                app.write_clipboard(copy, &board, &items),
                Write::Unknown(16)
            ));
            assert!(read(&monitor, 16, &positions).is_err());
            monitor.resume(17);
            assert_eq!(read(&monitor, 17, &positions), Ok([None, None, None]));
            assert_eq!(storage.revision(), revision);
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn same_native_generation_after_workspace_switch_and_reopen_has_no_read_proof() {
        let path = std::env::temp_dir().join(crate::library::new_record_id());
        let other = path.join("other");
        let items = [image(Some(seal(0.5)))];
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
                app.write_clipboard(copy, &board, &items),
                Write::Published { generation: 15, .. }
            ));
            assert!(
                app.verify_clipboard_read(15, &positions, &mut [image(None)])
                    .is_ok()
            );
        }
        for (root, existing) in [(&other, false), (&path, true)] {
            let _owner = DesktopWorkspace::isolated(Live::open(root, existing, 4096).unwrap());
            let app = DesktopWorkspace::application().unwrap();
            app.clipboard(15).resume(15);
            assert!(
                app.verify_clipboard_read(15, &positions, &mut [image(None)])
                    .is_err()
            );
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
