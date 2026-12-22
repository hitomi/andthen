//! Single-use BGRA frames for transparent tools. New publications replace
//! unconsumed frames, so fast pointer updates cannot queue large screenshots.
use gpui::RenderImage;
use std::{cell::RefCell, collections::HashMap, sync::Arc};

thread_local! {static PENDING: RefCell<HashMap<(u64,u8),Arc<RenderImage>>> = RefCell::default();}

pub(crate) fn put(token: u64, slot: u8, frame: Arc<RenderImage>) {
    PENDING.with_borrow_mut(|frames| frames.insert((token, slot), frame));
}

pub(crate) fn take(token: u64, slot: u8) -> Option<Arc<RenderImage>> {
    PENDING.with_borrow_mut(|frames| frames.remove(&(token, slot)))
}
pub(crate) fn discard(token: u64) {
    PENDING.with_borrow_mut(|frames| frames.retain(|(id, _), _| *id != token));
}

#[test]
fn replacing_large_frames_and_closing_release_only_the_owned_slots() {
    fn frame() -> Arc<RenderImage> {
        Arc::new(RenderImage::new([image::Frame::new(
            image::RgbaImage::new(2048, 1024),
        )]))
    }
    let first = frame();
    let first_ref = Arc::downgrade(&first);
    put(17, 1, first);
    let next = frame();
    let next_ref = Arc::downgrade(&next);
    put(17, 1, next);
    assert_eq!(first_ref.strong_count(), 0);
    let lent = take(17, 1).unwrap();
    assert!(take(17, 1).is_none());
    let latest = frame();
    let latest_ref = Arc::downgrade(&latest);
    put(17, 2, latest);
    put(18, 1, frame());
    discard(17);
    assert_eq!(latest_ref.strong_count(), 0);
    assert_eq!(next_ref.strong_count(), 1);
    drop(lent);
    assert_eq!(next_ref.strong_count(), 0);
    assert!(take(18, 1).is_some());
    PENDING.with_borrow(|frames| assert!(frames.is_empty()));
}
