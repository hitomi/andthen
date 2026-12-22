//! Live capture is independent of a frozen-screen crop. The macOS adapter
//! lends a CGImage from the exact SCK owner. Rust performs encoding and
//! releases the acquisition through the screenshot publication receipt.
use super::super::recording::frame::Frame;
use super::{
    Application, CAMERA, CStr, DesktopWorkspace, Device, Lease, Rc, RefCell, Weak, c_char, c_void,
};
use crate::{capture::stage, library::label};
use andthen_application::capture::scene::freeze::window::WindowShot;
use andthen_core::Point;
use std::sync::Arc;

struct Pending {
    ticket: u64,
    app: Weak<Application>,
    shot: Rc<WindowShot>,
    camera: Device,
}
thread_local! {static PENDING:RefCell<Option<Rc<Pending>>>=const{RefCell::new(None)};}
pub(super) fn cancel(scene: &Lease) {
    let old = PENDING.with_borrow_mut(|p| p.take_if(|job| job.shot.scene().same(scene)));
    if let Some(job) = old {
        (job.camera.cancel)(job.ticket)
    }
}
impl Pending {
    fn current(&self) -> bool {
        self.app.upgrade().is_some_and(|owner| {
            DesktopWorkspace::application().is_some_and(|app| Rc::ptr_eq(&app, &owner))
        })
    }
    fn failed(&self, detail: &str) {
        if !self.shot.pending() {
            return;
        }
        let changed = super::stale();
        if !self.shot.recover() {
            return;
        }
        if !self.current() {
            stage::close(self.shot.scene());
            return;
        }
        if changed {
            // WindowShot is admitted only on a blank, canvas-free desktop.
            // A selected document is recovered on the surviving display instead.
            stage::close(self.shot.scene());
            if self.current() {
                super::refreeze();
            }
        } else {
            stage::recover_window(self.shot.scene());
            stage::feedback(
                self.shot.scene(),
                Some(if detail.is_empty() {
                    label(
                        "实时截窗失败，请重试或松开空格键使用冻结画面。",
                        "Window capture failed. Try again or release Space to use the frozen image.",
                    )
                } else {
                    detail
                }),
                false,
            );
        }
    }
}

fn app() -> Option<gpui::AsyncApp> {
    super::super::PASTE_APP.with(|s| s.get().cloned())
}

pub(crate) fn capture_window(scene: &Lease) {
    let Some(camera) = CAMERA.get() else {
        return;
    };
    let (Some(cx), Some(workspace)) = (app(), DesktopWorkspace::application()) else {
        return;
    };
    let Some(shot) = WindowShot::begin(scene, crate::platform::copy_intent) else {
        stage::feedback(
            scene,
            Some(label(
                "请按住空格键单击可吸附的窗口。",
                "Hold Space and click a window.",
            )),
            false,
        );
        return;
    };
    let pending = Rc::new(Pending {
        ticket: super::next_ticket(),
        camera,
        app: Rc::downgrade(&workspace),
        shot: Rc::new(shot),
    });
    let weak = Rc::downgrade(&pending);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(WindowShot::PROGRESS_AFTER)
            .await;
        if let Some(job) = weak
            .upgrade()
            .filter(|job| job.current() && job.shot.pending())
        {
            stage::feedback(
                job.shot.scene(),
                Some(label(
                    "正在截取实时窗口… 按 Esc 取消",
                    "Capturing window… Press Esc to cancel",
                )),
                true,
            );
        }
    })
    .detach();
    stage::feedback(scene, None, false);
    if !pending.shot.pending() {
        return;
    }
    let target = &pending.shot;
    PENDING.replace(Some(pending.clone()));
    (camera.window)(pending.ticket, target.id, target.owner);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_capture_pixels(
    ticket: u64,
    image: *const c_void,
    detail: *const c_char,
) {
    let Some(job) = PENDING.with_borrow_mut(|p| p.take_if(|j| j.ticket == ticket)) else {
        return;
    };
    if !job.current() || image.is_null() {
        // SAFETY: Swift lends this localized error only for the callback.
        let message = if detail.is_null() {
            ""
        } else {
            unsafe { CStr::from_ptr(detail) }
                .to_str()
                .unwrap_or_default()
        };
        return job.failed(message);
    }
    if !job.shot.acquired() {
        return;
    }
    let Some(cx) = app() else {
        return job.failed("");
    };
    // SAFETY: SCK's immutable CGImage is retained here before the callback returns.
    let Some(frame) = (unsafe { Frame::retain(image) }) else {
        return job.failed("");
    };
    cx.spawn(async move |cx| {
        let encoded = cx
            .background_executor()
            .spawn(async move { frame.pixels::<Arc<[u8]>>() })
            .await;
        let Some((width, height, png)) = encoded.filter(|_| job.current()) else {
            return job.failed("");
        };
        let Some(publication) = job.shot.encoded() else {
            return;
        };
        let visible = stage::thumbnail_visible(job.shot.display);
        stage::pause(job.shot.scene());
        let thumbnail = stage::Thumbnail {
            visible,
            display: job.shot.display,
            source: job.shot.source,
            pixels: Point::new(width.into(), height.into()),
            seconds: 5.,
            motion: cx.update(|cx| !cx.reduce_motion()),
        };
        if !job.current() {
            if job.shot.finish() {
                stage::close(job.shot.scene())
            }
            return;
        }
        if !stage::publish(job.shot.clone(), publication, thumbnail, png) {
            cx.update(|cx| {
                crate::feedback::show(
                    label("未连接资料库。", "The library isn’t connected.").into(),
                    cx,
                )
            });
        }
    })
    .detach();
}
