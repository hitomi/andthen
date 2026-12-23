use crate::hotkeys::Hotkeys;
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, button::Button, kbd::Kbd};
use rust_i18n::t;

pub(crate) struct ShortcutEditor {
    focus: FocusHandle,
    recording: Option<usize>,
    invalid: bool,
    clear_failed: Option<usize>,
}

impl ShortcutEditor {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            recording: None,
            invalid: false,
            clear_failed: None,
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.recording else { return };
        if !self.focus.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        if event.keystroke.key != "escape" {
            let os = cx.platform_info().os;
            if !cx
                .global_mut::<Hotkeys>()
                .change(index, Some(event.keystroke.clone()), os)
            {
                self.invalid = true;
                cx.notify();
                return;
            }
        }
        self.recording = None;
        window.blur(cx);
        cx.notify();
    }
}

impl Render for ShortcutEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keys = cx.global::<Hotkeys>();
        let mut rows = div()
            .flex()
            .flex_col()
            .gap_2()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.recording.take().is_some() {
                    cx.notify();
                }
            }));
        for (index, binding) in keys.bindings.iter().enumerate() {
            let recording = self.focus.is_focused(window) && self.recording == Some(index);
            let label = if recording {
                t!("shortcuts.record").into_owned()
            } else {
                binding
                    .stroke
                    .as_ref()
                    .map(Kbd::format)
                    .unwrap_or_else(|| t!("shortcuts.assign").into_owned())
            };
            let row = div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(t!(binding.label).into_owned()))
                .when(binding.failed() && !recording, |row| {
                    row.child(
                        div()
                            .text_color(cx.theme().danger)
                            .child(t!("shortcuts.failed").into_owned()),
                    )
                })
                .child(
                    Button::new(("shortcut", index))
                        .label(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.recording = Some(index);
                            this.invalid = false;
                            this.clear_failed = None;
                            this.focus.focus(window, cx);
                            cx.notify();
                        })),
                )
                .when(binding.stroke.is_some() && !recording, |row| {
                    row.child(
                        Button::new(("clear-shortcut", index))
                            .label(t!("shortcuts.clear").into_owned())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let os = cx.platform_info().os;
                                this.recording = None;
                                this.clear_failed =
                                    (!cx.global_mut::<Hotkeys>().change(index, None, os))
                                        .then_some(index);
                                cx.notify();
                            })),
                    )
                });
            rows = rows.child(row);
            if self.clear_failed == Some(index) {
                rows = rows.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(t!("shortcuts.clear_failed").into_owned()),
                );
            }
            if recording && self.invalid {
                rows = rows.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(t!("shortcuts.invalid").into_owned()),
                );
            }
        }
        rows.when(keys.bindings.iter().any(|b| b.failed()), |rows| {
            rows.child(
                div().flex().justify_end().child(
                    Button::new("retry-hotkeys")
                        .label(t!("shortcuts.retry").into_owned())
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.global_mut::<Hotkeys>().retry();
                            cx.notify();
                        })),
                ),
            )
        })
    }
}
