//! A preview leases exactly one immutable card. A wake carries no result: only
//! the current job's private slot can supply native pixels for publication.
use super::{Card, Library, delivery::Job, frame::Step, queue::Queue};
use crate::workspace::DesktopWorkspace;
use andthen_core::browse::navigation::Selection;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}
pub type Decoder = fn(&[u8], u32, bool) -> Option<Pixels>;
pub struct Display {
    pub frame: u64,
    pub loading: bool,
    pub started: bool,
    pub failed: bool,
    pub pixels: Option<Pixels>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Project,
    Seek(bool),
    Copy,
    Edit,
    Export,
    Pin,
}
fn stopped(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Acquire)
}

#[derive(Default, PartialEq, Eq, Debug, Clone, Copy)]
#[repr(u8)]
enum Action {
    #[default]
    None,
    Close,
    Previous,
    Next,
    Edit,
    Export,
    Copy,
    Pin,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct View {
    frame: u64,
    visible: bool,
    loading: bool,
    degraded: bool,
}
impl View {
    fn action(self, op: &str, value: &str) -> Action {
        if !self.visible {
            return Action::None;
        }
        match op {
            "preview.close" => Action::Close,
            "preview.previous" => Action::Previous,
            "preview.next" => Action::Next,
            _ if self.degraded
                || self.loading
                || self.frame == 0
                || value.parse() != Ok(self.frame) =>
            {
                Action::None
            }
            "preview.edit" => Action::Edit,
            "preview.export" => Action::Export,
            "preview.copy" => Action::Copy,
            "preview.pin" => Action::Pin,
            _ => Action::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultKind {
    Original,
    Thumbnail,
    Unavailable,
}
fn decode(
    offline: bool,
    extent: f64,
    cancel: &AtomicBool,
    mut read: impl FnMut(bool, u32) -> u8,
) -> Option<ResultKind> {
    let edge = ((extent / 512.).ceil() as u32).clamp(3, 6) * 512;
    if stopped(cancel) {
        return None;
    }
    if !offline {
        match read(true, edge) {
            0 => return Some(ResultKind::Original),
            1 => (),
            // A withdrawn revision must never expose even the cached thumbnail.
            _ => return Some(ResultKind::Unavailable),
        }
    }
    if stopped(cancel) {
        return None;
    }
    Some(if read(false, 960) == 0 {
        ResultKind::Thumbnail
    } else {
        ResultKind::Unavailable
    })
}

struct Completed {
    pixels: Option<Pixels>,
    kind: ResultKind,
}

#[derive(Default)]
pub(crate) struct Gallery {
    queue: Queue,
    card: Option<Arc<Card>>,
    result: Arc<Mutex<Option<Completed>>>,
    view: View,
}

impl Gallery {
    fn matches(&self, card: &Arc<Card>) -> bool {
        self.card
            .as_ref()
            .is_some_and(|prior| Arc::ptr_eq(prior, card) || prior.same_picture(card))
    }
    fn begin(
        &mut self,
        card: &Arc<Card>,
        extent: f64,
        decoder: Decoder,
        wake: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.card = Some(card.clone());
        self.view = View {
            visible: true,
            loading: true,
            ..Default::default()
        };
        self.result = Arc::default();
        let slot = self.result.clone();
        let Some(store) = DesktopWorkspace::store() else {
            return false;
        };
        let work = Job::preview(store, card.clone());
        let offline = card.offline;
        let thumbnail = card.thumbnail.clone();
        self.queue.submit(Duration::from_millis(70), move |flag| {
            let mut pixels = None;
            let result = decode(offline, extent, &flag, |original, limit| {
                let image = match work.preview_bytes(original) {
                    Ok(image) => image,
                    Err(-1901) => return 2,
                    Err(_) if original => return 1,
                    Err(_) => return 2,
                };
                if stopped(&flag) {
                    return 2;
                }
                let bytes = if original {
                    image.as_deref()
                } else {
                    thumbnail.as_deref().map(Vec::as_slice)
                }
                .unwrap_or_default();
                let Some(decoded) = decoder(bytes, limit, original) else {
                    return 1;
                };
                if stopped(&flag) {
                    return 2;
                }
                match work.verify_preview(original) {
                    Ok(()) => {
                        pixels = Some(decoded);
                        0
                    }
                    Err(-1901) => 2,
                    Err(_) if original => 1,
                    Err(_) => 2,
                }
            });
            if let Some(kind) = result
                && !stopped(&flag)
            {
                *slot.lock().unwrap() = Some(Completed { pixels, kind });
                wake();
            }
        })
    }
}

impl Library {
    pub fn open_preview(&self, id: Uuid) {
        if self
            .frame()
            .is_none_or(|frame| !frame.lookup(id).is_some_and(|card| card.picture))
        {
            return;
        }
        self.set_selection(Selection::single(Some(id)));
        self.set_preview_id(Some(id));
    }
    pub fn preview_card(&self) -> Option<Arc<Card>> {
        let id = self.preview_id()?;
        self.active_card()
            .filter(|v| v.picture && v.key == *id.as_bytes())
    }
    pub fn display_preview(
        &self,
        id: &str,
        extent: f64,
        decoder: Decoder,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<Display> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let card = self.preview_card().filter(|v| v.id == id)?;
        let mut gallery = self.gallery.borrow_mut();
        let mut pixels = None;
        let mut started = false;
        if !gallery.matches(&card) {
            started = gallery.begin(&card, extent, decoder, wake);
            if !started {
                gallery.view.loading = false;
                gallery.view.degraded = true;
            }
        } else {
            let result = gallery.result.lock().unwrap().take();
            if let Some(done) = result {
                gallery.view.loading = false;
                gallery.view.degraded = done.kind != ResultKind::Original;
                if done.kind != ResultKind::Unavailable && done.pixels.is_some() {
                    pixels = done.pixels;
                    gallery.view.frame = NEXT.fetch_add(1, Ordering::Relaxed);
                }
            }
            gallery.card = Some(card);
        }
        Some(Display {
            frame: gallery.view.frame,
            loading: gallery.view.loading,
            failed: gallery.view.degraded,
            started,
            pixels,
        })
    }
    pub fn preview_action(&self, op: &str, id: &str, value: &str) -> Option<Effect> {
        let card = self.preview_card().filter(|c| c.id == id)?;
        if op == "preview.retry" {
            self.gallery.take();
            return Some(Effect::Project);
        }
        let action = {
            let gallery = self.gallery.borrow();
            if !gallery.matches(&card) {
                return None;
            }
            gallery.view.action(op, value)
        };
        Some(match action {
            Action::Close => {
                self.set_preview_id(None);
                Effect::Project
            }
            Action::Previous | Action::Next => {
                let backwards = action == Action::Previous;
                match self.frame()?.step(&card.key, backwards) {
                    Step::Show(key) => {
                        self.open_preview(Uuid::from_bytes(key));
                        Effect::Project
                    }
                    Step::Seek => Effect::Seek(backwards),
                    Step::Unchanged => return None,
                }
            }
            Action::Edit => Effect::Edit,
            Action::Pin => Effect::Pin,
            Action::Copy => Effect::Copy,
            Action::Export => Effect::Export,
            Action::None => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_during_png_decode_releases_the_job_and_never_publishes_late_pixels() {
        use crate::{images::publication::Render, library::new_record_id};
        use andthen_core::browse::navigation::{Mode, Section};
        use andthen_storage::live::Live;
        use std::{io::Cursor, sync::mpsc, time::Instant};

        const TIMEOUT: Duration = Duration::from_secs(10);
        // Decoder is a function pointer. Hold the real decoded allocation across
        // cancellation, then return it to the production worker's revision gate.
        struct Gate {
            ready: mpsc::Sender<usize>,
            resume: mpsc::Receiver<()>,
        }
        static GATE: Mutex<Option<Gate>> = Mutex::new(None);
        fn gated(bytes: &[u8], edge: u32, original: bool) -> Option<Pixels> {
            assert!(original && edge == 2048);
            let frame = crate::local::decode(bytes).unwrap().into_rgba8();
            let (width, height) = frame.dimensions();
            let bgra = frame.into_raw();
            let gate = GATE.lock().unwrap().take().unwrap();
            gate.ready.send(bgra.len()).unwrap();
            gate.resume.recv_timeout(TIMEOUT).unwrap();
            Some(Pixels {
                width,
                height,
                bgra,
            })
        }
        let root = std::env::temp_dir().join(format!("andthen-preview-{}", Uuid::new_v4()));
        let store = Live::open(&root, false, 1 << 24).unwrap();
        let owner = DesktopWorkspace::isolated(store.clone());
        let library = DesktopWorkspace::library().unwrap();
        let id = new_record_id();
        let key = Uuid::parse_str(&id).unwrap();
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::new(2048, 1024)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let (_, thumbnail) = crate::local::preview(&crate::local::decode(&png).unwrap()).unwrap();
        Render::import(
            id.clone(),
            "preview.png".into(),
            "2048 × 1024".into(),
            &png,
            &thumbnail,
        )
        .publish(&store)
        .unwrap();
        library.local_dates(|_| Default::default(), |_, _| 0.);
        library.visit(Section::Library, Some(key));
        let ready = library
            .request_page(store, Mode::Refresh, false)
            .unwrap()
            .unwrap();
        assert!(
            library
                .accept_page(ready.recv_blocking().unwrap())
                .unwrap()
                .accepted
        );
        for close_page in [false, true] {
            let (ready, bytes) = mpsc::channel();
            let (resume, gate) = mpsc::channel();
            *GATE.lock().unwrap() = Some(Gate {
                ready,
                resume: gate,
            });
            let (wake, notification) = mpsc::channel();
            library.open_preview(key);
            let first = library
                .display_preview(&id, 2048., gated, move || wake.send(()).unwrap())
                .unwrap();
            assert!(first.started && first.loading);
            let slot = Arc::downgrade(&library.gallery.borrow().result);
            assert_eq!(bytes.recv_timeout(TIMEOUT).unwrap(), 8 * 1024 * 1024);
            let repeated = library
                .display_preview(&id, 2048., gated, || panic!("duplicate decode"))
                .unwrap();
            assert!(!repeated.started && repeated.loading && repeated.pixels.is_none());
            if close_page {
                library.close_page();
            } else {
                assert_eq!(
                    library.preview_action("preview.close", &id, ""),
                    Some(Effect::Project)
                );
            }
            assert_eq!(slot.strong_count(), 1);
            resume.send(()).unwrap();
            assert_eq!(
                notification.recv_timeout(TIMEOUT),
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
            let deadline = Instant::now() + TIMEOUT;
            while slot.strong_count() != 0 {
                assert!(
                    Instant::now() < deadline,
                    "late decoder still owns the result slot"
                );
                std::thread::yield_now();
            }
            assert!(library.preview_card().is_none());
            assert!(library.gallery.borrow().result.lock().unwrap().is_none());
            println!(
                "H6 close_page={close_page} decoded 8388608 bytes, no wake or remaining job slot"
            );
        }
        drop(library);
        drop(owner);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unavailable_original_falls_back_but_deleted_and_cancelled_never_do() {
        let stop = AtomicBool::new(false);
        let mut reads = vec![];
        let kind = decode(false, 1600., &stop, |original, edge| {
            reads.push((original, edge));
            u8::from(original)
        });
        assert_eq!(kind, Some(ResultKind::Thumbnail));
        assert_eq!(reads, [(true, 2048), (false, 960)]);
        assert_eq!(
            decode(false, 8192., &stop, |original, edge| {
                assert!(original);
                assert_eq!(edge, 3072);
                2
            }),
            Some(ResultKind::Unavailable)
        );
        assert_eq!(
            decode(true, 1600., &stop, |original, _| {
                assert!(!original);
                0
            }),
            Some(ResultKind::Thumbnail)
        );
        assert_eq!(
            decode(false, 0., &stop, |original, edge| {
                assert!(original);
                assert_eq!(edge, 1536);
                stop.store(true, Ordering::Release);
                1
            }),
            None
        );
        assert_eq!(decode(false, 0., &stop, |_, _| unreachable!()), None);
    }

    #[test]
    fn only_a_matching_full_resolution_receipt_allows_delivery() {
        let mut view = View {
            frame: 901,
            visible: true,
            ..View::default()
        };
        assert_eq!(view.action("preview.edit", "901"), Action::Edit);
        assert_eq!(view.action("preview.copy", "900"), Action::None);
        view.degraded = true;
        assert_eq!(view.action("preview.copy", "901"), Action::None);
        assert_eq!(view.action("preview.next", "901"), Action::Next);
        view.degraded = false;
        view.loading = true;
        assert_eq!(view.action("preview.pin", "901"), Action::None);
        assert_eq!(view.action("preview.close", ""), Action::Close);
        assert_eq!(View::default().action("preview.export", "0"), Action::None);
    }
}
