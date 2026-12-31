use super::{CaptureSession, Event, Output, shortcuts::Shortcut};
use crate::ui::{
    actions::{self, FollowUp},
    components::{floating_window::FloatingWindow, shortcut_hint, toolbar::button},
    editor::floating,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

const FIXED_OUTPUTS: usize = 5;

pub(super) fn placement(
    r: Bounds<Pixels>,
    screen: Size<Pixels>,
    extent: Size<Pixels>,
    h: Pixels,
) -> (Point<Pixels>, bool) {
    let gap = px(7.);
    let w = extent.width;
    let r = r.intersect(&Bounds::new(Point::default(), screen));
    let x = r.right() - w;
    let (x, y, above) = if r.bottom() + gap + h <= screen.height {
        (x, r.bottom() + gap, false)
    } else if r.top() >= h + gap {
        (x, r.top() - gap - h, true)
    } else if r.right() + gap + w <= screen.width {
        (r.right() + gap, r.center().y - h / 2., false)
    } else if r.left() >= w + gap {
        (r.left() - gap - w, r.center().y - h / 2., false)
    } else if screen.height - r.bottom() >= r.top() {
        (x, screen.height - gap - h, true)
    } else {
        (x, gap, false)
    };
    let y = y.clamp(px(0.), (screen.height - h).max(px(0.)));
    let y = if above { y + h - extent.height } else { y };
    (
        point(x.clamp(px(0.), (screen.width - w).max(px(0.))), y),
        above,
    )
}

fn submit(output: Output, cx: &mut App) {
    CaptureSession::dispatch(Event::Action(Shortcut::Submit(output)), cx)
}

fn outputs(cx: &App) -> [Button; FIXED_OUTPUTS] {
    let confirm = t!("capture.confirm").into_owned();
    [
        button("viewfinder", t!("capture.viewfinder").into_owned())
            .ghost()
            .icon(IconName::Scan)
            .disabled(cx.global::<CaptureSession>().busy())
            .on_click(|_, _, cx| cx.global::<CaptureSession>().open_viewfinder()),
        button("open-editor", t!("image.edit").into_owned())
            .ghost()
            .icon(IconName::ExternalLink)
            .on_click(|_, _, cx| CaptureSession::dispatch(Event::OpenEditor, cx)),
        button("save-as", t!("image.save_as").into_owned())
            .ghost()
            .icon(IconName::Save)
            .on_click(|_, _, cx| submit(Output::SaveAs, cx)),
        button("pin", t!("capture.pin").into_owned())
            .ghost()
            .icon(IconName::Pin)
            .on_click(|_, _, cx| {
                let session = cx.global::<CaptureSession>();
                if let Some(selection) = session.selected() {
                    submit(selection.pin_output(&session.context), cx);
                }
            }),
        button("confirm", confirm.clone())
            .primary()
            .rounded_full()
            .when_else(
                cx.global::<CaptureSession>().busy(),
                |b| b.icon(Spinner::new()),
                |b| b.icon(IconName::Check),
            )
            .tooltip(shortcut_hint(confirm, "capture", "confirm", cx))
            .on_click(|_, _, cx| submit(Output::Confirm, cx)),
    ]
}

struct Layout {
    extent: Size<Pixels>,
    desktop: Bounds<Pixels>,
    above: bool,
    has_actions: bool,
}

fn layout(session: &CaptureSession, cx: &App) -> Option<Layout> {
    if session.picking() {
        return None;
    }
    let selected = session.selected()?;
    let screen = selected.toolbar_screen(&session.context)?;
    let size = screen.viewport();
    let rect = screen.local_rect(selected.rect);
    let has_actions = actions::available("image/png", cx);
    let count = FIXED_OUTPUTS + usize::from(has_actions);
    let extent = floating::size(selected.active_editor(), size.width, count, cx);
    // Reserve both rows so opening the editor options never flips the toolbar.
    let (origin, above) = placement(rect, size, extent, floating::max_height());
    let bounds = Bounds::new(origin, extent);
    Some(Layout {
        extent,
        desktop: screen.desktop_rect(bounds),
        above,
        has_actions,
    })
}

pub(super) struct Toolbar {
    panel: Entity<FloatingWindow>,
    focus: FocusHandle,
}

impl Toolbar {
    fn place(&self, frame: Option<Bounds<Pixels>>, window: &Window, cx: &mut App) {
        self.panel.update(cx, |panel, cx| {
            if panel.place(frame, window, cx) {
                cx.notify();
            }
        });
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut last = None;
        cx.observe_global_in::<CaptureSession>(window, move |this, window, cx| {
            let session = cx.global::<CaptureSession>();
            let key = session.selected().filter(|_| !session.picking()).map(|s| {
                (
                    s.rect,
                    s.toolbar_anchor,
                    s.active_editor().map(Entity::entity_id),
                    session.busy(),
                )
            });
            if key == last {
                return;
            }
            // Show or hide immediately. While visible, render owns placement.
            if last.is_none() || key.is_none() {
                this.place(layout(session, cx).map(|l| l.desktop), window, cx);
            }
            last = key;
            cx.notify();
        })
        .detach();
        Self {
            panel: cx.global::<CaptureSession>().toolbar.clone(),
            focus: cx.focus_handle(),
        }
    }
}

impl Render for Toolbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = cx.global::<CaptureSession>();
        let Some(layout) = layout(session, cx) else {
            return div();
        };
        let selected = session.selected();
        let editor = selected.and_then(|s| s.editor.clone());
        let paused = selected.is_some_and(|s| s.paused);
        // Editor properties can add or remove a row without changing the capture state.
        self.place(Some(layout.desktop), window, cx);
        let close = button("close", t!("global.cancel").into_owned())
            .ghost()
            .icon(IconName::X)
            .on_click(|_, _, cx| cx.global::<CaptureSession>().context.cancel());
        let follow_up = layout.has_actions.then(|| {
            let focus = self.focus.clone();
            button("follow-up", t!("actions.title").into_owned())
                .ghost()
                .icon(IconName::Zap)
                .on_click(move |event, window, cx| {
                    // Native menus dispatch to the focused node in this nonactivating panel.
                    window.focus(&focus, cx);
                    let menu = actions::native_menu("image/png", cx, |action| Box::new(action));
                    menu.show(event.position(), window, cx);
                })
        });
        floating::bar(
            editor.as_ref(),
            paused,
            layout.extent,
            close,
            follow_up.into_iter().chain(outputs(cx)),
            |tool, cx| CaptureSession::dispatch(Event::Tool(tool), cx),
            cx,
        )
        .track_focus(&self.focus)
        .on_action(|action: &FollowUp, _, cx| submit(Output::FollowUp(*action), cx))
        .when(layout.above, |panel| panel.flex_col_reverse())
        .child(super::track_pointer(layout.desktop))
    }
}
