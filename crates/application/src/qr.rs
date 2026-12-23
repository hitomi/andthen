use crate::{
    content::{
        Reader, Selection,
        media::transform::{Encoded, Pool},
    },
    delivery::Receipt,
    operations::{Builtin, Delivery, OperationId},
    workspace::tasks::{Error, Tasks},
};
use image::{GrayImage, buffer::ConvertBuffer};
use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use std::{rc::Rc, sync::Arc};

pub const BYTE_LIMIT: usize = 2331;
pub const SIZES: [usize; 4] = [256, 512, 1024, 2048];

/// Both surfaces use the original module grid. Scaling the exported PNG into
/// the window can lose complete modules, particularly for a version 40 code.
pub struct Artwork {
    png: Arc<[u8]>,
    code: QrCode,
}

impl Artwork {
    pub fn encode(text: &str, side: usize) -> Option<Self> {
        let pool = Pool::new(&Default::default(), Default::default());
        let (artwork, _) = Self::encode_with(&pool, text, side).ok()?;
        Some(artwork)
    }

    fn encode_with(pool: &Pool, text: &str, side: usize) -> Result<(Self, Encoded), Error> {
        if !SIZES.contains(&side) || text.len() > BYTE_LIMIT || text.trim().is_empty() {
            return Err(Error::Invalid);
        }
        pool.check()?;
        // Force byte mode. No normalization, URL rewriting or numeric interpretation.
        let code = QrCode::encode_segments_advanced(
            &[QrSegment::make_bytes(text.as_bytes())],
            QrCodeEcc::Medium,
            Version::MIN,
            Version::MAX,
            None,
            false,
        )
        .map_err(|_| Error::Invalid)?;
        let rendered = pool.png(
            side as u32,
            side as u32,
            png::ColorType::Grayscale,
            |y, dst| row(&code, side, y as usize, dst),
        )?;
        Ok((
            Self {
                png: rendered.png.clone(),
                code,
            },
            rendered,
        ))
    }

    pub fn into_png(self) -> Arc<[u8]> {
        self.png
    }

    pub fn cells(&self) -> usize {
        self.code.size() as usize + 8
    }

    pub fn preview(&self, scale: usize) -> image::RgbaImage {
        raster(&self.code, self.cells() * scale).convert()
    }
}

/// A QR preview is session-only. Passing the exact rendered revision to the
/// editor preserves the full module grid and never archives partial typing.
pub struct Generated {
    pub artwork: Artwork,
    pub(crate) image: Selection,
}

impl Generated {
    pub fn save(
        &self,
        tasks: &Tasks,
        output: &impl crate::platform::ImageOutput,
        english: bool,
    ) -> Result<(), String> {
        self.selection(tasks).map_err(|err| err.message(english))?;
        output.save(self.artwork.png.to_vec())
    }

    pub fn selection(&self, tasks: &Tasks) -> Result<Selection, Error> {
        tasks
            .owns(&self.image)
            .then(|| self.image.clone())
            .ok_or(Error::Stale)
    }

    /// Admit the exact preview synchronously. The subscription owns its
    /// receipt even when the user starts typing the next code.
    pub fn invoke(
        &self,
        tasks: &Rc<Tasks>,
        operation: Delivery,
    ) -> Result<impl Future<Output = Result<Receipt, Error>> + use<>, Error> {
        let builtin = match operation {
            Delivery::Copy => Builtin::Copy,
            Delivery::Pin => Builtin::Pin,
            _ => return Err(Error::Invalid),
        };
        let input = self.selection(tasks)?;
        let choice = tasks
            .action(OperationId::Builtin(builtin), &input)
            .ok_or(Error::Missing)?;
        let subscription = tasks.invoke(uuid::Uuid::new_v4(), &choice, Default::default())?;
        Ok(async move { subscription.delivered(operation).await })
    }
}

/// One QR composer per workspace. A queued open owns no right to dismiss
/// the source until the matching target has actually produced a frame.
#[derive(Default)]
pub struct Target(std::cell::Cell<u64>);
pub struct Mount {
    owner: std::rc::Weak<Target>,
    ticket: u64,
    ready: async_channel::Sender<()>,
}
pub struct Opening {
    owner: std::rc::Weak<Target>,
    ticket: u64,
    mounted: async_channel::Receiver<()>,
}
impl Target {
    pub fn replace(&self) {
        self.0
            .set(self.0.get().checked_add(1).expect("QR target generation"));
    }
    pub fn reserve(self: &Rc<Self>) -> (Mount, Opening) {
        self.replace();
        let ticket = self.0.get();
        let (ready, mounted) = async_channel::bounded(1);
        (
            Mount {
                owner: Rc::downgrade(self),
                ticket,
                ready,
            },
            Opening {
                owner: Rc::downgrade(self),
                ticket,
                mounted,
            },
        )
    }
}
impl Mount {
    pub fn first_frame(self) {
        if self
            .owner
            .upgrade()
            .is_some_and(|target| target.0.get() == self.ticket)
        {
            let _ = self.ready.try_send(());
        }
    }
}
impl Opening {
    pub async fn accepted(self) -> bool {
        self.mounted.recv().await.is_ok()
            && self
                .owner
                .upgrade()
                .is_some_and(|target| target.0.get() == self.ticket)
    }
}

/// Typing owns only a cancellable preview. A completed image has its own
/// identity so later edits to the text cannot change a pending delivery.
pub struct Generation {
    reader: Reader,
    input: Selection,
    side: usize,
    cancel: Arc<crate::script::Cancellation>,
}
impl Drop for Generation {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl Generation {
    pub fn start(tasks: Rc<Tasks>, input: Selection, side: usize) -> Result<Self, Error> {
        tasks.check_open()?;
        let text = input
            .single()
            .and_then(crate::content::Selected::text)
            .ok_or(Error::Invalid)?;
        if !SIZES.contains(&side) || text.len() > BYTE_LIMIT || text.trim().is_empty() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            reader: tasks.reader()?,
            input: tasks.bind(input)?,
            side,
            cancel: Default::default(),
        })
    }

    pub async fn render(self) -> Option<Generated> {
        self.render_with(Artwork::encode_with).await
    }

    async fn render_with(
        self,
        encode: impl FnOnce(&Pool, &str, usize) -> Result<(Artwork, Encoded), Error> + Send + 'static,
    ) -> Option<Generated> {
        let reader = self.reader.clone();
        let input = self.input.clone();
        let side = self.side;
        let pool = Pool::new(&reader.content, self.cancel.clone());
        let (artwork, encoded) = crate::workspace::jobs::runtime()?
            .spawn_blocking(move || {
                reader.check().ok()?;
                let _handler = reader.content.enter_handler().ok()?;
                reader.content.frozen(&reader.live, &input).ok()?;
                let text = input.single()?.text()?;
                let _loan = reader.content.reserve_pixels(text.len()).ok()?;
                encode(&pool, text, side).ok()
            })
            .await
            .ok()??;
        if !self.input.valid() {
            return None;
        }
        let image = self.reader.generated_image(encoded).ok()?;
        Some(Generated { artwork, image })
    }
}

fn row(code: &QrCode, side: usize, y: usize, dst: &mut [u8]) {
    let modules = code.size() as usize;
    let scale = side / (modules + 8);
    debug_assert!(scale > 0);
    let margin = (side - modules * scale) / 2;
    dst.fill(255);
    if !(margin..margin + modules * scale).contains(&y) {
        return;
    }
    let y = (y - margin) / scale;
    for x in 0..modules {
        if code.get_module(x as i32, y as i32) {
            let start = margin + x * scale;
            dst[start..start + scale].fill(0);
        }
    }
}

fn raster(code: &QrCode, side: usize) -> GrayImage {
    let mut plane = GrayImage::new(side as u32, side as u32);
    if side > 0 {
        for (y, dst) in plane.as_mut().chunks_exact_mut(side).enumerate() {
            row(code, side, y, dst);
        }
    }
    plane
}

impl Tasks {
    pub(crate) fn generate_qr(
        self: &Rc<Self>,
        session: crate::operations::execution::Admission,
    ) -> Result<(), Error> {
        self.generate(session, |job, pool| {
            let text = job
                .selection()
                .single()
                .and_then(crate::content::Selected::text)
                .ok_or(Error::Invalid)?;
            let size = job.parameter("size")?.parse().map_err(|_| Error::Invalid)?;
            let (_, encoded) = Artwork::encode_with(pool, text, size)?;
            Ok((encoded, None))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qr_preview_checks_deletion_before_encoding_and_publication_and_rejects_retired_owners() {
        use crate::{
            content::{Origin, Retention, access::Intent},
            workspace::{Application, jobs},
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let _queue = jobs::bind();
        {
            let db = andthen_storage::live::Live::open(&root, false, 4 << 20).unwrap();
            let app = Application::new(db.clone());
            let runtime = jobs::runtime().unwrap();
            let input = app
                .tasks
                .reader()
                .unwrap()
                .begin(Origin::Authored, Intent::Confirm)
                .unwrap()
                .text("selected", None, None, 0)
                .unwrap();
            let id = input.single().unwrap().reference().id();
            let start = || Generation::start(app.tasks.clone(), input.clone(), 256);
            for before_encode in [true, false] {
                let qr = start().unwrap();
                let content = app.tasks.content.clone();
                if before_encode {
                    content.suspend_records(&[id]).unwrap();
                }
                let calls = Arc::new(AtomicUsize::new(0));
                let count = calls.clone();
                let result = runtime.block_on(qr.render_with(move |pool, text, size| {
                    count.fetch_add(1, Ordering::SeqCst);
                    let rendered = Artwork::encode_with(pool, text, size)?;
                    content.suspend_records(&[id])?;
                    Ok(rendered)
                }));
                assert!(result.is_none());
                assert_eq!(calls.load(Ordering::SeqCst), usize::from(!before_encode));
                assert!(start().is_err());
                app.tasks.content.release_records(&[id]);
                app.tasks.reconcile().unwrap();
                assert!(input.valid());
            }
            let cancelled = start().unwrap();
            let token = cancelled.cancel.clone();
            drop(cancelled);
            assert!(token.cancelled());
            let image = runtime.block_on(start().unwrap().render()).unwrap();
            let pixels = &image
                .image
                .single()
                .unwrap()
                .session_image()
                .unwrap()
                .pixels;
            assert!(Arc::ptr_eq(pixels, &image.artwork.png));
            assert_eq!(image.image.retention(), Retention::Session);
            assert!(app.tasks.pending().is_empty());
            let hold = app.tasks.before_delete(&[id]).unwrap();
            db.publish_record(false, |repo| repo.remove(&[id.to_string().to_uppercase()]))
                .unwrap();
            drop(hold);
            assert!(!input.valid() && start().is_err());
            let preview = image.selection(&app.tasks).unwrap();
            assert!(preview.valid());
            let temporary = app.tasks.temporary("after deletion", Origin::Authored);
            let pending = Generation::start(app.tasks.clone(), temporary, 256).unwrap();
            app.tasks.retire();
            assert!(
                runtime
                    .block_on(
                        pending
                            .render_with(|_, _, _| panic!("retired workspace encoded a QR code"))
                    )
                    .is_none()
            );
            assert!(image.selection(&app.tasks).is_err());
        }
        jobs::shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retainable_image_is_published_verbatim_and_archived_only_after_consent() {
        use crate::{
            input::output::{Receipt, Write},
            pages::delivery::media::Output,
            preferences::Profile,
            workspace::Application,
        };
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let db = andthen_storage::live::Live::open(&root, false, 4 << 20).unwrap();
            let app = Application::new(db.clone());
            let prefs = app
                .preferences
                .get_or_init(|| std::rc::Rc::new(Profile::open(&root.join("Settings"))));
            let image = Artwork::encode("测试🌱", 512).unwrap().png.to_vec();
            let copy = |generation| {
                app.copy_library(Output::generated(image.clone()), |item| {
                    assert_eq!(item.composite, image);
                    Write::Published {
                        generation,
                        application: Some("test.app".into()),
                    }
                })
            };
            let revision = db.revision();
            assert!(matches!(copy(1), Receipt::Copied));
            prefs.remember(true);
            assert!(matches!(
                app.copy_library(Output::generated(image.clone()), |_| Write::Cleared(2)),
                Receipt::Failed
            ));
            assert_eq!(db.revision(), revision);
            let Receipt::Recording(saved) = copy(3) else {
                panic!("missing journal receipt")
            };
            assert_eq!(saved.recv_blocking(), Ok(true));
            assert_eq!(db.revision(), revision + 1);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn byte_limit_is_utf8_and_input_is_verbatim() {
        for invalid in ["", " \r\n\t", &"海".repeat(778)] {
            assert!(Artwork::encode(invalid, 512).is_none());
        }
        for (left, right) in [
            ("é", "e\u{301}"),
            ("abc", "abc\0"),
            ("abc", "\u{feff}abc"),
            ("\n海🌊", "\r\n海🌊"),
        ] {
            assert_ne!(
                Artwork::encode(left, 512).unwrap().png,
                Artwork::encode(right, 512).unwrap().png
            );
        }
    }

    #[test]
    fn full_capacity_monochrome_export_matches_preview_grid() {
        let text = "海".repeat(BYTE_LIMIT / 3);
        for side in SIZES {
            let art = Artwork::encode(&text, side).unwrap();
            assert_eq!(art.cells(), 185);
            let png = image::load_from_memory(&art.png).unwrap();
            assert_eq!(png.color(), image::ColorType::L8);
            let png = png.into_luma8();
            assert_eq!(png.dimensions(), (side as u32, side as u32));
            let preview = art.preview(1);
            let factor = side / art.cells();
            let margin = (side - art.cells() * factor) / 2;
            for (x, y, pixel) in png.enumerate_pixels() {
                let x = x as usize;
                let y = y as usize;
                let inside = margin + 4 * factor..margin + (art.cells() - 4) * factor;
                let expected = if inside.contains(&x) && inside.contains(&y) {
                    preview.get_pixel(
                        ((x - margin) / factor) as u32,
                        ((y - margin) / factor) as u32,
                    )[0]
                } else {
                    255
                };
                assert_eq!(pixel[0], expected);
            }
            assert_eq!(preview.get_pixel(4, 4).0, [0, 0, 0, 255]);
        }
    }
}
