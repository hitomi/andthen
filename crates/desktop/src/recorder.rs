//! GPUI owns the chooser, outline and transport controls. Each recording
//! stage has a distinct token so a queued preview click cannot stop a take.
mod chooser;
pub(crate) mod driver;
// Exercise the OS-independent Windows token registry on macOS CI too.
#[cfg(all(test, not(windows)))]
#[path = "platform/windows/recording/source/targets.rs"]
mod targets;

use crate::{
    library::style,
    overlay::{floating_button, floating_tool as tool, toolbar},
};
use andthen_core::Rect;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

use std::sync::Arc;

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

use andthen_application::recording::panel::{
    Intent, Mode, Snapshot, Surface as PanelSurface, Target,
};
use driver::{projection, send};

pub(crate) struct Recorder {
    token: u64,
    data: Snapshot,
    view: WeakEntity<Self>,
    take: Option<std::rc::Rc<andthen_application::recording::output::Take>>,
    focus: FocusHandle,
    image: Option<Arc<RenderImage>>,
    interaction: chooser::Interaction,
}

fn hint(title: &str, shortcut: &str) -> String {
    if shortcut.is_empty() {
        title.into()
    } else {
        format!("{title}  {shortcut}")
    }
}

fn row() -> Div {
    div().flex().items_center().gap(px(3.))
}

impl Recorder {
    pub(crate) fn new(token: u64, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        cx.observe_window_activation(w, |view, w, cx| {
            #[cfg(target_os = "macos")]
            if w.is_window_active() {
                crate::platform::recording::activated(view.token);
            }
            if !w.is_window_active() && view.interaction.drag.is_some() {
                // Command-Tab or opening a permission sheet can swallow the
                // mouse-up outside the chooser. Release the hotkey gate.
                view.interaction = Default::default();
                send(view.token, Intent::Abort);
                cx.notify();
            }
        })
        .detach();
        cx.on_release(|s, cx| {
            if let Some(image) = s.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            token,
            focus,
            data: Snapshot::default(),
            view: cx.weak_entity(),
            take: None,
            image: None,
            interaction: Default::default(),
        }
    }

    pub(crate) fn apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = projection(self.token) else {
            return;
        };
        if data.preview_key != self.data.preview_key || data.mode != self.data.mode {
            if self.interaction.drag.is_some() {
                send(self.token, Intent::Abort);
            }
            self.interaction = Default::default();
        }
        let preview = if data.new_frame {
            crate::raster::take(self.token, 0)
        } else {
            None
        };
        if (data.preview_key != self.data.preview_key || preview.is_some())
            && let Some(image) = self.image.take()
        {
            cx.drop_image(image, Some(w));
        }
        if let Some(preview) = preview {
            self.image = Some(preview);
        }
        if self.take.is_none()
            && matches!(data.surface, PanelSurface::Setup | PanelSurface::Chooser)
            && let Some(app) = andthen_application::workspace::DesktopWorkspace::application()
        {
            self.take = Some(app.outputs.begin(crate::recording_output::location()));
        }
        self.data = data;
        self.project_folder();
        cx.notify();
    }

    fn keyboard(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        let modifiers = e.keystroke.modifiers;
        if !matches!(
            self.data.surface,
            PanelSurface::Chooser | PanelSurface::Setup
        ) {
            return;
        }
        let op = match key {
            "w" if modifiers.platform => Intent::Close,
            "escape" if self.interaction.drag.is_some() => {
                self.interaction = Default::default();
                cx.notify();
                Intent::Abort
            }
            "escape" => Intent::Cancel,
            "enter"
                if self.data.can_toggle
                    && self.interaction.drag.is_none()
                    && !modifiers.modified()
                    && !e.is_held =>
            {
                Intent::Toggle
            }
            _ => return,
        };
        send(self.token, op);
        cx.stop_propagation();
    }

    fn project_folder(&mut self) {
        if let Some(take) = &self.take {
            self.data.folder = crate::recording_output::display(take.location().as_ref());
            self.data.error = take.error().unwrap_or_default().into();
        }
    }

    fn choose_folder(&self, button: Button) -> Button {
        let Some(take) = &self.take else {
            return button.disabled(true);
        };
        let view = self.view.clone();
        let take = std::rc::Rc::downgrade(take);
        button.on_click(move |_, w, cx| {
            let Some(take) = take.upgrade().filter(|t| t.start_picker()) else {
                return;
            };
            let owner = w.window_handle();
            let weak = view.clone();
            cx.spawn(async move |cx| {
                let result = crate::recording_output::choose(owner, cx).await;
                let _ = weak.update(cx, |s, cx| {
                    take.finish_picker(result);
                    s.project_folder();
                    cx.notify();
                });
            })
            .detach();
        })
    }
    fn command(&self, op: Intent, button: Button) -> Button {
        let token = self.token;
        button.on_click(move |_, _, _| send(token, op))
    }

    fn options(&self, labels: bool, folder: bool, cx: &App) -> Div {
        use IconName::*;
        let s = &self.data;
        let mut group = row().flex_shrink_0();
        for (id, op, title, on, icon) in [
            (
                "system",
                Intent::System,
                label("系统声音", "System"),
                s.system,
                if s.system { Volume2 } else { VolumeX },
            ),
            (
                "mic",
                Intent::Mic,
                label("麦克风", "Mic"),
                s.mic,
                if s.mic { Mic } else { MicOff },
            ),
            (
                "cursor",
                Intent::Cursor,
                label("录制光标", "Cursor"),
                s.cursor,
                if s.cursor {
                    MousePointer2
                } else {
                    MousePointer2Off
                },
            ),
            (
                "pins",
                Intent::Pins,
                label("包含贴窗", "Pins"),
                s.pins,
                if s.pins { Pin } else { PinOff },
            ),
        ] {
            #[cfg(windows)]
            if op == Intent::Pins && s.mode == Mode::Window {
                continue;
            }
            if op == Intent::Cursor && !cfg!(windows) {
                group = group.child(div().mx(px(2.)).w(px(1.)).h(px(15.)).bg(style::edge(cx)));
            }
            let blocked = op == Intent::Mic && s.denied;
            let tip = if blocked {
                label("打开麦克风设置…", "Open microphone settings…")
            } else if op == Intent::Pins {
                label("包含当前和新开的贴窗", "Include existing and new pins")
            } else if op == Intent::System {
                label("录制系统声音", "Record system audio")
            } else {
                title
            };
            let button = tool(id, icon, tip)
                .when(labels, |b| b.w_auto().px(px(8.)).label(title))
                .when(blocked, |b| b.text_color(cx.theme().danger))
                .selected(on)
                .disabled(s.checking || (op == Intent::Mic && s.requesting));
            group = group.child(self.command(op, button));
        }
        group.when(folder, |row| row.child(self.folder(false)))
    }

    fn folder(&self, name: bool) -> Button {
        let s = &self.data;
        let ok = s.error.is_empty();
        let tooltip = if ok { &s.folder } else { &s.error };
        let button = tool(
            "folder",
            if ok {
                IconName::Folder
            } else {
                IconName::FolderX
            },
            tooltip.clone(),
        )
        .disabled(s.checking)
        .when(name, |b| {
            let path = s
                .folder
                .rsplit(['/', '\\'])
                .next()
                .filter(|x| !x.is_empty())
                .unwrap_or(&s.folder);
            b.w_auto().max_w(px(158.)).px(px(6.)).child(
                div()
                    .text_size(px(12.))
                    .min_w_0()
                    .truncate()
                    .child(path.to_owned()),
            )
        });
        self.choose_folder(button)
    }

    fn actions(&self, live: bool) -> Div {
        let s = &self.data;
        let (toggle_key, snapshot_key) =
            andthen_application::workspace::DesktopWorkspace::application()
                .and_then(|app| {
                    app.preferences
                        .get()
                        .map(|profile| profile.recording_keys(crate::english()))
                })
                .unwrap_or_default();
        let snapshot = if s.saved {
            label("截图已保存", "Snapshot saved")
        } else if s.capturing {
            label("正在保存截图…", "Saving snapshot…")
        } else {
            label("截图并保存到资料库", "Save snapshot to library")
        };
        let camera = tool(
            "snapshot",
            if s.saved {
                IconName::Check
            } else {
                IconName::Camera
            },
            hint(snapshot, &snapshot_key),
        )
        .disabled(!s.can_snapshot || self.interaction.drag.is_some());
        let caption = if live {
            label("停止", "Stop")
        } else {
            label("开始录制", "Record")
        };
        let tip = if live {
            label("停止录制", "Stop recording")
        } else {
            label("开始录制", "Start recording")
        };
        let record = floating_button("toggle", hint(tip, &toggle_key))
            .danger()
            .small()
            .rounded(px(10.))
            .flex_shrink_0()
            .w(px(if live { 76. } else { 94. }))
            .h(px(30.))
            .label(caption)
            .icon(if live {
                IconName::Square
            } else {
                IconName::CircleDot
            })
            .disabled(!s.can_toggle || self.interaction.drag.is_some());
        row()
            .flex_shrink_0()
            .child(self.command(Intent::Snapshot, camera))
            .child(self.command(Intent::Toggle, record))
    }

    fn live(&self, cx: &App) -> Div {
        let token = self.token;
        if let Some((version, path)) = driver::bar(token).and_then(|d| d.recovery()) {
            return toolbar(cx)
                .child(
                    div()
                        .pl(px(7.))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .child(label("视频已保存，未入库", "Saved outside library")),
                )
                .child(
                    floating_button(
                        "retry-registration",
                        format!(
                            "{}\n{path}",
                            label("请检查资料库空间", "Check free space in the library")
                        ),
                    )
                    .small()
                    .primary()
                    .label(label("重试入库", "Retry"))
                    .on_click(move |_, _, _| driver::recover(token, version, true)),
                )
                .child(
                    tool(
                        "keep-file",
                        IconName::X,
                        label("仅保留视频文件", "Keep file only"),
                    )
                    .on_click(move |_, _, _| driver::recover(token, version, false)),
                );
        }
        let s = &self.data;
        toolbar(cx)
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .pl(px(7.))
                    .gap(px(8.))
                    .when(s.saving, |r| r.child(Spinner::new().small()))
                    .when(!s.saving, |r| {
                        r.child(
                            div()
                                .rounded_full()
                                .size(px(9.))
                                .bg(rgb(0xf0444d))
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(s.status.clone()),
                    ),
            )
            .child(self.actions(true))
    }

    fn setup(&self, w: &Window, cx: &App) -> Div {
        let s = &self.data;
        let compact = w.viewport_size().height > px(60.);
        let target = row()
            .flex_1()
            .min_w_0()
            .child(self.command(
                Intent::Close,
                tool(
                    "close",
                    IconName::X,
                    label("关闭录屏和截图", "Close recording and capture"),
                ),
            ))
            .child(self.command(
                Intent::Cancel,
                tool(
                    "back",
                    IconName::ChevronLeft,
                    label("返回截图  Esc", "Back to capture  Esc"),
                ),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        row()
                            .max_w_full()
                            .text_size(px(12.))
                            .gap(px(6.))
                            .when(s.mode == Mode::Window, |r| {
                                r.child(div().font_weight(FontWeight::SEMIBOLD).child(if s.pins {
                                    label("固定范围", "Fixed area")
                                } else {
                                    label("跟随窗口", "Follow window")
                                }))
                            })
                            .child(div().truncate().child(s.size.clone())),
                    )
                    .when(!s.error.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .max_w_full()
                                .text_color(cx.theme().danger)
                                .text_size(px(10.5))
                                .child(s.error.clone()),
                        )
                    })
                    .when(s.error.is_empty() && s.mode == Mode::Window, |d| {
                        d.child(
                            div()
                                .truncate()
                                .max_w_full()
                                .text_color(cx.theme().muted_foreground)
                                .text_size(px(10.5))
                                .child(if s.pins {
                                    label("移动或缩放会停止录制", "Stops on move or resize")
                                } else {
                                    label(
                                        "移出本屏或关闭会停止录制",
                                        "Stops off-screen or on close",
                                    )
                                }),
                        )
                    })
                    .when(s.error.is_empty() && s.mode != Mode::Window, |d| {
                        d.child(
                            div()
                                .truncate()
                                .max_w_full()
                                .text_color(cx.theme().muted_foreground)
                                .text_size(px(10.5))
                                .child(label("不含截图标注", "Excludes markup")),
                        )
                    }),
            );
        let controls = row()
            .flex_shrink_0()
            .child(self.options(false, true, cx))
            .child(self.actions(false));
        toolbar(cx)
            .when(compact, |bar| bar.flex_col().justify_center().py(px(5.)))
            .child(target.when(compact, |r| r.w_full()))
            .child(controls)
    }
}

impl Render for Recorder {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _tips = crate::overlay::rendering_toolbar(w);
        let body = match self.data.surface {
            PanelSurface::Outline { live } => {
                return div()
                    .size_full()
                    .rounded(px(3.))
                    .border_2()
                    .border_color(if live {
                        rgb(0xf0444d).into()
                    } else {
                        cx.theme().primary
                    })
                    .into_any_element();
            }
            PanelSurface::Setup => self.setup(w, cx),
            PanelSurface::Live => self.live(cx),
            PanelSurface::Chooser => self.chooser(w, cx),
            PanelSurface::Hidden => div(),
        };
        body.track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keyboard))
            .into_any_element()
    }
}

#[cfg(windows)]
pub(crate) fn schedule_change() {
    if let Some(cx) = crate::platform::recording::app() {
        cx.spawn(async move |cx| changed(cx)).detach()
    }
}
pub(crate) fn changed(cx: &mut gpui::AsyncApp) {
    crate::feedback::sync_warning(cx);
    let Some(app) = andthen_application::workspace::DesktopWorkspace::application() else {
        return;
    };
    let mut messages = Vec::new();
    if let Some(profile) = app.preferences.get() {
        let issue = profile.recording_scope(app.recorder.shortcut_scope());
        if !issue.is_empty() {
            messages.push(issue);
        }
    }
    if let Some(note) = app.recorder.notice() {
        messages.push(note.message(crate::english()));
    }
    if !messages.is_empty() {
        cx.update(|cx| crate::feedback::show(messages.join("\n"), cx));
    }
    // Timer ticks only need the status item. A warning replacing another
    // warning must invalidate the library too, even when both are nonempty.
    thread_local! {static SHOWN:std::cell::RefCell<Option<std::sync::Weak<andthen_application::recording::report::Warning>>>=const{std::cell::RefCell::new(None)};}
    let warning = app.recorder.warning();
    let changed = SHOWN.with_borrow_mut(|last| {
        let changed = match (last.as_ref(), warning.as_ref()) {
            (None, None) => false,
            (Some(old), Some(new)) => !old.ptr_eq(&std::sync::Arc::downgrade(new)),
            _ => true,
        };
        if changed {
            *last = warning.as_ref().map(std::sync::Arc::downgrade);
        }
        changed
    });
    if changed {
        crate::library::routes::schedule(andthen_application::library::Work::Reload);
    }
}
