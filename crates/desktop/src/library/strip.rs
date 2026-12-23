//! Contextual actions for a single text record. Labels are display-only.
//! Selection tokens bind menu commands to the original, untranslated options.
use super::{label, tool};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use crate::quick::Choice as Action;

use andthen_application::{editor::menu::Projection, pages::delivery::ActiveSource};

#[derive(Clone, Default)]
pub(super) struct StripSnapshot {
    pub(super) id: String,
    items: Vec<Action>,
    pinned: usize,
    projection: Option<Projection>,
}

impl StripSnapshot {
    pub(super) fn current(library: &andthen_application::pages::Library) -> Self {
        let Some((id, menu)) = ActiveSource::toolbar(library) else {
            return Self::default();
        };
        Self::new(id, menu)
    }
    pub(super) fn new(id: String, menu: Projection) -> Self {
        Self {
            id,
            items: menu.buttons(crate::english()),
            pinned: menu.pinned(),
            projection: Some(menu),
        }
    }
}

#[derive(Clone)]
struct Target {
    id: String,
    binding: Option<(ActiveSource, Projection)>,
}

trait StripAction {
    fn icon(&self) -> IconName;
    fn options(&self, menu: PopupMenu, token: &Target, index: usize) -> PopupMenu;
    fn button(&self, index: usize, width: f32, token: Target) -> AnyElement;
}
impl StripAction for Action {
    fn icon(&self) -> IconName {
        if self.script {
            IconName::Code
        } else {
            IconName::Sparkles
        }
    }

    fn options(&self, mut menu: PopupMenu, token: &Target, index: usize) -> PopupMenu {
        menu = menu.label(self.parameter.clone());
        for (i, choice) in self.choices.iter().enumerate() {
            let token = token.to_owned();
            let value = format!("{index}:{i}");
            let caption = choice.unavailable.map_or_else(
                || choice.label.clone(),
                |why| format!("{} · {}", choice.label, crate::operations::reason(why)),
            );
            menu = menu.item(
                PopupMenuItem::new(caption)
                    .disabled(choice.unavailable.is_some())
                    .checked(choice.selected)
                    .on_click(move |_, _, cx| send(cx, "strip.run", &token, &value)),
            );
        }
        menu
    }

    fn button(&self, index: usize, width: f32, token: Target) -> AnyElement {
        let button = Button::new(("follow-up", index))
            .ghost()
            .small()
            .with_size(px(29.))
            .rounded(px(7.))
            .w(px(width))
            .accessibility_label(self.detail.clone())
            .tooltip(self.detail.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(Icon::new(self.icon()).size(px(14.)).flex_shrink_0())
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .child(self.title.clone()),
                    ),
            );
        if self.choices.is_empty() {
            button
                .on_click(move |_, _, cx| send(cx, "strip.run", &token, &index.to_string()))
                .into_any_element()
        } else {
            let item = self.clone();
            button
                .dropdown_menu(move |menu, _, _| item.options(menu, &token, index))
                .into_any_element()
        }
    }
}

pub(super) fn render(s: &StripSnapshot, cx: &App, width: f32) -> Div {
    if s.id.is_empty() {
        return div();
    }
    // Budget for overflow and the trailing divider before adding any labels.
    let mut room = width - 39.;
    let mut row = div().flex().items_center().gap(px(2.)).flex_shrink_0();
    let mut shown = 0;
    let token = Target {
        id: s.id.clone(),
        binding: s
            .projection
            .and_then(|menu| ActiveSource::bound(&s.id).map(|source| (source, menu))),
    };
    for (index, action) in s.items.iter().take(s.pinned.min(4)).enumerate() {
        let text: f32 = action
            .title
            .chars()
            .take(18)
            .map(|c| if c.is_ascii() { 7.5 } else { 13. })
            .sum();
        let wanted = (text + 38.).clamp(56., 148.);
        if room < wanted.min(94.) {
            break;
        }
        let slot = room.min(wanted);
        let button = action.button(index, slot - 2., token.clone());
        #[cfg(feature = "operation-probe")]
        let button =
            crate::operations::probe::measure(div().child(button), 0, format!("strip-{index}"));
        row = row.child(button);
        room -= slot;
        shown += 1;
    }
    let items = s.items[shown..].to_vec();
    row.child(
        tool(
            "strip-more",
            IconName::Sparkles,
            label("更多后续操作", "More follow-up actions"),
        )
        .dropdown_menu(move |mut menu, window, cx| {
            if !items.is_empty() {
                menu = menu.label(label("后续操作", "Follow-up actions"));
            }
            for (i, item) in items.iter().enumerate() {
                let index = shown + i;
                let token = token.clone();
                menu = if item.choices.is_empty() {
                    menu.item(
                        PopupMenuItem::new(item.detail.clone())
                            .icon(item.icon())
                            .on_click(move |_, _, cx| {
                                send(cx, "strip.run", &token, &index.to_string())
                            }),
                    )
                } else {
                    let item = item.clone();
                    menu.submenu_with_icon(
                        Some(Icon::new(item.icon())),
                        item.detail.clone(),
                        window,
                        cx,
                        move |menu, _, _| item.options(menu, &token, index),
                    )
                };
            }
            let ai = token.clone();
            let manage = token.clone();
            menu.separator()
                .item(
                    PopupMenuItem::new(label("更多 AI 选项…", "More AI options…"))
                        .icon(IconName::Sparkles)
                        .on_click(move |_, _, cx| send(cx, "strip.ai", &ai, "")),
                )
                .item(
                    PopupMenuItem::new(label("管理后续操作…", "Manage follow-up actions…"))
                        .icon(IconName::SlidersHorizontal)
                        .on_click(move |_, _, cx| send(cx, "strip.manage", &manage, "")),
                )
        }),
    )
    .child(div().mx(px(3.)).w_px().h(px(16.)).bg(cx.theme().border))
}

fn send(cx: &mut App, op: &str, target: &Target, value: &str) {
    let id = &target.id;
    if let Some((session, payload)) = id.split_once('/') {
        let Ok(mut data) = serde_json::from_str::<serde_json::Value>(payload) else {
            return;
        };
        let command = match op {
            "strip.manage" => "batch.manage",
            "strip.ai" => {
                data["command"] = "ai".into();
                "batch.follow"
            }
            "strip.run" => {
                data["command"] = value.into();
                "batch.follow"
            }
            _ => return,
        };
        super::send(command, session, &data.to_string());
    } else {
        if let Some((source, menu)) = &target.binding
            && matches!(op, "strip.run" | "strip.ai")
        {
            let source = source.clone();
            let shortcut = Some((*menu, (op == "strip.run").then(|| value.to_owned())));
            cx.defer(move |cx| {
                crate::shell::with_library(cx, |library, w, cx| {
                    library.process_with(Some(source), shortcut, w, cx);
                });
            });
            return;
        }
        if op == "strip.manage" {
            andthen_application::dispatch(
                &crate::platform::System,
                andthen_application::Surface::Shell,
                "followUps",
                "",
                "",
            );
        }
    }
}
