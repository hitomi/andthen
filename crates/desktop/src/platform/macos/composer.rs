//! Native QR destinations. The GPUI editor invalidates a pending save on any
//! change to the actual artwork, independently of caret / focus changes.
use super::{Request, System, popup::native, send};
use crate::platform::ImageOutput;
use andthen_application::{
    input::{output::CopyIntent, paste::native::copy_temporary_image},
    pages::delivery::media::Output,
};
use block2::RcBlock;
use gpui::{AnyWindowHandle, App, AsyncApp, Window};
use gpui_component::{WindowExt, notification::Notification};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSModalResponseOK, NSSavePanel};
use objc2_foundation::{NSArray, NSData, NSString};
use objc2_uniform_type_identifiers::UTTypePNG;
use std::cell::Cell;

#[derive(Clone, Copy)]
struct Editor {
    owner: AnyWindowHandle,
    number: isize,
    paste: Option<u64>,
    revision: u64,
}

thread_local! {
    static EDITOR: Cell<Option<Editor>> = const {Cell::new(None)};
}

pub fn qr_window(w: &Window) {
    super::paste::qr_window(w);
    EDITOR.set(native(w).map(|parent| Editor {
        owner: w.window_handle(),
        number: parent.windowNumber(),
        paste: None,
        revision: 0,
    }));
}

pub fn qr_state(paste: Option<u64>, revision: u64) {
    EDITOR.set(EDITOR.get().filter(|_| revision != 0).map(|editor| Editor {
        paste,
        revision,
        ..editor
    }));
}

pub(super) fn focused(token: u64) -> bool {
    token != 0
        && MainThreadMarker::new()
            .and_then(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).keyWindow())
            .is_some_and(|window| target(window.windowNumber()) == Some(token))
}

pub(super) fn target(number: isize) -> Option<u64> {
    EDITOR
        .get()
        .filter(|e| e.number == number)
        .and_then(|e| e.paste)
}

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

pub(super) struct Delivery {
    editor: Editor,
    image: Vec<u8>,
}

impl ImageOutput for System {
    fn save(&self, image: Vec<u8>) -> Result<(), String> {
        if let Some(editor) = EDITOR.get().filter(|editor| editor.revision != 0)
            && send(Request::Export(Delivery { editor, image }))
        {
            return Ok(());
        }
        Err(label("二维码窗口不可用。", "QR window unavailable.").to_owned())
    }
}

impl Editor {
    fn current(&self) -> bool {
        EDITOR
            .get()
            .is_some_and(|active| active.owner == self.owner && active.revision == self.revision)
    }

    async fn save(self, image: Vec<u8>, cx: &mut AsyncApp) -> bool {
        save_png(self.owner, image, || self.current(), cx).await
    }
}

pub(super) fn pin_output(
    parent: AnyWindowHandle,
    image: Vec<u8>,
    copy: Option<CopyIntent>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        if let Some(intent) = copy {
            if parent.update(cx, |_, _, _| ()).is_ok() {
                let receipt = copy_temporary_image(Output::generated(image), None, intent);
                let _ = parent.update(cx, |_, w, cx| {
                    crate::platform::show_copy(Some(receipt), w, cx)
                });
            }
        } else if !save_png(parent, image, || true, cx).await {
            cx.update(|cx| {
                crate::feedback::show(
                    label("图片保存失败。", "Unable to save the image.").into(),
                    cx,
                )
            });
        }
    })
    .detach();
}

async fn save_png(
    owner: AnyWindowHandle,
    image: Vec<u8>,
    current: impl FnOnce() -> bool,
    cx: &mut AsyncApp,
) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Ok(Some(parent)) = owner.update(cx, |_, w, _| native(w)) else {
        return false;
    };
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(&NSString::from_str(&crate::platform::output_name(true)));
    // SAFETY: immutable UniformTypeIdentifiers PNG constant.
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypePNG }]));
    let (tx, rx) = async_channel::bounded(1);
    let done = RcBlock::new(move |response| {
        let _ = tx.try_send(response);
    });
    panel.beginSheetModalForWindow_completionHandler(&parent, &done);
    drop(done);
    if rx.recv().await.ok() != Some(NSModalResponseOK)
        || !current()
        || owner.update(cx, |_, _, _| ()).is_err()
    {
        return true;
    }
    let Some(url) = panel.URL() else { return false };
    cx.background_executor()
        .spawn(async move { NSData::with_bytes(&image).writeToURL_atomically(&url, true) })
        .await
}

impl Delivery {
    pub(super) fn start(self, cx: &mut App) {
        let Self { editor, image } = self;
        cx.spawn(async move |cx| {
            if !editor.current() || editor.owner.update(cx, |_, _, _| ()).is_err() {
                return;
            }
            if editor.save(image, cx).await {
                return;
            }
            let error = label("无法保存图片。", "Could not save image.");
            let _ = editor.owner.update(cx, |_, w, cx| {
                w.push_notification(Notification::error(error), cx)
            });
        })
        .detach();
    }
}
