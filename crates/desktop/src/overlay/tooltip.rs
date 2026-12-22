//! A popup toolbar has no room for an in-window tooltip. Keep one hover
//! across all such windows, including the delay before opening its notice.
use crate::{capture::host::notice, platform::pin_panel::Panel};
use andthen_core::Rect;
use gpui::{prelude::*, *};
use gpui_component::button::Button;
use std::{cell::RefCell, time::Duration};

struct Hover {
    source: WindowId,
    button: ElementId,
    title: SharedString,
    awaiting_render: bool,
    _delay: Task<()>,
    notice: u64,
}

thread_local! {
    static CURRENT: RefCell<Option<Hover>> = const { RefCell::new(None) };
}

impl Drop for Hover {
    fn drop(&mut self) {
        notice::end(self.notice);
    }
}

pub(super) fn cancel(source: WindowId) {
    CURRENT.with_borrow_mut(|slot| slot.take_if(|hover| hover.source == source));
}

pub(super) fn clear() {
    CURRENT.with_borrow_mut(Option::take);
}

// GPUI emits hover transitions for a moving hitbox, but not for a button
// removed from the tree. Reconcile the current button during its render.
// Frequent updates (recording time, streamed answers) keep the same delay.
pub(crate) struct Rendering(WindowId);

pub(crate) fn rendering(w: &Window) -> Rendering {
    let source = w.window_handle().window_id();
    CURRENT.with_borrow_mut(|slot| {
        if let Some(hover) = slot.as_mut().filter(|hover| hover.source == source) {
            hover.awaiting_render = true;
        }
    });
    Rendering(source)
}

impl Drop for Rendering {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|slot| {
            slot.take_if(|hover| hover.source == self.0 && hover.awaiting_render)
        });
    }
}

#[cfg(feature = "editor-probe")]
pub(crate) fn probe(source: WindowId) -> Option<u64> {
    CURRENT.with_borrow(|slot| {
        slot.as_ref()
            .filter(|h| h.source == source)
            .map(|h| h.notice)
    })
}

fn anchor(w: &Window) -> Option<(Rect, Rect, f64, isize)> {
    // Borrow the live window only for this query. In particular, no native
    // handle crosses the hover delay or outlives the source GPUI window.
    let panel = Panel::for_tooltip(w)?;
    panel.screen_id()?;
    let frame = panel.frame();
    let viewport = w.viewport_size();
    let cursor = w.mouse_position();
    if !Bounds::new(Point::default(), viewport).contains(&cursor) {
        return None;
    }
    let x = frame.x + frame.width * f64::from(cursor.x / viewport.width);
    let avoid = if viewport.height <= px(96.) {
        // Standalone strips, including two-row recording controls.
        frame
    } else {
        // A quick look or result bubble also has content above/below its bar.
        // Keep the hint close to the pointer and outside the hovered row.
        let scale = frame.height / f64::from(f32::from(viewport.height));
        let y = frame.top() - f64::from(f32::from(cursor.y)) * scale;
        frame.intersection(Rect::new(
            frame.x,
            y - 30. * scale,
            frame.width,
            60. * scale,
        ))?
    };
    Some((panel.area()?, avoid, x, panel.level()))
}

pub(super) fn bind(mut button: Button, id: ElementId, title: SharedString) -> Button {
    CURRENT.with_borrow_mut(|slot| {
        if let Some(hover) = slot
            && hover.button == id
            && hover.title == title
        {
            hover.awaiting_render = false;
        }
    });
    // Bind directly so disabled tools can still explain why they are unavailable.
    button
        .interactivity()
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent);
    button.interactivity().on_hover(move |over, w, cx| {
        let handle = w.window_handle();
        let source = handle.window_id();
        if !over {
            // A sibling can get enter before the old button gets exit.
            CURRENT.with_borrow_mut(|slot| {
                slot.take_if(|hover| hover.source == source && hover.button == id)
            });
            return;
        }
        if title.is_empty() {
            cancel(source);
            return;
        }
        let hovered = id.clone();
        let delay = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let Ok(Some((area, avoid, x, layer))) = handle.update(cx, |_, w, _| anchor(w)) else {
                return;
            };
            CURRENT.with_borrow_mut(|slot| {
                if let Some(hover) = slot
                    && hover.source == source
                    && hover.button == hovered
                {
                    hover.notice = notice::show_tooltip(area, avoid, x, layer, hover.title.clone());
                }
            });
        });
        CURRENT.with_borrow_mut(|slot| {
            slot.replace(Hover {
                source,
                button: id.clone(),
                title: title.clone(),
                awaiting_render: false,
                _delay: delay,
                notice: 0,
            })
        });
    });
    button
}
