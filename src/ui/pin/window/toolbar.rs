use super::*;
use crate::ui::{
    actions,
    components::toolbar::{FRAME, TOOL_GAP, button, compact_size},
    viewer::Tool,
};
use gpui_component::{ActiveTheme, Disableable, button::ButtonVariants, toolbar::Toolbar};
use gpui_kit_assets::IconName;
use rust_i18n::t;

pub(super) const HEIGHT: Pixels = px(36.);
const INSET: Pixels = px(10.);

pub(super) fn width(buttons: usize) -> Pixels {
    INSET + compact_size(buttons).width - FRAME + theme::PIN_GRIP_SIZE
}

impl Pin {
    pub(super) fn toolbar(&self, available: Pixels, cx: &Context<Self>) -> Div {
        // Keep the expanded actions until the bar has finished fading out.
        let tools = self.viewer.actions(&self.focus, false, cx);
        let settling = self.settle_size.is_some();
        let tool = |label: &'static str, icon: IconName| {
            button(label, t!(label).into_owned())
                .ghost()
                .icon(icon)
                .tab_stop(!settling)
                .text_color(cx.theme().muted_foreground)
        };
        let mut bar = Toolbar::new("pin-toolbar")
            .disabled(settling)
            .w_full()
            .h_full()
            .p_0()
            .justify_start()
            .gap(TOOL_GAP);
        let count = tools.content.len()
            + usize::from(tools.follow_up.is_some())
            + usize::from(tools.trailing.is_some());
        if count == 0 || available < width(count) {
            bar = bar.content(
                tool("actions.more", IconName::Ellipsis).on_click(cx.listener(
                    |pin, event: &ClickEvent, window, cx| {
                        pin.show_menu(event.position(), window, cx);
                    },
                )),
            );
        } else {
            if let Some((label, mime)) = tools.follow_up {
                let focus = tools.focus.clone();
                bar = bar.content(
                    tool(label, IconName::Zap)
                        .text_color(cx.theme().sidebar_primary)
                        .disabled(tools.empty)
                        .on_click(move |event, window, cx| {
                            window.focus(&focus, cx);
                            actions::native_menu(mime, cx, |action| Box::new(action)).show(
                                event.position(),
                                window,
                                cx,
                            );
                        }),
                );
            }
            let command = |(label, icon, action): Tool| {
                let focus = tools.focus.clone();
                tool(label, icon)
                    .on_click(move |_, window, cx| focus.dispatch_action(action, window, cx))
            };
            for &item in tools.content {
                bar = bar.content(command(item).disabled(tools.empty));
            }
            if let Some(item) = tools.trailing {
                bar = bar.content(command(item).ml_auto());
            }
        }
        div()
            .w_full()
            .flex_shrink_0()
            .bg(cx.theme().background)
            .pl(INSET)
            .pr(theme::PIN_GRIP_SIZE)
            .child(
                div()
                    .size_full()
                    .cursor_default()
                    .on_key_down(|event, window, _| {
                        // Kit claims Enter. Space also activates a focused button on key-up.
                        if event.keystroke.key == "space" && !event.keystroke.modifiers.modified() {
                            window.prevent_default();
                        }
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(bar),
            )
    }
}
