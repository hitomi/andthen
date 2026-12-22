//! The source can be an external app. Anchor the passive popup in the same
//! desktop coordinates used by selection and keep the anchor across streaming
//! updates, even when the mouse has moved to another display.
use super::{
    pin_panel::{self, Panel},
    scan,
};
use andthen_core::{
    Rect,
    input::placement::{Metrics, andthen_input_panel},
};
use gpui::{App, Window};
use std::cell::RefCell;

#[derive(Clone)]
struct Tip {
    token: u64,
    panel: Panel,
    anchor: Rect,
}

thread_local! {
    static TIP: RefCell<Option<Tip>> = const {RefCell::new(None)};
}

pub(crate) fn attach(token: u64, w: &Window, cx: &mut App, width: f32, height: f32) -> bool {
    let Some(panel) = Panel::attach(w, 97) else {
        return false;
    };
    let anchor = crate::script::anchor(token)
        .map(|[x, y, width, height]| Rect::new(x, y, width, height))
        .unwrap_or_else(|| {
            let p = pin_panel::mouse();
            Rect::new(p.x, p.y, 1., 1.)
        });
    TIP.set(Some(Tip {
        token,
        panel,
        anchor,
    }));
    cx.spawn(async move |_| {
        if let Some(tip) = get(token) {
            tip.place(width, height);
            tip.panel.show(true, 1., false, false);
        }
    })
    .detach();
    true
}

fn get(token: u64) -> Option<Tip> {
    TIP.with_borrow(|v| v.as_ref().filter(|t| t.token == token).cloned())
}

pub(crate) fn closed(token: u64) {
    TIP.with_borrow_mut(|v| v.take_if(|t| t.token == token));
}

pub(super) fn outside(hwnd: isize) {
    // Non-activating popups do not necessarily see a focus transition.
    if let Some(token) = TIP.with_borrow(|v| {
        let tip = v.as_ref()?;
        (tip.panel.screen_id()? as isize != hwnd).then_some(tip.token)
    }) {
        crate::overlay::outside(token);
    }
    crate::pin::managed::outside_all(hwnd);
}

pub(crate) fn resize(token: u64, width: f32, height: f32) -> bool {
    if let Some(tip) = get(token) {
        tip.place(width, height);
        true
    } else {
        false
    }
}

impl Tip {
    fn place(&self, width: f32, height: f32) {
        let Some(area) = scan::area(self.anchor) else {
            return;
        };
        let place = |ratio: f64| {
            self.panel.place(andthen_input_panel(
                f64::from(width) * ratio,
                f64::from(height) * ratio,
                self.anchor,
                area,
                Metrics {
                    chrome: 60.,
                    row_height: 34.,
                },
                true,
                true,
            ));
        };
        // Moving a GPUI window to another monitor may cause WM_DPICHANGED.
        let before = self.panel.dpi_ratio();
        place(before);
        let after = self.panel.dpi_ratio();
        if before != after {
            place(after);
        }
    }
}
