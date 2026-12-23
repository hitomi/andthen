//! Pin editors own a Rust document per instance. Color conversion and
//! display profiles are the only device operations.
mod color;
#[cfg(target_os = "macos")]
mod profiles;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Port;
mod editor;

use super::super::label;
use super::{Event, Part, Snapshot, get, os, pins, post, sampling};
use crate::platform::{self, DisplayCopy};
use andthen_application::{
    input::{
        output::{CopyIntent, Receipt},
        paste::native::copy_temporary_image,
    },
    markup::portable::visible_png,
    pages::delivery::media::Output,
    workspace::DesktopWorkspace,
};
use color::Preview;
use editor::Edit;
pub(crate) use editor::{changed_edit, dismiss_edit, finish_edit, sample_edit};
use gpui::{AnyWindowHandle, App, AsyncApp, Task};
#[cfg(target_os = "macos")]
use pins::BytesRef;
use std::cell::{Cell, OnceCell, RefCell};
#[cfg(target_os = "macos")]
use std::ffi::c_void;

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct Port {
    convert: extern "C" fn(
        *const c_void,
        u8,
        BytesRef,
        *mut c_void,
        extern "C" fn(*mut c_void, u32, u32, usize, BytesRef),
    ),
}
thread_local! {
    #[cfg(target_os = "macos")]
    static PORT:Cell<Option<Port>>=const{Cell::new(None)};
    static APP:OnceCell<AsyncApp>=const{OnceCell::new()};
}
pub(super) fn install(cx: &mut App) {
    APP.with(|v| {
        let _ = v.set(cx.to_async());
    });
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn andthen_pin_decoder_bind(port: Port) {
    PORT.set(Some(port));
}

// The probe uses a flat color. Keep the dimensions of the actual decoded
// CGImage so rotating the pin must also replace the rendered texture.
#[cfg(all(feature = "editor-probe", target_os = "macos"))]
pub(super) fn probe_colors() -> impl Drop {
    extern "C" fn convert(
        image: *const c_void,
        mode: u8,
        _: BytesRef,
        context: *mut c_void,
        done: extern "C" fn(*mut c_void, u32, u32, usize, BytesRef),
    ) {
        if mode == 0 {
            use objc2_core_graphics::CGImage;
            // SAFETY: with_image lends the decoded CGImage for this callback.
            let image = unsafe { image.cast::<CGImage>().as_ref() };
            let (w, h) = (CGImage::width(image), CGImage::height(image));
            if !matches!((w, h), (512, 256) | (256, 512)) {
                return;
            }
            let (w, h) = (w as u32, h as u32);
            let pixels = super::probe::pixels(w, h);
            done(context, w, h, w as usize * 4, BytesRef::of(pixels.as_raw()));
        }
    }
    struct Restore(Option<Port>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PORT.set(self.0);
        }
    }
    Restore(PORT.replace(Some(Port { convert })))
}

/// Both clipboard formats come from one decoded frame. File exports need
/// only the PNG. Never forward a pin's original container or metadata.
pub(super) fn prepare(mut image: image::RgbaImage, _copy: bool) -> Option<DisplayCopy> {
    let png = visible_png(&mut image)?;
    #[cfg(windows)]
    let bitmap = _copy.then(|| os::rgba_dib(&image));
    #[cfg(not(windows))]
    let bitmap = None;
    Some(DisplayCopy { png, bitmap })
}

pub(super) fn deliver(
    parent: AnyWindowHandle,
    image: DisplayCopy,
    copy: Option<CopyIntent>,
) -> bool {
    let Some(intent) = copy else {
        return os::save(parent, image.png);
    };
    let message = if !intent.current(&platform::System) {
        label(
            "剪贴板已更新，未覆盖新内容。",
            "Clipboard changed. Kept the newer contents.",
        )
    } else {
        match copy_temporary_image(
            Output::generated(image.png),
            image.bitmap.as_deref(),
            intent,
        ) {
            Receipt::Copied => label("已复制图片", "Image copied"),
            Receipt::Unknown => label(
                "复制结果未知，请先检查剪贴板。",
                "Copy outcome unknown. Check the clipboard.",
            ),
            _ => label("无法写入剪贴板。", "Could not write to clipboard."),
        }
    };
    post(Event::Feedback(message));
    true
}

#[test]
fn copying_and_exporting_a_pin_share_the_visible_full_size_png() {
    let pixels =
        image::RgbaImage::from_raw(3, 1, vec![5, 8, 13, 0, 235, 71, 144, 1, 26, 88, 130, 255])
            .unwrap();
    let file = prepare(pixels.clone(), false).unwrap();
    let copy = prepare(pixels, true).unwrap();
    assert!(file.bitmap.is_none());
    assert_eq!(copy.png, file.png);
    let decoded = image::load_from_memory(&copy.png).unwrap().into_rgba8();
    assert_eq!(decoded.dimensions(), (3, 1));
    assert_eq!(
        decoded.as_raw(),
        &[0, 0, 0, 0, 235, 71, 144, 1, 26, 88, 130, 255]
    );
    #[cfg(windows)]
    assert_eq!(copy.bitmap.unwrap(), os::rgba_dib(&decoded));
    #[cfg(not(windows))]
    assert!(copy.bitmap.is_none());
}

pub(super) struct Decoder {
    port: Port,
    cx: AsyncApp,
    token: u64,
    owner: String,
    parent: AnyWindowHandle,
    pub state: RefCell<Snapshot>,
    pub(super) sampling: sampling::Panel,
    edit: RefCell<Option<std::rc::Rc<Edit>>>,
    opening: Cell<bool>,
    color: Preview,
}
impl Decoder {
    pub fn new(w: &gpui::Window, token: u64, owner: &str) -> Option<Self> {
        let parent = w.window_handle();
        let result = Self {
            #[cfg(target_os = "macos")]
            port: PORT.get()?,
            #[cfg(windows)]
            port: Port,
            cx: APP.with(|cx| cx.get().cloned())?,
            owner: owner.into(),
            token,
            parent,
            state: RefCell::new(Snapshot {
                title: pins::title(owner)?,
                ..Default::default()
            }),
            sampling: sampling::Panel::new(token, owner, parent),
            edit: Default::default(),
            opening: Cell::new(false),
            color: Preview::default(),
        };
        result.render();
        Some(result)
    }
    pub(super) fn output(&self, image: &pins::ImageSource, copy: bool) -> bool {
        let Some(generation) = DesktopWorkspace::generation() else {
            return false;
        };
        let intent = copy.then(platform::copy_intent);
        let (port, parent) = (self.port, self.parent);
        let pixels = image.pixels();
        self.cx
            .spawn(async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { prepare(color::composite(port, &pixels)?, copy) })
                    .await;
                if DesktopWorkspace::generation() == Some(generation)
                    && !result.is_some_and(|image| deliver(parent, image, intent))
                {
                    post(Event::Feedback(label(
                        "无法输出贴图。",
                        "Could not output the pinned image.",
                    )));
                }
            })
            .detach();
        true
    }
    pub(super) fn turn(&self, direction: pins::Direction) {
        if self.opening.get() || self.edit.borrow().is_some() {
            super::Display::unfinished_annotation();
            return;
        }
        let failure = || {
            post(Event::Feedback(label(
                "无法变换贴图方向。",
                "Could not change the pin orientation.",
            )))
        };
        let token = self.token;
        if pins::orient(&self.owner, direction, move |success| {
            let Some(display) = get(token) else { return };
            let Some(decoder) = display.decoder.get() else {
                return;
            };
            if success {
                crate::recognition::pin_changed(&display.owner);
                decoder.sampling.reoriented();
                decoder.state.borrow_mut().ready = false;
                decoder.render();
            } else {
                failure();
            }
            post(Event::Update(token));
        }) {
            self.sampling.invalidate();
            crate::recognition::pin_changed(&self.owner);
        } else {
            failure();
        }
    }
    pub fn invoke(&self, op: &str, id: &str, value: &str) -> bool {
        if op == "beginSample" {
            // Detaching the previous inspector can reenter the editor.
            if !self.checkpoint() {
                return false;
            }
            self.profiles();
        }
        if let Some(done) = self.sampling.invoke(op, id, value) {
            if done && op == "endSample" {
                self.clear_samples()
            }
            return done;
        }
        match op {
            "edit" => self.open_editor(),
            "effect" | "gray" => self.effect(op, id),
            _ => false,
        }
    }
    pub fn project(&self, part: Part, s: &mut Snapshot) {
        let state = self.state.borrow();
        s.editing |= state.editing || self.opening.get();
        s.title = state.title.clone();
        s.effect = state.effect.clone();
        s.image = state.image;
        s.issue = state.issue.clone();
        s.ready = state.ready;
        if matches!(part, Part::Menu | Part::Colors) {
            s.profile = state.profile.clone();
            s.profiles = state.profiles.clone();
        }
        drop(state);
        self.sampling.project(part, s);
    }
    pub fn expire_lens(&self, epoch: u64) -> bool {
        self.sampling.expire_lens(epoch)
    }
    pub fn lens(&self) -> Option<andthen_core::Point> {
        self.sampling.lens()
    }
    pub fn inspect(&self) -> bool {
        self.sampling.inspect()
    }
}
