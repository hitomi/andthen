//! Synthetic OS facts. Timers, copy authorization, history, OCR request,
//! worker, and all UI ownership use the same objects as the desktop.
use super::*;
use andthen_application::{
    images::vision,
    input::{
        bubbles::{self, Activity, Facts, Op, Post, Reading, TargetPort},
        monitor::{Commit, Header, NativeSnapshot},
        output::{CopyIntent, Layout, NativeRead},
    },
    markup,
    workspace::events::Event,
};
use andthen_core::Rect;
use std::{cell::Cell, sync::Arc};

thread_local! {
    static TIMER:RefCell<Option<BackgroundExecutor>>=const {RefCell::new(None)};
    static SCANS:Cell<u32>=const{Cell::new(0)};
    static SAVES:Cell<u32>=const{Cell::new(0)};
    static IMAGE:Cell<Option<Uuid>>=const{Cell::new(None)};
}
pub(super) struct Board {
    sequence: Cell<i64>,
    sample: RefCell<NativeSnapshot>,
    received: Cell<usize>,
}
pub(super) fn rich() -> NativeSnapshot {
    NativeSnapshot::Text {
        text: "alpha※beta".into(),
        rtf: None,
        html: Some("<b>alpha</b>※beta".as_bytes().to_vec()),
    }
}

pub(super) fn picture() -> NativeSnapshot {
    let mut pixels = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_fn(2048, 1024, |x, _| {
        if x < 1024 {
            image::Rgba([0, 0, 0, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        }
    })
    .write_to(&mut pixels, image::ImageFormat::Png)
    .unwrap();
    let masks = markup::flattened(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>version</key><integer>1</integer><key>marks</key><array/>
<key>sealedMasks</key><array><array><array><real>0</real><real>0</real></array>
<array><real>0.5</real><real>1</real></array></array></array></dict></plist>"#,
        2048,
        1024,
    )
    .unwrap();
    NativeSnapshot::Image {
        data: Arc::new(pixels.into_inner()),
        masks: Some(masks),
        preview: |bytes| Some(("2048 × 1024".into(), bytes.to_vec())),
    }
}

impl TargetPort for Board {
    fn target(&self, _: Op, _: u64, _: i64) -> Option<Reading> {
        Some(Reading {
            facts: Facts {
                pid: 54321,
                anchor: Rect::new(290., 300., 0., 22.),
                current: true,
                located: true,
                ..Default::default()
            },
            app: Some("Synthetic".into()),
            bundle: Some("org.synthetic".into()),
            text: Some("not the copied text".into()),
            ..Default::default()
        })
    }
    fn post(&self, _: u64, copy: bool, _: bool, proof: &dyn Fn() -> bool) -> Post {
        assert!(copy && proof());
        self.sequence.set(self.sequence.get() + 1);
        Post::Ok
    }
}
impl bubbles::Reader for Board {
    fn activity(&self) -> Activity {
        Activity {
            pid: 54321,
            bundle: Some("org.synthetic".into()),
            generation: self.sequence.get(),
            pressed: false,
        }
    }
    fn authorized(&self, id: Option<&str>) -> bool {
        id == Some("org.synthetic")
    }
    fn displays(&self) -> (Vec<Rect>, Vec<Rect>) {
        let display = Rect::new(0., 0., 1080., 720.);
        (vec![display], vec![display])
    }
    fn editor(&self, _: i64) -> Option<bubbles::surface::Editor> {
        None
    }
    fn control(&self, _: Option<&str>, _: &str) {
        panic!("unexpected preference request")
    }
    fn position(&self) -> Rect {
        Rect::new(290., 300., 0., 22.)
    }
    fn generation(&self) -> Option<i64> {
        Some(self.sequence.get())
    }
    fn header(&self) -> Option<Header> {
        Some(Header {
            markers: ["org.synthetic".into()].into(),
            ..Default::default()
        })
    }
    fn read(&self) -> Result<NativeRead, bubbles::ReadError> {
        self.received.set(self.received.get() + 1);
        let material = self.sample.borrow().clone();
        let positions = Layout::Mac
            .positions(match &material {
                NativeSnapshot::Group(items) => items,
                item => std::slice::from_ref(item),
            })
            .unwrap();
        Ok(NativeRead {
            material,
            positions,
        })
    }
}

fn recognize(pixels: Vec<u8>, seal: Option<Arc<[u8]>>, done: vision::Completion) -> vision::Cancel {
    let NativeSnapshot::Image { data, masks, .. } = picture() else {
        unreachable!()
    };
    assert_eq!(data.as_slice(), pixels);
    assert_eq!(seal.as_deref(), masks.as_deref());
    let regions = markup::recognition_masks(seal.as_deref(), 2048, 1024).unwrap();
    assert_eq!(regions, vec![Rect::new(0., 0., 1024., 1024.)]);
    SCANS.set(SCANS.get() + 1);
    let visible = [(12., "excluded"), (1536., "visible")]
        .into_iter()
        .filter(|(x, _)| !regions.iter().any(|r| r.x <= *x && *x < r.right()))
        .map(|(_, s)| s)
        .collect::<String>();
    done(Ok(visible.into()));
    Box::new(|| {})
}

impl Board {
    pub(super) fn start(cx: &AsyncApp) -> Rc<Self> {
        let app = DesktopWorkspace::application().unwrap();
        assert!(app.receive(Event::AcceptHistory, |_, _| true));
        app.tasks.connect(andthen_application::operations::Devices {
            video: None,
            clipboard_layout: andthen_application::input::output::Layout::Mac,
            codes: None,
            recognize,
            copy_intent: || CopyIntent::issue(None),
            write: |_, _, _| panic!("unexpected clipboard write"),
        });
        let board = Rc::new(Self {
            sequence: Cell::new(710),
            sample: RefCell::new(rich()),
            received: Cell::new(0),
        });
        TIMER.replace(Some(cx.background_executor().clone()));
        let screens = Rc::new(crate::quick::palette::Windows {
            observe: |_, _, _| {},
            feedback: |e| panic!("test device: {e}"),
        });
        let clock: bubbles::Clock = |ms| {
            TIMER.with_borrow(|t| {
                Box::pin(t.as_ref().unwrap().timer(Duration::from_millis(ms.into())))
            })
        };
        assert!(bubbles::start(
            board.clone(),
            board.clone(),
            710,
            clock,
            screens.clone()
        ));
        assert!(!bubbles::start(
            board.clone(),
            board.clone(),
            710,
            clock,
            screens
        ));
        app.clipboard(710).on_commit(Some(|notice| match notice {
            Commit::Failed(code) => panic!("history commit failed {code}"),
            Commit::Saved { scan, .. } => {
                SAVES.set(SAVES.get() + 1);
                if let Some(scan) = scan.unwrap() {
                    IMAGE.set(Some(scan.id))
                }
            }
        }));
        board
    }

    pub(super) async fn copy(&self, cx: &AsyncApp, material: NativeSnapshot) -> AnyWindowHandle {
        let group = matches!(material, NativeSnapshot::Group(_));
        let previous = crate::quick::active::probe_copy_window(group).map(|(id, _)| id);
        let before = self.received.get();
        let saves = SAVES.get();
        BUTTONS.with_borrow_mut(|buttons| buttons.retain(|(_, key), _| key != "process-quick"));
        self.sample.replace(material);
        assert!(bubbles::shortcut("special", None));
        let handle = wait(cx, "dedicated-copy toolbar", || {
            // A retiring window may redraw between the shortcut and the new read.
            let (id, window) = crate::quick::active::probe_copy_window(group)?;
            if previous == Some(id) || self.received.get() == before {
                return None;
            }
            BUTTONS.with_borrow(|buttons| {
                buttons
                    .contains_key(&(window.window_id(), "process-quick".into()))
                    .then_some(window)
            })
        })
        .await;
        assert_eq!(self.received.get(), before + 1);
        wait(cx, "dedicated copy history receipt", || {
            (SAVES.get() > saves).then_some(())
        })
        .await;
        handle
    }
    pub(super) fn picture_id(&self) -> Uuid {
        IMAGE.get().unwrap()
    }
    pub(super) fn stop(&self) {
        assert_eq!(SCANS.get(), 2);
        bubbles::stop();
        TIMER.take();
    }
}
