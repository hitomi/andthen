//! Shared motion preferences in Settings and the pin manager. A pin speed
//! override lives only on its instance. Reset removes the override entirely.
use super::{PANEL, label, tool};
use andthen_application::{preferences::Profile, workspace::DesktopWorkspace};

fn send(panel: u8, op: &str, id: &str, value: &str) {
    if matches!(op, "pin.defaultSpeed" | "pin.pauseKey")
        && let Some(app) = DesktopWorkspace::application()
        && let Some(profile) = app.preferences.get()
    {
        profile.panel_edit(op, id, value, crate::english());
        crate::pin::managed::motion_changed();
        return;
    }
    super::send(panel, op, id, value);
}
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable,
    button::Button,
    menu::{DropdownMenu, PopupMenuItem},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
};
use gpui_kit_assets::IconName;

#[derive(Clone, PartialEq)]
struct Key {
    id: String,
    title: String,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct MotionDefaults {
    keys: Vec<Key>,
    pause: String,
    pub(super) speed: f32,
}

impl MotionDefaults {
    pub(crate) fn from_profile(profile: &Profile) -> Self {
        let motion = profile.motion();
        #[cfg(windows)]
        let keys = [
            (4, "Alt"),
            (8, "Ctrl"),
            (2, "Shift"),
            (1, "Win"),
            (12, "Ctrl + Alt"),
            (10, "Ctrl + Shift"),
            (9, "Ctrl + Win"),
            (6, "Alt + Shift"),
            (5, "Alt + Win"),
            (3, "Shift + Win"),
        ];
        #[cfg(target_os = "macos")]
        let keys = [
            (4, "⌥ Option"),
            (8, "⌃ Control"),
            (2, "⇧ Shift"),
            (1, "⌘ Command"),
            (12, "⌃⌥"),
            (10, "⌃⇧"),
            (9, "⌃⌘"),
            (6, "⌥⇧"),
            (5, "⌥⌘"),
            (3, "⇧⌘"),
        ];
        Self {
            keys: keys
                .into_iter()
                .map(|(mask, title)| Key {
                    id: mask.to_string(),
                    title: title.into(),
                })
                .collect(),
            pause: motion.pause.to_string(),
            speed: motion.speed as f32,
        }
    }
    pub(crate) fn title(&self) -> &str {
        self.keys
            .iter()
            .find(|key| key.id == self.pause)
            .map_or("—", |key| &key.title)
    }

    pub(super) fn hint(&self) -> String {
        let key = self.title();
        if crate::english() {
            format!("Hold {key} to pause all pins and temporarily disable click-through.")
        } else {
            format!("按住 {key} 暂停所有贴窗移动并临时解除穿透。")
        }
    }
}

pub(super) fn rate(speed: f32) -> String {
    format!("{speed}×")
}

pub(super) struct Speed {
    state: Entity<SliderState>,
    panel: u8,
    id: String,
    value: f32,
    dragging: bool,
    reset: Option<f32>,
}

impl Speed {
    pub(super) fn new(panel: u8, id: String, value: f32, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|_| {
            SliderState::new()
                .min(0.25)
                .max(3.)
                .step(0.25)
                .default_value(value)
        });
        cx.subscribe(&state, |s, _, event: &SliderEvent, cx| match event {
            SliderEvent::Change(SliderValue::Single(value)) => {
                s.dragging = true;
                if s.value != *value {
                    s.value = *value;
                    let op = if s.id.is_empty() {
                        "pin.defaultSpeed"
                    } else {
                        "speed"
                    };
                    send(s.panel, op, &s.id, &value.to_string());
                    cx.notify();
                }
            }
            SliderEvent::Release(_) => s.dragging = false,
            _ => {}
        })
        .detach();
        Self {
            state,
            panel,
            id,
            value,
            dragging: false,
            reset: None,
        }
    }

    pub(super) fn apply(
        &mut self,
        value: f32,
        reset: Option<f32>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reset != reset {
            self.reset = reset;
            cx.notify();
        }
        if !self.dragging && self.value != value {
            self.value = value;
            self.state
                .update(cx, |state, cx| state.set_value(value, w, cx));
            cx.notify();
        }
    }
}

impl Render for Speed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.id.is_empty() {
            label("默认速度", "Default speed")
        } else {
            label("移动速度", "Speed")
        };
        let reset = if self.id.is_empty() {
            label("恢复 1×", "Reset to 1×").to_string()
        } else if let Some(speed) = self.reset {
            format!(
                "{} {}",
                label("使用默认速度", "Use default speed"),
                rate(speed)
            )
        } else {
            label("跟随默认速度", "Using default speed").to_string()
        };
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .child(title)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .mx(px(5.))
                    .child(Slider::new(&self.state).accessibility_label(title)),
            )
            .child(
                div()
                    .w(px(43.))
                    .text_right()
                    .text_color(cx.theme().muted_foreground)
                    .child(rate(self.value)),
            )
            .child(
                tool("reset", IconName::RotateCcw, reset)
                    .disabled(self.reset.is_none())
                    .on_click(cx.listener(|s, _, _, _| {
                        if s.id.is_empty() {
                            send(s.panel, "pin.defaultSpeed", "", "1")
                        } else {
                            send(s.panel, "speed", &s.id, "")
                        }
                    })),
            )
    }
}

pub(crate) struct MotionSettings {
    panel: u8,
    data: MotionDefaults,
    speed: Entity<Speed>,
}

impl MotionSettings {
    pub(crate) fn new(panel: u8, cx: &mut Context<Self>) -> Self {
        let speed = cx.new(|cx| Speed::new(panel, String::new(), 1., cx));
        Self {
            panel,
            speed,
            data: MotionDefaults::default(),
        }
    }

    pub(crate) fn apply(&mut self, data: MotionDefaults, w: &mut Window, cx: &mut Context<Self>) {
        if self.data == data {
            return;
        }
        self.speed.update(cx, |s, cx| {
            s.apply(data.speed, (data.speed != 1.).then_some(1.), w, cx)
        });
        self.data = data;
        cx.notify();
    }
}

impl Render for MotionSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel;
        let data = self.data.clone();
        let title = label("暂停键", "Pause key");
        let key = Button::new("pause-key")
            .small()
            .label(data.title().to_string())
            .accessibility_label(title)
            .dropdown_caret(true)
            .tooltip(data.hint())
            .dropdown_menu(move |mut menu, _, _| {
                for (index, key) in data.keys.iter().enumerate() {
                    if index == 4 {
                        menu = menu.separator();
                    }
                    let id = key.id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(key.title.clone())
                            .checked(key.id == data.pause)
                            .on_click(move |_, _, _| send(panel, "pin.pauseKey", "", &id)),
                    );
                }
                menu
            });
        let compact = panel == PANEL;
        div()
            .flex()
            .w_full()
            .gap(px(10.))
            .text_size(px(12.))
            .when(compact, |d| d.items_center())
            .when(!compact, |d| d.flex_col())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .justify_between()
                    .child(title)
                    .child(key),
            )
            .when(compact, |d| {
                d.child(div().w(px(1.)).h(px(16.)).bg(cx.theme().border))
            })
            .child(
                div()
                    .min_w_0()
                    .when(compact, |d| d.flex_1())
                    .child(self.speed.clone()),
            )
    }
}
