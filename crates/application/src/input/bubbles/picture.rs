//! Resolve one frozen image on a worker, then verify the same surface, row,
//! revision and protection layer before handing it to a pin or Vision.
use super::*;
use crate::{
    input::{history::browser, monitor::NativeSnapshot},
    workspace::jobs,
};
use std::sync::Arc;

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
    if op == "pin" {
        let Ok(read) = ClipboardFrame::selection_job(token) else {
            driver.alert(-602);
            return;
        };
        driver.state.picture.set(token);
        let d = driver.clone();
        if !jobs::task(async move {
            let result = async {
                let selection = runtime.spawn_blocking(read).await.ok()?.ok()?;
                if !source.current(&d, token, &frame) || d.state.picture.get() != token {
                    return None;
                }
                DesktopWorkspace::application()?
                    .pin_selection(selection)
                    .ok()?
                    .mounted()
                    .await
                    .ok()
            }
            .await;
            if d.state.picture.get() == token {
                d.state.picture.set(0);
                if source.current(&d, token, &frame) {
                    if result.is_some() {
                        d.close();
                    } else {
                        d.alert(-602);
                    }
                }
            }
            Ok(())
        }) {
            driver.state.picture.set(0);
            driver.alert(-602);
        }
        return;
    }
    let qr = op == "qr";
    let load = (!frame.ephemeral).then(|| ClipboardFrame::picture_job(token));
    let grant = frame.transient.as_ref().and_then(Transient::grant);
    if load.is_none() && !grant.as_ref().is_some_and(|grant| grant.can_recognize()) {
        driver.alert(-602);
        return;
    };
    driver.state.picture.set(token);
    let d = driver.clone();
    if !jobs::task(async move {
        let loaded = runtime
            .spawn_blocking(move || {
                if let Some(load) = load {
                    return load?();
                }
                let (bytes, masks) = composite(snapshot.ok_or(-602)?)?;
                Ok(crate::capture::recognition::Still::clipboard(
                    bytes,
                    masks,
                    None,
                    grant.ok_or(-602)?,
                ))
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
        let image = match loaded {
            Ok(v) => v,
            Err(code) => {
                d.alert(code);
                return Ok(());
            }
        };
        if !image.current() {
            d.alert(-602);
            return Ok(());
        }
        let opened = d.board.recognize(image, qr);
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
