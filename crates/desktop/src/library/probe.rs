//! One cancellable hint for the selected composite, independent of platform.
//! Neither the Vision adapter nor the Windows decoder owns the selection.
use super::Snapshot;
use andthen_application::pages::{Library, probe::Hint};
use gpui::{AsyncApp, Task};
use std::{cell::RefCell, rc::Rc, time::Duration};

thread_local! {
    static JOB:RefCell<Option<Task<()>>>=const{RefCell::new(None)};
}

pub(crate) fn cancel() {
    JOB.with_borrow_mut(|job| job.take());
}

pub(crate) fn update(
    library: &Rc<Library>,
    data: &mut Snapshot,
    cx: &AsyncApp,
    refresh: fn(&mut AsyncApp),
) {
    let token = match library.code_hint() {
        Hint::Idle => return,
        Hint::Cancel => return cancel(),
        Hint::Detected(id) => {
            data.detected_code = id;
            return;
        }
        Hint::Inspect(token) => token,
    };
    cancel();
    let weak = Rc::downgrade(library);
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(400))
            .await;
        let Some(reader) = weak.upgrade().and_then(|lib| lib.probe_reader(token)) else {
            return;
        };
        let Some(input) = cx
            .background_executor()
            .spawn(async move { reader.load() })
            .await
        else {
            return;
        };
        if !weak.upgrade().is_some_and(|lib| lib.probe_active(token)) {
            return;
        }
        if crate::recognition::probe_pixels(input.pixels(), input.markup()).await == Some(true)
            && cx
                .background_executor()
                .spawn(async move { input.validate() })
                .await
            && weak.upgrade().is_some_and(|lib| lib.mark_code(token))
        {
            refresh(cx)
        }
    });
    JOB.with_borrow_mut(|job| job.replace(task));
}
