//! Editor-local feedback. Keep one non-activating surface during a wheel gesture.
//! Every replacement invalidates outstanding button clicks and dismissal timers.
use super::{Edit, Panel, Point, Rect, overlay};
use andthen_application::capture::edit::{ReceiptView, Recovery};
use andthen_core::graphics::{layout::andthen_notice_frame, output::Action};
use gpui::{prelude::*, *};
use gpui_component::{Sizable, button::Button, spinner::Spinner};
use gpui_kit_assets::IconName;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Copy, Default)]
struct Anchor {
    area: Rect,
    avoid: Rect,
    cursor: Point,
    clearance: f64,
    layer: isize,
    revision: i64,
    progress: bool,
    wheel: bool,
}
impl Anchor {
    fn tooltip_frame(self, measured: Point) -> Rect {
        let width = (measured.x.ceil() + 20.).min(self.area.width);
        let height = (measured.y.ceil() + 10.).min(self.area.height);
        let below = self.avoid.y - 6. - height;
        let y = if below < self.area.y {
            self.avoid.top() + 6.
        } else {
            below
        };
        Rect::new(
            (self.cursor.x - width / 2.).round(),
            y.round(),
            width,
            height,
        )
        .fit(self.area)
    }

    fn frame(self, measured: Point, interactive: bool) -> Rect {
        let a = self.area;
        if !self.wheel {
            let extras = if interactive {
                196.
            } else if self.progress {
                64.
            } else {
                36.
            };
            return andthen_notice_frame(a, self.avoid, measured, extras);
        }
        let width = (measured.x.ceil() + 38.).min(a.width);
        let height = 36_f64.min(a.height);
        let x = (self.cursor.x - width / 2.)
            .min(a.right() - width - 4.)
            .max(a.x + 4.);
        let below = self.cursor.y - height - self.clearance;
        let y = if below < a.y {
            self.cursor.y + self.clearance
        } else {
            below
        };
        Rect::new(x.round(), y.round(), width, height).fit(a)
    }
}

// A strip owns one pending or visible tooltip. Dropping its task also
// cancels the delay when the strip moves, hides or closes.
pub(super) struct Tooltip {
    source: u64,
    button: ElementId,
    _delay: Task<()>,
    pub(super) token: u64,
}

impl Drop for Tooltip {
    fn drop(&mut self) {
        end(self.token);
    }
}

pub(in crate::capture::controls) fn cancel_hover(source: u64) {
    let Some(id) = super::root(source) else {
        return;
    };
    super::SURFACES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&id) {
            s.tooltip = None;
        }
    });
}

pub(in crate::capture::controls) fn hover(
    source: u64,
    button: &ElementId,
    title: &SharedString,
    over: bool,
    window: &Window,
    cx: &mut App,
) {
    let Some(id) = super::root(source) else {
        return;
    };
    super::SURFACES.with_borrow_mut(|m| {
        let Some(s) = m.get_mut(&id).filter(|s| s.shown && !s.suspended) else {
            return;
        };
        if !over {
            // The next button can receive enter before the previous one's exit.
            if s.tooltip
                .as_ref()
                .is_some_and(|t| t.source == source && t.button == *button)
            {
                s.tooltip = None;
            }
            return;
        }
        if s.scene.read().refreshing() {
            return;
        }
        let panel = if source == id {
            s.window.clone()
        } else {
            s.popup.as_ref().and_then(|p| p.window.clone())
        };
        let Some(panel) = panel else { return };
        let x = f32::from(window.mouse_position().x) as f64;
        let title = title.clone();
        let hovered = button.clone();
        let delay = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let Some(area) = panel.area() else { return };
            let avoid = panel.frame();
            let layer = panel.level();
            super::SURFACES.with_borrow_mut(|m| {
                if let Some(t) = m.get_mut(&id).and_then(|s| s.tooltip.as_mut())
                    && t.source == source
                    && t.button == hovered
                {
                    t.token = show_tooltip(area, avoid, avoid.x + x, layer, title);
                }
            });
        });
        s.tooltip = Some(Tooltip {
            source,
            button: button.clone(),
            _delay: delay,
            token: 0,
        });
    });
}

enum Target {
    Tooltip,
    Hint,
    Receipt(u64, Edit),
}

struct Report {
    text: SharedString,
    anchor: Anchor,
    recovery: Option<Recovery>,
    target: Target,
}

/// The surface owns this binding. No callback or receipt keeps the surface
/// alive after it closes or starts displaying a different selection.
pub(super) struct Mount {
    id: u64,
    edit: Edit,
    token: Cell<u64>,
}

pub(super) fn mount(id: u64, edit: Option<&Edit>) {
    let (old, binding) = super::SURFACES.with_borrow_mut(|surfaces| {
        let Some(surface) = surfaces.get_mut(&id) else {
            return (None, None);
        };
        if let Some(current) = &surface.receipt
            && edit.is_some_and(|edit| current.edit.same_edit(edit))
        {
            return (None, Some(current.clone()));
        }
        let old = surface.receipt.take();
        surface.receipt = edit.map(|edit| {
            Rc::new(Mount {
                id,
                edit: edit.clone(),
                token: Cell::new(0),
            })
        });
        (old, surface.receipt.clone())
    });
    unmount(old);
    let Some(binding) = binding else { return };
    let view: Rc<dyn ReceiptView> = binding.clone();
    binding.edit.observe(&view);
    binding.refresh();
}

pub(super) fn ready(id: u64) {
    let binding = super::SURFACES.with_borrow(|m| m.get(&id)?.receipt.clone());
    if let Some(binding) = binding {
        binding.refresh();
    }
}

impl Mount {
    fn refresh(&self) {
        if let Some(revision) = self.edit.receipt_revision() {
            self.update(&self.edit, Some(revision));
        }
    }
}

pub(super) fn unmount(binding: Option<Rc<Mount>>) {
    if let Some(binding) = binding {
        end(binding.token.take());
    }
}

impl ReceiptView for Mount {
    fn update(&self, edit: &Edit, revision: Option<i64>) {
        let Some(revision) = revision else {
            end(self.token.take());
            return;
        };
        let Some(text) = edit.delivery_message(crate::english()) else {
            return;
        };
        self.display(text.into(), revision, Some(edit));
    }
}

pub(super) fn read_failed(id: u64) {
    if let Some(binding) = super::SURFACES.with_borrow(|m| m.get(&id)?.receipt.clone()) {
        binding.display(
            crate::library::label(
                "识别失败，选区已保留。",
                "Recognition failed. Your selection is still available.",
            )
            .into(),
            0,
            None,
        );
    }
}

pub(super) fn detected(id: u64) {
    let Some(binding) = super::SURFACES.with_borrow(|m| m.get(&id)?.receipt.clone()) else {
        return;
    };
    if binding.edit.receipt_revision().is_none() {
        binding.display(
            crate::library::label(
                "检测到二维码，可从工具栏查看内容。",
                "QR code detected. View it in the toolbar.",
            )
            .into(),
            0,
            None,
        );
    }
}

impl Mount {
    fn display(&self, text: SharedString, revision: i64, edit: Option<&Edit>) {
        let Some((editor, bounds, frame, window)) = super::SURFACES.with_borrow(|m| {
            let s = m.get(&self.id)?;
            if !s
                .receipt
                .as_ref()
                .is_some_and(|binding| std::ptr::eq(binding.as_ref(), self))
            {
                return None;
            }
            Some((
                s.editor(),
                s.palette.bounds,
                s.palette.frame,
                s.window.clone()?,
            ))
        }) else {
            return;
        };
        let (area, avoid) = if editor {
            let area = super::viewport::content_area(self.id)
                .map(|area| window.screen_rect(area))
                .unwrap_or_else(|| window.frame());
            (area, Rect::default())
        } else {
            (bounds, frame)
        };
        let anchor = Anchor {
            area,
            avoid,
            layer: window.level(),
            revision,
            ..Default::default()
        };
        if edit.is_none()
            && REPORTS.with_borrow(|m| {
                m.values().any(|report| {
                    !matches!(report.target, Target::Tooltip) && report.anchor.area == area
                })
            })
        {
            return;
        }
        let prior = self.token.get();
        if let Some(report) = current(prior)
            && report.anchor.area == area
            && report.anchor.avoid == avoid
            && report.anchor.revision == revision
            && report.text == text
        {
            return;
        }
        self.token.set(show(
            prior,
            anchor,
            text,
            edit.map_or(Target::Hint, |e| Target::Receipt(self.id, e.clone())),
        ));
    }
}
thread_local! {
    static REPORTS: RefCell<HashMap<u64,Rc<Report>>>=RefCell::new(HashMap::new());
}
fn current(token: u64) -> Option<Rc<Report>> {
    REPORTS.with_borrow(|m| m.get(&token).cloned())
}
pub(crate) fn closed(token: u64) {
    REPORTS.with_borrow_mut(|m| m.remove(&token));
}

/// A desktop owns one transient report even when it has no editable canvas.
/// Replacing progress with a failure invalidates the old dismissal timer.
#[derive(Default)]
pub(in crate::capture) struct Desktop(Cell<u64>, Cell<bool>);

use andthen_application::capture::scene::Lease;

/// Resolve coordinates against the actual GPUI surface. A detached editor
/// never inherits transient errors from the selection that opened it.
pub(in crate::capture) struct Area {
    pub view: Rc<Desktop>,
    pub area: Rect,
    pub avoid: Rect,
    pub layer: isize,
}
impl Area {
    pub(super) fn wheel(&self, cursor: Point, value: &str) {
        let anchor = Anchor {
            area: self.area,
            cursor,
            layer: self.layer,
            clearance: 28.,
            wheel: true,
            ..Default::default()
        };
        self.view.1.set(false);
        self.view.0.set(show(
            self.view.0.get(),
            anchor,
            value.to_owned().into(),
            Target::Hint,
        ));
    }

    pub(in crate::capture) fn update(&self, text: Option<&str>, progress: bool, mask: bool) {
        if let Some(text) = text {
            self.view
                .display(self.area, self.avoid, self.layer, text, progress);
            self.view.1.set(mask);
        } else {
            self.view.clear();
        }
    }

    pub(in crate::capture) fn showing_mask(&self) -> bool {
        self.view.1.get() && current(self.view.0.get()).is_some()
    }
}

pub(in crate::capture) fn area(scene: &Lease) -> Option<Area> {
    if let Some(desktop) = crate::capture::stage::notice_area(scene) {
        return Some(desktop);
    }
    let (id, view, window) = super::SURFACES.with_borrow(|m| {
        m.iter().find_map(|(&id, s)| {
            if !s.editor() || s.suspended || !s.layout.as_ref()?.scene.same(scene) {
                return None;
            }
            Some((id, s.transient.clone(), s.window.clone()?))
        })
    })?;
    Some(Area {
        view,
        area: super::viewport::content_area(id)
            .map(|r| window.screen_rect(r))
            .unwrap_or_else(|| window.frame()),
        avoid: Rect::default(),
        layer: window.level(),
    })
}

pub(crate) fn native_error(scene: &Lease, text: &str) {
    if let Some(view) = area(scene) {
        view.update(Some(text), false, false)
    } else {
        overlay::defer_stage(crate::capture::stage::Action::Feedback(text.into()));
    }
}

pub(in crate::capture) fn clear(scene: &Lease) {
    if let Some(view) = area(scene) {
        view.view.clear();
    }
}

impl Desktop {
    pub(in crate::capture) fn clear(&self) {
        end(self.0.take());
    }
    pub(in crate::capture) fn display(
        &self,
        area: Rect,
        avoid: Rect,
        layer: isize,
        text: &str,
        progress: bool,
    ) {
        let anchor = Anchor {
            area,
            avoid,
            layer,
            progress,
            ..Default::default()
        };
        self.0.set(show(
            self.0.get(),
            anchor,
            text.to_owned().into(),
            Target::Hint,
        ));
    }
}

pub(crate) fn show_tooltip(
    area: Rect,
    avoid: Rect,
    x: f64,
    layer: isize,
    title: SharedString,
) -> u64 {
    let anchor = Anchor {
        area,
        avoid,
        cursor: Point::new(x, 0.),
        layer,
        ..Default::default()
    };
    show(0, anchor, title, Target::Tooltip)
}

pub(crate) fn end(token: u64) {
    if REPORTS.with_borrow_mut(|m| m.remove(&token)).is_some() {
        overlay::close(token);
    }
}
fn show(prior: u64, anchor: Anchor, text: SharedString, target: Target) -> u64 {
    let recovery = match &target {
        Target::Receipt(_, edit) => edit.recovery(anchor.revision),
        _ => None,
    };
    let report = Rc::new(Report {
        text,
        anchor,
        recovery,
        target,
    });
    let reuse = current(prior).is_some_and(|r| r.anchor.layer == anchor.layer);
    let token = if reuse {
        prior
    } else {
        end(prior);
        overlay::reserve()
    };
    REPORTS.with_borrow_mut(|m| m.insert(token, report));
    if reuse {
        overlay::refresh(token);
    } else if !overlay::notice(token) {
        closed(token);
        return 0;
    }
    token
}

pub(crate) struct Notice {
    token: u64,
    report: Option<Rc<Report>>,
    expiry: Option<Task<()>>,
}
impl Notice {
    pub(crate) fn new(token: u64, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self {
            token,
            report: None,
            expiry: None,
        }
    }
    pub(crate) fn apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let token = self.token;
        let Some(report) = current(token) else { return };
        if self.report.as_ref().is_some_and(|r| Rc::ptr_eq(r, &report)) {
            return;
        }
        let a = report.anchor;
        let interactive = report.recovery.is_some();
        let Some(panel) = Panel::attach(w, a.layer) else {
            w.remove_window();
            return;
        };
        let limit = (a.area.width - if interactive { 196. } else { 64. }).clamp(1., 396.);
        let (width, height) = crate::feedback::measure(&report.text, px(limit as f32), cx);
        let tooltip = matches!(report.target, Target::Tooltip);
        let measured = Point::new(width, height);
        let frame = if tooltip {
            a.tooltip_frame(measured)
        } else {
            a.frame(measured, interactive)
        };
        self.report = Some(report.clone());
        self.expiry = Some(cx.spawn(async move |_, cx| {
            if !current(token).is_some_and(|r| Rc::ptr_eq(&r, &report)) {
                return;
            }
            panel.place(frame);
            panel.show(true, 1., !interactive, false);
            if interactive || a.progress || tooltip {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(if a.wheel { 900 } else { 3000 }))
                .await;
            finish(token, &report, true);
        }));
        cx.notify();
    }
}
fn finish(token: u64, report: &Rc<Report>, dismiss: bool) {
    if !current(token).is_some_and(|r| Rc::ptr_eq(&r, report)) {
        return;
    }
    match &report.target {
        Target::Hint | Target::Tooltip => end(token),
        Target::Receipt(id, edit) => {
            if dismiss {
                end(token);
                edit.dismiss_receipt();
            } else if edit.receipt_revision() == Some(report.anchor.revision) {
                let destination = match report.recovery {
                    Some(Recovery::RetryCopy) => Action::RetryCopy,
                    Some(Recovery::RetryPin) => Action::RetryPin,
                    Some(Recovery::RetryBoth) => Action::RetryBoth,
                    Some(Recovery::ExportPng) => Action::ExportOnly,
                    None => return,
                };
                super::submit(*id, destination as u8);
            }
        }
    }
}
impl Render for Notice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let token = self.token;
        let Some(r) = self.report.clone() else {
            return div();
        };
        let mut bar = overlay::toolbar(cx)
            .px(px(12.))
            .when(matches!(r.target, Target::Tooltip), |d| {
                d.rounded(px(7.)).px(px(8.))
            })
            .gap(px(7.))
            .overflow_hidden()
            .when(r.anchor.progress, |d| d.child(Spinner::new().small()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_center()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .child(r.text.clone()),
            );
        if let Some(recovery) = r.recovery {
            let (en, zh) = match recovery {
                Recovery::RetryCopy => ("Retry Copy", "重试复制"),
                Recovery::RetryPin => ("Retry Pin", "重试贴图"),
                Recovery::RetryBoth => ("Retry Both", "重试复制和贴图"),
                Recovery::ExportPng => ("Export PNG Only", "仅导出 PNG"),
            };
            let action = r.clone();
            bar = bar
                .child(
                    Button::new("act")
                        .small()
                        .label(if crate::english() { en } else { zh })
                        .on_click(move |_, _, cx| {
                            let r = action.clone();
                            cx.defer(move |_| finish(token, &r, false));
                        }),
                )
                .child(
                    overlay::tool(
                        "dismiss",
                        IconName::X,
                        if crate::english() {
                            "Dismiss"
                        } else {
                            "关闭提示"
                        },
                    )
                    .on_click(move |_, _, cx| {
                        let r = r.clone();
                        cx.defer(move |_| finish(token, &r, true));
                    }),
                );
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::{Anchor, Point, Rect};
    #[test]
    fn tooltip_clears_the_whole_strip_and_fits_negative_portrait_edges() {
        let area = Rect::new(-850., -1340., 800., 1300.);
        for (x, y) in [(area.x, area.y), (area.right(), area.top() - 44.)] {
            let anchor = Anchor {
                area,
                avoid: Rect::new(area.x, y, area.width, 44.),
                cursor: Point::new(x, y + 22.),
                ..Default::default()
            };
            let frame = anchor.tooltip_frame(Point::new(144.25, 18.));
            assert!(area.encloses(frame));
            assert!(frame.y >= anchor.avoid.top() + 6. || frame.top() <= anchor.avoid.y - 6.);
            assert_eq!((frame.width, frame.height), (165., 28.));
        }
    }
    #[test]
    fn wheel_hint_flips_above_pointer_and_stays_on_portrait_display() {
        let area = Rect::new(-850., -1340., 800., 1300.);
        let anchor = Anchor {
            area,
            cursor: Point::new(-848., -1334.),
            clearance: 40.,
            wheel: true,
            ..Default::default()
        };
        let frame = anchor.frame(Point::new(85., 18.), false);
        assert!(area.encloses(frame));
        assert!(frame.y >= anchor.cursor.y + 40.);
    }
}
