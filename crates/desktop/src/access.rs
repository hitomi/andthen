//! Permission status comes from the OS. Rendering an affordance is never a
//! request for permission; only a direct click sends a command.
use crate::{english, library::style, panels::send};
use andthen_application::{
    permissions::{Feature, Guide, Kind, Retry},
    workspace::DesktopWorkspace,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Selectable, Sizable,
    button::{Button, ButtonVariants},
    scroll::ScrollableElement,
};
use gpui_kit_assets::IconName;

const GUIDE: u8 = 2;

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

#[derive(PartialEq)]
struct Row {
    kind: Kind,
    title: String,
    usage: String,
    status: String,
    action: String,
    revision: u64,
    message: String,
    allowed: bool,
    focused: bool,
    control: bool,
    paste_settings: bool,
}
#[derive(Default, PartialEq)]
pub(crate) struct Snapshot {
    feature: Feature,
    rows: Vec<Row>,
    history: bool,
    restart: bool,
    pending: String,
    resume: String,
}

impl Snapshot {
    pub(crate) fn current() -> Self {
        let Some(app) = DesktopWorkspace::application() else {
            return Self::default();
        };
        Self::project(&app.permissions, DesktopWorkspace::history_paused())
    }

    fn project(access: &Guide, history_paused: bool) -> Self {
        let feature = access.feature();
        let rows = feature
            .permissions()
            .iter()
            .filter_map(|&kind| permission_row(access, kind))
            .collect();
        let retry = access.continuation();
        let resume = retry
            .map(|action| {
                let verb = if access.declined() {
                    label("重试", "Retry ")
                } else {
                    label("继续", "Continue ")
                };
                let name = match action {
                    Retry::Capture => label("截图", "Screenshot"),
                    Retry::Previous => label("截取上次区域", "Previous Area"),
                    Retry::Record => label("录屏", "Recording"),
                };
                format!("{verb}{name}")
            })
            .unwrap_or_default();
        Self {
            feature,
            rows,
            history: access.can_enable_history() && history_paused,
            restart: access.restart(),
            pending: retry.map(|r| r.id().to_owned()).unwrap_or_default(),
            resume,
        }
    }
}

fn permission_row(access: &Guide, kind: Kind) -> Option<Row> {
    use andthen_application::permissions::{Feedback, Status, Step};
    let feature = access.feature();
    let scoped = access.scoped();
    let value = access.status(kind)?;
    let focused = access.focus() == Some(kind);
    let control = kind == Kind::Control && scoped;
    let declined = kind == Kind::Screen && access.declined();
    let allowed = value == Status::Allowed && !declined;
    let title = match kind {
        Kind::Screen => label("屏幕与系统音频录制", "Screen & System Audio Recording"),
        Kind::Control if scoped => label("控制 Mac 与应用", "Control Mac and Apps"),
        Kind::Control => label("辅助功能", "Accessibility"),
        Kind::Paste => label("从其他应用粘贴", "Paste from Other Apps"),
        Kind::Microphone => label("麦克风（可选）", "Microphone (optional)"),
    };
    let target = access.target();
    let title = if control && let Some((_, app)) = &target {
        if english() {
            format!("Control {app}")
        } else {
            format!("控制「{app}」")
        }
    } else {
        title.to_owned()
    };
    let usage = match (feature, kind) {
        (Feature::Screenshot, _) => label(
            "只用截图，允许这一项即可。保存和复制截图都无需读取剪贴板，也可以关闭自动记录。",
            "This is the only permission needed for screenshots. Saving or copying a screenshot works without clipboard read access or automatic history.",
        ),
        (Feature::Recording, Kind::Screen) => label(
            "录制画面和系统声音共用这项权限。系统声音默认关闭。",
            "Screen and system audio use the same permission. System audio is off by default.",
        ),
        (Feature::Recording, _) => label(
            "仅在录屏时打开麦克风才会申请。只录画面或系统声音可以跳过。",
            "Requested when you turn on the microphone. Skip this for screen or system audio alone.",
        ),
        (Feature::Clipboard, _) => label(
            "快览、贴出当前剪贴板和自动记录需要读取剪贴板。你可以只用前两项，保持自动记录关闭。",
            "Quick Look, pinning clipboard content and automatic history read the clipboard. You can use the first two with history off.",
        ),
        (Feature::Selection, _) => label(
            "划词时读取选中的文字，快速粘贴和循环粘贴时把内容送回原应用。",
            "Read selected text and use Quick Paste or Cycle and Paste in other apps.",
        ),
        (Feature::SpecialCopy, Kind::Control) => label(
            "专用复制需要向原应用发送复制命令。",
            "Special Copy sends a copy command to the source app.",
        ),
        (Feature::SpecialCopy, _) => label(
            "读取刚复制的内容进行处理，无需开启自动记录。",
            "Read the newly copied content for processing. Automatic history can stay off.",
        ),
    };
    let status = match value {
        _ if declined => label("本次访问被拒绝", "Capture declined"),
        Status::Allowed if control && target.is_none() => label("全部应用", "All Apps"),
        Status::Allowed => label("已允许", "Allowed"),
        Status::Unavailable => label("未授权", "Not Allowed"),
        Status::Scoped => label("按应用授权", "Per App"),
        Status::Optional => label("按需申请", "On Demand"),
        Status::Denied => label("已拒绝", "Denied"),
        Status::Restricted => label("受限", "Restricted"),
        Status::Ask => label("每次询问", "Ask Every Time"),
        Status::System => label("系统默认", "System Default"),
    };
    let action = match access.step(kind, scoped) {
        Some(Step::Request) => label("申请权限…", "Request Access…"),
        Some(Step::Manage) => label("管理控制权限…", "Manage Access…"),
        Some(Step::Settings) => label("打开设置…", "Open Settings…"),
        Some(Step::Test) => label("测试读取…", "Test Read…"),
        None => "",
    };
    let message = match access.feedback() {
        _ if !focused => "",
        Some(Feedback::Tested) => label(
            "已测试读取，测试内容未写入历史。",
            "Read tested. No test data was saved to history.",
        ),
        Some(Feedback::Failed) => label(
            "未能打开系统设置，请稍后重试。",
            "Could not open System Settings. Try again later.",
        ),
        Some(Feedback::Settings) if control => label(
            "点 AndThen 旁的 ⓘ，用 Choose Apps 选择常用应用。",
            "Click ⓘ next to AndThen, then Choose Apps to select the apps you use.",
        ),
        Some(Feedback::Settings) => label(
            "请在系统设置中允许访问，这里会自动复查。",
            "Allow access in System Settings. AndThen will recheck automatically.",
        ),
        Some(Feedback::Waiting) => label(
            "正在自动复查。若没有看到系统提示，请打开设置，允许控制所需应用。",
            "Checking automatically. If no prompt appears, allow control of the app in System Settings.",
        ),
        None if kind == Kind::Control && allowed => label(
            "请回到原应用，重新选择文字或定位光标，再使用快捷键。",
            "Return to the original app, select text or position the cursor, then use the shortcut.",
        ),
        _ => "",
    };
    Some(Row {
        kind,
        title,
        usage: usage.into(),
        status: status.into(),
        action: action.into(),
        revision: access.revision(),
        message: message.into(),
        allowed,
        focused,
        control,
        paste_settings: focused
            && kind == Kind::Paste
            && value == Status::System
            && access.feedback().is_some(),
    })
}

fn row(data: &Row, panel: u8, index: usize, cx: &App) -> Div {
    let t = cx.theme();
    let muted = t.muted_foreground;
    let accent = t.primary;
    let (id, icon) = match data.kind {
        Kind::Screen => ("macwindow", IconName::Monitor),
        Kind::Paste => ("clipboard", IconName::Clipboard),
        Kind::Microphone => ("mic", IconName::Mic),
        Kind::Control => ("accessibility", IconName::Accessibility),
    };
    let revision = data.revision;
    let mut line = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Icon::new(icon)
                .size(px(17.))
                .text_color(if data.focused { accent } else { muted }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(data.title.clone()),
        )
        .when(data.allowed, |d| {
            d.child(
                Icon::new(IconName::CircleCheck)
                    .size(px(15.))
                    .text_color(rgb(0x36ab68)),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(12.))
                .text_color(muted)
                .child(data.status.clone()),
        );
    if !data.action.is_empty() {
        line = line.child(
            Button::new(("permission", data.kind as usize))
                .small()
                .label(data.action.clone())
                .accessibility_label(format!("{} {}", data.title, data.action))
                .on_click(move |_, _, _| send(panel, "access.command", id, &revision.to_string())),
        );
    }
    let mut body = div()
        .flex()
        .flex_col()
        .items_start()
        .pl(px(25.))
        .text_size(px(12.))
        .line_height(px(17.))
        .gap(px(5.))
        .text_color(muted)
        .child(data.usage.clone());
    if data.control && !data.allowed {
        body=body.child(label("可以一次选择多个常用应用。允许控制整台 Mac 会涉及其他应用和敏感数据，系统会逐项说明五类风险，最终只开启一项控制权限。",
            "You can select several apps at once. Allowing control of your entire Mac can expose sensitive data across apps. macOS describes five risks before granting one control permission."))
            .child(Button::new("control-help").small().ghost().text_color(accent)
                .label(label("了解 Apple 的权限说明","Read Apple’s guide")).on_click(move|_,_,_|send(panel,"access.help","accessibility","")));
    }
    if !data.message.is_empty() {
        body = body.child(div().text_color(t.foreground).child(data.message.clone()));
    }
    if data.paste_settings {
        body = body.child(
            Button::new("paste-settings")
                .small()
                .ghost()
                .text_color(accent)
                .label(label("打开粘贴设置…", "Open Paste Settings…"))
                .on_click(move |_, _, _| {
                    send(panel, "access.paste", "clipboard", &revision.to_string())
                }),
        );
    }
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(4.))
        .px(px(14.))
        .py(px(12.))
        .when(index > 0, |d| d.border_t_1().border_color(style::edge(cx)))
        .when(data.focused, |d| d.bg(accent.opacity(0.055)))
        .child(line)
        .child(body)
}
fn group(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .rounded(px(14.))
        .overflow_hidden()
        .bg(style::paper(cx))
        .border_1()
        .border_color(style::edge(cx))
        .shadow(style::lift(cx, false))
}
impl Snapshot {
    fn chooser(&self) -> Div {
        let options = [
            (Feature::Screenshot, label("截图", "Screenshots")),
            (Feature::Recording, label("录屏", "Recording")),
            (Feature::Clipboard, label("剪贴板", "Clipboard")),
            (Feature::Selection, label("划词与粘贴", "Selection & Paste")),
            (Feature::SpecialCopy, label("专用复制", "Special Copy")),
        ];
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .gap(px(5.))
            .children(options.into_iter().map(|(feature, name)| {
                Button::new(("permission-feature", feature as usize))
                    .small()
                    .rounded(px(8.))
                    .label(name)
                    .selected(self.feature == feature)
                    .on_click(move |_, _, _cx| {
                        if let Some(app) = DesktopWorkspace::application() {
                            app.permissions.select(feature);
                            #[cfg(target_os = "macos")]
                            _cx.defer(crate::shell::refresh_permissions);
                        }
                    })
            }))
    }
    pub(crate) fn settings(&self, cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.chooser())
            .child(group(cx).children(self.rows.iter().enumerate().map(|(i, r)| row(r, 1, i, cx))))
    }
}

pub(crate) struct Access {
    data: Snapshot,
    scroll: ScrollHandle,
    confirm: bool,
}
impl Access {
    pub(crate) fn new(_w: &mut Window, _cx: &mut Context<Self>) -> Self {
        #[cfg(target_os = "macos")]
        watch(_cx, GUIDE).detach();
        Self {
            data: Snapshot::current(),
            scroll: ScrollHandle::new(),
            confirm: false,
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let next = Snapshot::current();
        if next == self.data {
            return;
        }
        if self.data.feature != next.feature {
            self.scroll.scroll_to_item(0);
        }
        if let Some((index, item)) = next.rows.iter().enumerate().find(|(_, r)| r.focused)
            && self
                .data
                .rows
                .get(index)
                .is_none_or(|r| !r.focused || r.title != item.title || r.message != item.message)
        {
            self.scroll.scroll_to_item(index);
        }
        self.confirm &= next.restart;
        self.data = next;
        cx.notify();
    }
}
impl Render for Access {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let mut body = div()
            .id("permissions-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .p(px(16.))
            .gap(px(8.));
        for (index, item) in self.data.rows.iter().enumerate() {
            let mut cell = group(cx).child(row(item, GUIDE, 0, cx));
            if item.kind == Kind::Screen && self.data.restart {
                cell = cell.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(14.))
                        .pb(px(10.))
                        .child(div().flex_1().text_size(px(12.)).child(label(
                            "已打开屏幕录制开关，仍未生效？",
                            "Screen recording still unavailable after enabling access?",
                        )))
                        .child(
                            Button::new("restart")
                                .small()
                                .label(label("重启 AndThen…", "Restart AndThen…"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm = true;
                                    cx.notify()
                                })),
                        ),
                );
            }
            body = body.child(cell.id(("permission-row", index)));
        }
        if self.data.history {
            body = body.child(
                group(cx).child(
                    div()
                        .flex()
                        .p(px(12.))
                        .items_center()
                        .justify_between()
                        .child(label("自动记录已关闭", "Automatic history is off"))
                        .child(
                            Button::new("history")
                                .small()
                                .label(label("开启剪贴板记录…", "Enable clipboard history…"))
                                .on_click(|_, _, _| send(GUIDE, "history", "", "")),
                        ),
                ),
            );
        }
        let pending = self.data.pending.clone();
        let mut root=div().relative().size_full().flex().flex_col().bg(style::canvas(cx)).text_color(t.foreground).text_size(px(13.))
            .capture_key_down(cx.listener(|this,e:&KeyDownEvent,w,cx|{
                if e.keystroke.key=="escape" && !e.keystroke.modifiers.modified() {
                    if this.confirm {this.confirm=false;cx.notify()}else{w.remove_window()}
                    cx.stop_propagation()
                }
            }))
            .child(div().px(px(20.)).pt(px(12.)).flex().flex_col().gap(px(4.))
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(label("你想使用什么功能？","What do you want to use?")))
                .child(div().text_color(t.muted_foreground).child(label("选择功能查看所需权限。从系统设置返回后会自动复查。","Choose a feature to see its permissions. AndThen rechecks when you return.")))
                .child(div().pt(px(8.)).child(self.data.chooser())))
            .child(body.vertical_scrollbar(&self.scroll))
            .child(div().flex().flex_shrink_0().items_center().gap(px(8.)).px(px(16.)).py(px(12.))
                .child(Button::new("check").small().ghost().icon(IconName::RefreshCw).label(label("重新检查","Check again"))
                    .on_click(|_,_,_|send(GUIDE,"check","","")))
                .child(div().flex_1())
                .when(!pending.is_empty(),|d|d.child(Button::new("resume").small().primary().label(self.data.resume.clone())
                    .on_click(move|_,_,_|send(GUIDE,"resume",&pending,""))))
                .child(Button::new("done").small().label(label("完成","Done")).on_click(|_,w,_|w.remove_window())));
        if self.confirm {
            root=root.child(div().absolute().inset_0().occlude().bg(black().opacity(0.18)).flex().items_center().justify_center()
                .child(group(cx).w(px(344.)).p(px(18.)).gap(px(12.)).shadow(style::lift(cx,true))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label("保存并重启 AndThen？","Save and restart AndThen?")))
                    .child(label("笔记和贴窗会先保存。请先保留未发送的输入，重启后会重新检查权限。","Notes and pins will be saved. Save any unsent input before restarting. Access will be checked again."))
                    .child(div().flex().justify_end().gap(px(8.))
                        .child(Button::new("cancel").small().label(label("取消","Cancel")).on_click(cx.listener(|this,_,_,cx|{this.confirm=false;cx.notify()})))
                        .child(Button::new("restart-now").small().primary().label(label("重启","Restart")).on_click(cx.listener(|this,_,_,cx|{
                            this.confirm=false;cx.notify();send(GUIDE,"restart","","");
                        }))))));
        }
        root
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn watch<T: 'static>(cx: &mut Context<T>, panel: u8) -> Task<()> {
    cx.spawn(async move |weak, cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1100))
                .await;
            if weak.upgrade().is_none() {
                break;
            }
            send(panel, "check", "", "");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{Feature, Guide, Kind, Snapshot};
    use andthen_application::permissions::{Status, System};

    struct Passive;
    impl System for Passive {
        fn scoped_control(&self) -> bool {
            false
        }
        fn status(&self, kind: Kind, _: Option<&str>) -> Status {
            match kind {
                Kind::Microphone => Status::Optional,
                Kind::Paste => Status::System,
                _ => Status::Allowed,
            }
        }
        fn request(&self, _: Kind, _: Option<&str>) {
            panic!("unexpected request")
        }
        fn settings(&self, _: Kind) -> bool {
            panic!("unexpected settings")
        }
        fn changed(&self, _: Kind, _: Status) {}
    }

    #[test]
    fn each_feature_shows_only_relevant_permissions_and_history_offer() {
        use Kind::*;
        let guide = Guide::default();
        guide.refresh(&Passive);
        for (feature, expected) in [
            (Feature::Screenshot, &[Screen][..]),
            (Feature::Recording, &[Screen, Microphone]),
            (Feature::Clipboard, &[Paste]),
            (Feature::Selection, &[Control]),
            (Feature::SpecialCopy, &[Control, Paste]),
        ] {
            guide.select(feature);
            let view = Snapshot::project(&guide, true);
            assert_eq!(
                view.rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(view.history, feature == Feature::Clipboard);
            assert!(!Snapshot::project(&guide, false).history);
            if feature == Feature::Recording {
                assert!(view.rows[1].action.is_empty());
            }
        }
    }
}
