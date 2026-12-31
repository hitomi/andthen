use super::*;
use crate::{
    clipboard::try_copy_history,
    ui::components::floating_window::{FloatingWindow, bottom_right},
};
use gpui_component::Disableable;

pub(in crate::ui::panels::clipboard) fn start(entries: Vec<(i64, i64)>, cx: &mut App) {
    if entries.is_empty() {
        return;
    }
    if let Some(queue) = cx.windows().iter().find_map(|handle| {
        handle
            .downcast::<Root>()?
            .read(cx)
            .ok()?
            .view()
            .clone()
            .downcast::<Queue>()
            .ok()
    }) {
        return queue.update(cx, |queue, cx| {
            queue.entries.extend(entries);
            cx.notify();
        });
    }
    let Some(bounds) = bottom_right(size(px(362.), px(88.)), px(92.), cx) else {
        return;
    };
    cx.spawn(async move |cx| {
        let panel = FloatingWindow::open(
            false,
            move |window, cx| {
                let mut panel = FloatingWindow::default();
                panel.place(Some(bounds), window, cx);
                let mut queue = Queue {
                    entries,
                    index: 0,
                    caption: String::new(),
                    error: None,
                    operation: None,
                    caption_task: None,
                    _panel: panel,
                };
                queue.describe(cx);
                queue
            },
            cx,
        )
        .await;
        if panel.is_err() {
            cx.update(|cx| crate::ui::warn(&t!("clipboard_queue.failed"), cx));
        }
    })
    .detach();
}

struct Queue {
    entries: Vec<(i64, i64)>,
    index: usize,
    caption: String,
    error: Option<&'static str>,
    operation: Option<Task<()>>,
    caption_task: Option<Task<()>>,
    _panel: FloatingWindow,
}

impl Queue {
    fn describe(&mut self, cx: &mut Context<Self>) {
        let (item, _) = self.entries[self.index];
        self.caption.clear();
        self.caption_task = Some(cx.spawn(async move |this, cx| {
            let preview = cx
                .background_spawn(async move {
                    let mut query = Query::default();
                    query.filter.item = Some(item);
                    History::local().ok()?.query(&query).ok()?.pop()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.entries[this.index].0 != item {
                    return;
                }
                this.caption = preview.map_or_else(
                    || t!("clipboard.item_unavailable").into_owned(),
                    |p| timeline::preview(p.kind, &p.preview),
                );
                cx.notify();
            });
        }));
    }

    fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Drop the pending copy/paste before advancing past a slow file.
        self.operation = None;
        if self.index + 1 == self.entries.len() {
            window.remove_window();
            return;
        }
        self.index += 1;
        self.error = None;
        self.describe(cx);
        cx.notify();
    }

    fn submit(&mut self, copy_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.operation.is_some() {
            return;
        }
        let (item, event) = self.entries[self.index];
        let target = if copy_only { None } else { Target::capture(cx) };
        let copy = try_copy_history(item, event, CopyMode::Original, cx);
        self.error = None;
        self.operation = Some(cx.spawn_in(window, async move |this, cx| {
            let result = match (copy.await, target) {
                (Err(key), _) => Err(key),
                (Ok(_), None) if copy_only => Ok(()),
                (Ok(_), None) => Err("clipboard.paste_unavailable"),
                (Ok(write), Some(target)) => {
                    let Ok(task) = cx.update(|_, cx| target.paste(write, None, cx)) else {
                        return;
                    };
                    task.await
                }
            };
            let _ = this.update_in(cx, |queue, window, cx| {
                queue.operation = None;
                match result {
                    Ok(()) => queue.advance(window, cx),
                    Err(key) => {
                        queue.error = Some(if key.is_empty() {
                            "clipboard_queue.interrupted"
                        } else {
                            key
                        });
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }
}

impl Render for Queue {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.operation.is_some();
        let status = self
            .error
            .map_or_else(|| self.caption.clone(), |key| t!(key).into_owned());
        v_flex()
            .size_full()
            .p_2()
            .gap_1()
            .justify_between()
            .rounded(cx.theme().radius_tokens().lg)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .type_style(theme::MUTED)
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{} / {}", self.index + 1, self.entries.len())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .type_style(theme::LABEL)
                            .when(self.error.is_some(), |d| d.text_color(cx.theme().danger))
                            .child(status),
                    )
                    .child(icon_button(
                        "cancel",
                        IconName::X,
                        t!("global.cancel").into_owned(),
                        |_, w, _| w.remove_window(),
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("skip")
                            .ghost()
                            .small()
                            .label(t!("clipboard_queue.skip").into_owned())
                            .on_click(cx.listener(|this, _, w, cx| this.advance(w, cx))),
                    )
                    .child(div().flex_1())
                    .when(busy, |d| d.child(Spinner::new().small()))
                    .child(
                        Button::new("copy")
                            .small()
                            .disabled(busy)
                            .label(t!("global.copy").into_owned())
                            .on_click(cx.listener(|this, _, w, cx| this.submit(true, w, cx))),
                    )
                    .child(
                        Button::new("next")
                            .primary()
                            .small()
                            .disabled(busy)
                            .label(t!("clipboard_queue.next").into_owned())
                            .on_click(cx.listener(|this, _, w, cx| this.submit(false, w, cx))),
                    ),
            )
    }
}
