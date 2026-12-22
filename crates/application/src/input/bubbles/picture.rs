//! Resolve one frozen image on a worker, then verify the same surface, row,
//! revision and protection layer before handing it to a pin or Vision.
use super::*;
use crate::{
    input::{history::browser, monitor::NativeSnapshot},
    pins::registry::managed,
    workspace::jobs,
};
use std::sync::Arc;
use uuid::Uuid;

pub(super) enum Source {
    History(String),
    Peek,
    Special,
}
impl Source {
    fn current(&self, driver: &Rc<Driver>, token: u64, frame: &ClipboardFrame) -> bool {
        bind(driver).is_some()
            && DesktopWorkspace::worker_token() == Some(frame.session)
            && match self {
                Self::History(key) => browser::image_token(key) == Some(token),
                Self::Peek => andthen_peek_selected(token),
                Self::Special => driver.state.frame.get() == token,
            }
            && frame.bubble_valid()
    }
}

type Image = (Arc<[u8]>, Option<Arc<[u8]>>);
fn composite(snapshot: NativeSnapshot) -> Result<Image, i32> {
    let NativeSnapshot::Image { data, masks, .. } = snapshot else {
        return Err(-602);
    };
    Ok((Arc::from(data.as_slice()), masks.map(Arc::from)))
}
pub(super) fn pin(snapshot: NativeSnapshot) -> bool {
    composite(snapshot).is_ok_and(|(pixels, masks)| managed::image_with_markup(pixels, masks))
}

pub fn history_image(op: &str, key: &str) -> bool {
    if !matches!(op, "pin" | "ocr" | "qr") {
        return false;
    }
    let Some(token) = browser::image_token(key) else {
        return true;
    };
    launch(token, Source::History(key.to_owned()), op);
    true
}

pub(super) fn launch(token: u64, source: Source, op: &str) {
    let Some(driver) = driver() else { return };
    let Some(frame) = ClipboardFrame::get(token).filter(|f| f.image.is_some()) else {
        return;
    };
    if !source.current(&driver, token, &frame) || driver.state.picture.get() == token {
        return;
    }
    let Some(runtime) = jobs::runtime() else {
        driver.alert(-602);
        return;
    };
    let snapshot = if frame.ephemeral {
        driver.state.snapshot.borrow().clone()
    } else {
        None
    };
    let pin = op == "pin";
    let qr = op == "qr";
    driver.state.picture.set(token);
    let d = driver.clone();
    if !jobs::task(async move {
        let frozen = frame.clone();
        let loaded = runtime
            .spawn_blocking(move || {
                if frozen.ephemeral {
                    return composite(snapshot.ok_or(-602)?);
                }
                let (bytes, masks) = frozen.load_picture()?;
                Ok((bytes.into(), masks.map(Arc::from)))
            })
            .await
            .unwrap_or(Err(-602));
        if d.state.picture.get() != token {
            return Ok(());
        }
        d.state.picture.set(0);
        if !source.current(&d, token, &frame) {
            return Ok(());
        }
        let (bytes, masks) = match loaded {
            Ok(v) if frame.ephemeral || frame.pixels_current() => v,
            other => {
                d.alert(other.err().unwrap_or(-14));
                return Ok(());
            }
        };
        if !pin
            && !qr
            && (DesktopWorkspace::application()
                .is_none_or(|app| !app.tasks.recognition_grant().valid())
                || (frame.ephemeral
                    && frame
                        .transient
                        .as_ref()
                        .and_then(Transient::recognition)
                        .is_none_or(|grant| !grant.valid())))
        {
            d.alert(-602);
            return Ok(());
        }
        let opened = if pin {
            let (sender, mounted) = async_channel::bounded(1);
            d.state.picture.set(token);
            let done = Box::new(move |painted| {
                let _ = sender.try_send(painted);
            });
            let queued = if frame.ephemeral {
                managed::from_clipboard(bytes, masks, Some(done))
            } else {
                managed::from_library(Uuid::from_bytes(frame.id), bytes, None, masks, false, done)
            };
            let displayed = queued && mounted.recv().await == Ok(true);
            if d.state.picture.get() != token {
                return Ok(());
            }
            d.state.picture.set(0);
            displayed
        } else {
            d.board
                .recognize(bytes, masks, (!frame.ephemeral).then(|| frame.clone()), qr)
        };
        if source.current(&d, token, &frame) {
            if opened {
                d.close();
            } else {
                d.alert(-602);
            }
        }
        Ok(())
    }) {
        driver.state.picture.set(0);
        driver.alert(-602);
    }
}
