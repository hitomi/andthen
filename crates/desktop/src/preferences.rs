//! GPUI owns settings navigation state, gestures and confirmations. Native
//! adapters supply OS permissions, application icons and file picker results.
mod advanced;
mod capture;
mod general;
mod shortcuts;
use crate::{
    library::style,
    panels,
    pin_manager::{MotionDefaults, MotionSettings},
};
use andthen_application::preferences::PinWheel;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    switch::Switch,
};
use gpui_kit_assets::IconName;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}
fn machine() -> Option<std::rc::Rc<andthen_application::preferences::Profile>> {
    andthen_application::workspace::DesktopWorkspace::application()?
        .preferences
        .get()
        .cloned()
}
fn send(op: &str, id: &str, value: &str) {
    if op == "manage" {
        crate::platform::manage_follow_ups();
        return;
    }
    if let Some(profile) = machine() {
        if op == "dismiss" {
            profile.dismiss();
        }
        if let Some(effect) = profile.panel_edit(op, id, value, crate::english()) {
            if !effect.is_empty() {
                if effect == "refreshHistory" {
                    use crate::platform::input::ClipboardSource;
                    if let (Some(app), Ok(sequence)) = (
                        andthen_application::workspace::DesktopWorkspace::application(),
                        crate::platform::System.sequence(),
                    ) {
                        app.clipboard(sequence.0 as i64).resume(sequence.0 as i64);
                    }
                } else {
                    panels::send(1, effect, "", "");
                }
            }
            return;
        }
    }
    panels::send(1, op, id, value)
}
pub(crate) fn choose_applications(
    list: &str,
    cx: &mut AsyncApp,
    choose: impl FnOnce() -> Option<Vec<Option<String>>>,
) {
    use crate::platform::input::ClipboardSource;
    use andthen_application::workspace::DesktopWorkspace;
    let tab = if list == "history" {
        "tab.privacy"
    } else {
        "tab.general"
    };
    let Some(owner) = cx.update(|cx| crate::shell::settings_tab(cx, tab)) else {
        return;
    };
    let Some(profile) = machine() else { return };
    let Some(picked) = choose() else { return };
    if cx.update(|cx| crate::shell::settings_tab(cx, tab)) != Some(owner)
        || !machine().is_some_and(|live| std::rc::Rc::ptr_eq(&live, &profile))
    {
        return;
    }
    if profile.add_applications(list, picked, crate::english())
        && let (Some(app), Ok(sequence)) = (
            DesktopWorkspace::application(),
            crate::platform::System.sequence(),
        )
    {
        app.clipboard(sequence.0 as i64).resume(sequence.0 as i64);
    }
}

fn command(op: &str) {
    send(op, "", "")
}
fn flag(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

struct Application {
    id: String,
    name: String,
    icon: Option<Vec<u8>>,
}
struct Key {
    id: String,
    title: String,
    value: String,
    issue: String,
    detail: String,
}
struct Tool {
    id: String,
    title: String,
    hint: String,
}
#[derive(Default)]
struct Ocr {
    generation: u64,
    current: String,
    next: String,
    rejected: String,
    issue: String,
    previous: String,
    fast: bool,
    warn: bool,
    restart: bool,
    undo: bool,
    busy: bool,
}
#[derive(Default)]
struct Snapshot {
    tab: String,
    feedback: String,
    trial: bool,
    history: bool,
    hint: bool,
    bubble: bool,
    fold: bool,
    pin_wheel: PinWheel,
    language: String,
    list: String,
    notifications: bool,
    requesting: bool,
    apps: Vec<Application>,
    access: crate::access::Snapshot,
    globals: Vec<Key>,
    actions: Vec<Key>,
    edit: Vec<Key>,
    cycle: Option<Key>,
    cycling: bool,
    previous: String,
    listening: String,
    global_issue: String,
    can_retry_keys: bool,
    motion: Option<MotionDefaults>,
    double_click: andthen_application::preferences::tools::DoubleClick,
    include_pins: bool,
    standard: bool,
    checking: bool,
    can_reset_folder: bool,
    tools: Vec<Tool>,
    order: Vec<String>,
    capacity: usize,
    folder: String,
    path: String,
    ocr: Option<Ocr>,
}

impl Snapshot {
    fn project(&mut self, profile: &andthen_application::preferences::Profile) {
        use andthen_application::preferences::{Mode, hotkeys, tools};
        let en = crate::english();
        match self.tab.as_str() {
            "tab.general" | "tab.privacy" => {
                self.trial = andthen_application::workspace::DesktopWorkspace::is_trial();
                self.language = profile.language().tag().into();
                self.requesting = profile.requesting_notifications();
                let (input, fold, notifications) = profile.panel();
                self.history = input.record;
                self.hint = input.copy_hint;
                self.bubble = input.bubble;
                self.fold = fold;
                self.pin_wheel = profile.pin_wheel();
                self.notifications = notifications;
                let (list, ids) = if self.tab == "tab.privacy" {
                    ("history", input.ignored_copies)
                } else {
                    match input.selection_app_mode {
                        Mode::Allowlist => ("allowlist", input.allowed_selections),
                        Mode::Blocklist => ("blocklist", input.ignored_selections),
                    }
                };
                self.list = list.to_owned();
                // Names and icons may arrive after a native picker closed.
                let mut native = std::mem::take(&mut self.apps)
                    .into_iter()
                    .map(|app| (app.id.clone(), app))
                    .collect::<HashMap<_, _>>();
                self.apps = ids
                    .into_iter()
                    .map(|id| {
                        native.remove(&id).unwrap_or_else(|| {
                            #[cfg(target_os = "macos")]
                            if let Some((name, icon)) = crate::platform::application_info(&id) {
                                return Application { id, name, icon };
                            }
                            Application {
                                name: id.clone(),
                                id,
                                icon: None,
                            }
                        })
                    })
                    .collect();
            }
            "tab.shortcuts" => {
                let keys = profile.hotkeys(en);
                let key = |id: &str, title: &str, detail: &str| {
                    let binding = keys.rows.get(id);
                    Key {
                        id: id.to_string(),
                        title: title.to_string(),
                        detail: detail.to_string(),
                        value: binding
                            .map(|k| k.value.clone())
                            .filter(|k| !k.is_empty())
                            .unwrap_or_else(|| label("未设置", "Unassigned").into()),
                        issue: binding.map(|k| k.issue.clone()).unwrap_or_default(),
                    }
                };
                self.globals=hotkeys::GLOBALS.iter().map(|&(id,title)|{
                    let help=match id{
                        #[cfg(windows)]
                        hotkeys::windows::QR_OR_PIN=>label("将剪贴板文字转成二维码，或将图片贴在屏幕上。","Create a QR code from clipboard text or pin an image."),
                        "录屏快速截图"=>label("仅在准备录屏和录制期间生效，截图直接保存到资料库。","Save a snapshot to the library while preparing or recording."),
                        "开始或停止录制"=>label("选好录屏范围后，按一次开始录制，再按一次停止并保存。","After selecting a region, press once to record and again to stop and save."),
                        _=>"",
                    };
                    key(id,if en {title}else{id},help)
                }).collect();
                self.cycle = Some(key(
                    hotkeys::CYCLE,
                    label("循环选择并粘贴", "Cycle and paste"),
                    "",
                ));
                self.cycling = keys.cycle;
                self.actions = andthen_application::editor::menu::Projection::active_shortcuts(en)
                    .into_iter()
                    .map(|(id, title)| key(&id, &title, ""))
                    .collect();
                self.motion = Some(MotionDefaults::from_profile(profile));
                self.listening = keys.listening;
                self.previous = keys.previous;
                self.global_issue = keys.issue;
                self.can_retry_keys = keys.can_retry;
                let map = profile.capture().keys;
                self.edit = tools::EDIT
                    .into_iter()
                    .map(|(id, _)| Key {
                        id: id.into(),
                        title: tools::label(id, en).into(),
                        detail: String::new(),
                        issue: String::new(),
                        value: map.get(id).cloned().unwrap_or_default(),
                    })
                    .collect();
            }
            #[cfg(windows)]
            "tab.advanced" => {
                self.ocr.get_or_insert_with(|| Ocr {
                    current: label("正在检查…", "Checking…").into(),
                    ..Ocr::default()
                });
            }
            #[cfg(target_os = "macos")]
            "tab.advanced" => {
                let state = profile.recognition();
                let issue = |check| profile.recognition_issue(check);
                let name = |fast| {
                    if fast {
                        label("Vision 快速", "Vision Fast")
                    } else {
                        label("Vision 精确", "Vision Accurate")
                    }
                };
                let rejected = if state.rejected.id != 0 {
                    let mode = name(state.rejected.fast);
                    let problem = issue(state.rejected);
                    if en {
                        format!("“{mode}” was not saved. {problem}")
                    } else {
                        format!("未保存「{mode}」。{problem}")
                    }
                } else {
                    String::new()
                };
                let previous = if !state.current.available && state.previous.id != 0 {
                    let mode = name(state.previous.fast);
                    let problem = issue(state.previous);
                    if en {
                        format!("“{mode}” also failed at startup. {problem}")
                    } else {
                        format!("本次启动时「{mode}」也未通过检查。{problem}")
                    }
                } else {
                    String::new()
                };
                self.ocr = Some(Ocr {
                    generation: state.next.id,
                    current: if state.current.available {
                        name(state.current.fast).into()
                    } else {
                        String::new()
                    },
                    next: name(state.next.fast).into(),
                    rejected,
                    previous,
                    issue: issue(state.next),
                    fast: state.next.fast,
                    warn: state.warn,
                    restart: state.needs_restart,
                    undo: state.can_undo,
                    busy: state.needs_restart
                        && andthen_application::workspace::DesktopWorkspace::restart_blocked(),
                });
                self.feedback = if profile.recognition_save_failed() {
                    label("无法保存设置。", "Settings could not be saved.").into()
                } else {
                    String::new()
                };
            }
            "tab.capture" => {
                let location = crate::recording_output::location();
                self.path = crate::recording_output::display(location.as_ref());
                self.folder = self.path.clone();
                self.can_reset_folder = self.checking
                    || matches!(
                        location,
                        Some(andthen_application::recording::output::Location::User(_))
                    );
                let capture = profile.capture();
                self.tools = tools::TOOLS
                    .iter()
                    .map(|&id| {
                        let title = tools::label(id, en);
                        let hint = capture
                            .keys
                            .get(id)
                            .map(|k| format!("{title} ({k})"))
                            .unwrap_or_else(|| title.into());
                        Tool {
                            id: id.into(),
                            title: title.into(),
                            hint,
                        }
                    })
                    .collect();
                self.double_click = capture.double_click;
                self.include_pins = capture.include_pins;
                self.standard = capture.standard();
                self.order = capture.tools;
                self.capacity = tools::VISIBLE;
            }
            _ => (),
        }
    }
}

fn line() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .min_w_0()
        .flex_shrink_0()
}
fn small(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(11.5))
        .line_height(px(16.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}
fn warning(text: &str, cx: &App) -> Div {
    line()
        .py(px(8.))
        .child(
            Icon::new(IconName::CircleAlert)
                .size(px(16.))
                .text_color(rgb(0xd5861e)),
        )
        .child(small(text.to_owned(), cx).flex_1().min_w_0())
}

fn title(text: &'static str) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(3.))
        .child(text)
}
fn section(text: &'static str, content: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .flex_shrink_0()
        .child(title(text))
        .child(content)
}
fn group(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded(px(13.))
        .bg(style::paper(cx))
        .border_1()
        .border_color(style::edge(cx))
        .shadow(style::lift(cx, false))
        .px(px(15.))
}
fn divider(cx: &App) -> Div {
    div().w_full().h(px(1.)).bg(style::edge(cx)).flex_shrink_0()
}
fn row(title: impl Into<SharedString>, caption: &str, control: impl IntoElement, cx: &App) -> Div {
    line()
        .min_h(px(41.))
        .py(px(8.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .gap(px(3.))
                .child(title.into())
                .when(!caption.is_empty(), |d| {
                    d.child(small(caption.to_owned(), cx))
                }),
        )
        .child(control)
}
fn toggle(op: &'static str, title: &'static str, on: bool) -> Switch {
    Switch::new(op)
        .small()
        .accessibility_label(title)
        .checked(on)
        .on_change(move |value, _, _| send(op, "", flag(*value)))
}
fn action(op: &'static str, title: &'static str) -> Button {
    Button::new(op)
        .small()
        .rounded(px(8.))
        .label(title)
        .on_click(move |_, w, cx| match op {
            "later" => w.remove_window(),
            "shortcuts" => cx.defer(|cx| crate::shell::show("tab.shortcuts", true, cx)),
            _ => command(op),
        })
}
fn icon_btn(id: impl Into<ElementId>, icon: IconName, tip: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .w(px(26.))
        .h(px(26.))
        .rounded(px(8.))
        .icon(icon)
        .tooltip(tip)
        .accessibility_label(tip)
}
fn picker(
    op: &'static str,
    value: &str,
    options: &[(&'static str, &'static str)],
) -> impl IntoElement {
    let current = value.to_owned();
    let options = options.to_vec();
    let caption = options
        .iter()
        .find(|v| v.0 == current)
        .unwrap_or(&options[0])
        .1;
    Button::new(op)
        .small()
        .rounded(px(8.))
        .label(caption)
        .dropdown_caret(true)
        .dropdown_menu(move |mut m, _, _| {
            for &(id, title) in &options {
                m = m.item(
                    PopupMenuItem::new(title)
                        .checked(current == id)
                        .on_click(move |_, _, _| send(op, "", id)),
                );
            }
            m
        })
}

enum Confirm {
    Reset,
    Restart(String),
}
pub(crate) struct Preferences {
    data: Snapshot,
    restart_watch: Option<Task<()>>,
    folder_task: Option<Task<()>>,
    #[cfg(target_os = "macos")]
    permissions_watch: Option<Task<()>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    motion: Entity<MotionSettings>,
    selected: BTreeSet<String>,
    anchor: Option<String>,
    apps: HashMap<String, Arc<Image>>,
    selected_tool: Option<String>,
    drag: Option<capture::Drag>,
    confirm: Option<Confirm>,
    notice: String,
    dismissed_issue: String,
}
impl Preferences {
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        #[cfg(windows)]
        cx.observe_window_activation(w, |_, w, _| {
            if !w.is_window_active()
                && let Some(profile) = machine()
            {
                profile.cancel_shortcut();
            }
        })
        .detach();
        if let Some(profile) = machine() {
            let (sender, updates) = async_channel::bounded(1);
            profile.observe(move || {
                let _ = sender.try_send(());
            });
            cx.spawn(async move |weak, cx| {
                while updates.recv().await.is_ok() {
                    if weak
                        .update(cx, |this, cx| {
                            let Some(profile) = machine() else {
                                return;
                            };
                            let old_list = this.data.list.clone();
                            let old_order = this.data.order.clone();
                            let previous_issue = this.data.global_issue.clone();
                            this.data.project(&profile);
                            if old_order != this.data.order {
                                this.drag = None;
                            }
                            if old_list != this.data.list {
                                this.selected.clear();
                                this.anchor = None;
                            }
                            if previous_issue != this.data.global_issue {
                                this.dismissed_issue.clear();
                            }
                            this.notice = profile.notice();
                            this.reconcile(cx);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.observe_window_activation(w, |s, w, cx| {
            if !w.is_window_active() && s.drag.take().is_some() {
                cx.notify()
            }
        })
        .detach();
        cx.on_release(|s, cx| {
            for (_, img) in s.apps.drain() {
                img.remove_asset(cx);
            }
        })
        .detach();
        Self {
            data: Snapshot::default(),
            restart_watch: None,
            folder_task: None,
            #[cfg(target_os = "macos")]
            permissions_watch: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            motion: cx.new(|cx| MotionSettings::new(1, cx)),
            selected: BTreeSet::new(),
            anchor: None,
            apps: HashMap::new(),
            selected_tool: None,
            drag: None,
            confirm: None,
            notice: String::new(),
            dismissed_issue: String::new(),
        }
    }

    pub(crate) fn select(&mut self, tab: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.install(
            Snapshot {
                tab: tab.into(),
                ..Default::default()
            },
            w,
            cx,
        );
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn permissions(&mut self, cx: &mut Context<Self>) {
        if self.data.tab == "tab.privacy" {
            let access = crate::access::Snapshot::current();
            if self.data.access != access {
                self.data.access = access;
                cx.notify();
            }
        }
    }
    fn install(&mut self, mut data: Snapshot, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(profile) = machine() {
            if data.tab != self.data.tab {
                profile.remember_page(&data.tab);
                profile.cancel_shortcut();
                profile.dismiss();
            }
            if data.tab == self.data.tab {
                data.apps = std::mem::take(&mut self.data.apps);
            }
            data.project(&profile);
        }
        if data.tab != self.data.tab {
            self.folder_task = None;
            self.scroll = ScrollHandle::new();
            self.confirm = None;
            self.drag = None;
            self.notice.clear();
            self.dismissed_issue.clear();
        }
        if data.global_issue != self.data.global_issue {
            self.dismissed_issue.clear()
        }
        if data.list != self.data.list {
            self.selected.clear();
            self.anchor = None;
        }
        if let Some(motion) = data.motion.take() {
            self.motion.update(cx, |m, cx| m.apply(motion, w, cx));
        }
        if self.data.tab == "tab.capture" && data.tab == "tab.shortcuts" {
            self.scroll.scroll_to_item(shortcuts::EDIT_SECTION);
        }
        #[cfg(target_os = "macos")]
        {
            self.permissions_watch =
                (data.tab == "tab.privacy").then(|| crate::access::watch(cx, 1));
        }
        #[cfg(target_os = "macos")]
        if data.tab == "tab.privacy" {
            data.access = crate::access::Snapshot::current();
            cx.defer(|_| panels::send(1, "check", "", ""));
        }
        // A fixed system reader needs a single capability check. A pending
        // mode change is the only reason to poll the application's quit barrier.
        #[cfg(windows)]
        {
            self.restart_watch = (data.tab == "tab.advanced").then(|| {
                cx.spawn(async move |weak, cx| {
                    let result = crate::platform::scan::language().await;
                    let _ = weak.update(cx, |s, cx| {
                        if let Some(ocr) = s.data.ocr.as_mut() {
                            ocr.current = result
                                .map(|tag| format!("Windows OCR · {tag}"))
                                .unwrap_or_default();
                            cx.notify();
                        }
                    });
                })
            });
        }
        #[cfg(target_os = "macos")]
        {
            self.restart_watch = data.ocr.as_ref().is_some_and(|ocr|ocr.restart).then(|| cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                if weak.update(cx, |s, cx| {
                    if let Some(ocr) = s.data.ocr.as_mut().filter(|ocr| ocr.restart) {
                        let busy = andthen_application::workspace::DesktopWorkspace::restart_blocked();
                        if busy != ocr.busy {
                            ocr.busy = busy;
                            cx.notify();
                        }
                    }
                }).is_err() { break; }
            }
        }));
        }
        if self.data.order != data.order {
            self.drag = None;
        }
        if self.data.feedback != data.feedback {
            self.notice.clear();
        }
        self.data = data;
        self.reconcile(cx);
        cx.notify();
    }

    fn reconcile(&mut self, cx: &mut Context<Self>) {
        if self
            .selected_tool
            .as_ref()
            .is_none_or(|id| !self.data.order.contains(id))
        {
            self.selected_tool = self.data.order.first().cloned();
        }
        self.selected
            .retain(|id| self.data.apps.iter().any(|a| a.id == *id));
        let mut next = HashMap::new();
        for app in &mut self.data.apps {
            if let Some(icon) = self.apps.remove(&app.id) {
                next.insert(app.id.clone(), icon);
            } else if let Some(bytes) = app.icon.take() {
                next.insert(
                    app.id.clone(),
                    Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                );
            }
        }
        for (_, icon) in self.apps.drain() {
            icon.remove_asset(cx);
        }
        self.apps = next;
    }

    fn confirmation(&self, c: &Confirm, cx: &mut Context<Self>) -> Div {
        let (name,text,ok,op,id)=match c{
            Confirm::Reset=>(label("恢复默认全局快捷键？","Reset global shortcuts?"),
                #[cfg(windows)]
                label("恢复截图、专用复制、剪贴板快览、快速粘贴和剪贴板二维码或贴图的默认组合，清除其他绑定并关闭循环选择。贴窗偏好和标注快捷键不变。","Restore the five default shortcuts, clear other global and follow-up shortcuts, and disable cycling. Pin and markup preferences stay unchanged.").to_owned(),
                #[cfg(not(windows))]
                label("恢复截图、专用复制、剪贴板快览和快速粘贴的默认组合，清除其他全局及后续操作绑定并关闭循环选择。贴窗偏好和标注快捷键不变。","Restore the four default shortcuts, clear other global and follow-up shortcuts, and disable cycling. Pin and markup preferences stay unchanged.").to_owned(),
                label("恢复默认","Reset"),"resetKeys",String::new()),
            Confirm::Restart(id)=>(label("现在重启 AndThen？","Restart AndThen now?"),
                if crate::english(){format!("New images will use {id}. Open pins will be restored.")}else{format!("重启后将使用「{id}」识别新图片，未关闭的贴窗会恢复。")},
                label("立即重启","Restart Now"),"restart",id.clone())
        };
        let disabled = op == "restart"
            && self
                .data
                .ocr
                .as_ref()
                .is_none_or(|r| r.busy || !r.issue.is_empty() || r.next != id);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(black().opacity(0.14))
            .flex()
            .items_center()
            .justify_center()
            .child(
                group(cx)
                    .w(px(352.))
                    .gap(px(14.))
                    .p(px(18.))
                    .shadow(style::lift(cx, true))
                    .child(title(name))
                    .child(text)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("cancel")
                                    .small()
                                    .label(label("取消", "Cancel"))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.confirm = None;
                                        cx.notify()
                                    })),
                            )
                            .child(
                                Button::new("ok")
                                    .small()
                                    .primary()
                                    .label(ok)
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.confirm = None;
                                        if op == "restart" && machine().is_some() {
                                            if let Some(data) = &s.data.ocr
                                                && data.next == id
                                            {
                                                send(op, &data.generation.to_string(), "");
                                            }
                                        } else {
                                            send(op, &id, "");
                                        }
                                        cx.notify()
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for Preferences {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .id("preferences")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(18.))
            .px(px(22.))
            .pt(px(10.))
            .pb(px(24.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let body = match self.data.tab.as_str() {
            "tab.general" => self.general(body, cx),
            "tab.privacy" => self.privacy(body, cx),
            "tab.shortcuts" => self.shortcuts(body, cx),
            "tab.capture" => self.capture(body, cx),
            "tab.advanced" => self.advanced(body, cx),
            _ => body,
        };
        let notice = if !self.notice.is_empty() {
            &self.notice
        } else if self.data.feedback.is_empty() && self.dismissed_issue != self.data.global_issue {
            &self.data.global_issue
        } else {
            &self.data.feedback
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(style::canvas(cx))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::remove_app))
            .on_action(cx.listener(Self::keyboard_menu))
            .capture_any_mouse_down(|_, _, _| {
                if let Some(profile) = machine() {
                    profile.cancel_shortcut();
                }
            })
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                match e.keystroke.key.as_str() {
                    "escape" if s.confirm.is_some() || s.drag.is_some() => {
                        s.confirm = None;
                        s.drag = None;
                    }
                    "backspace" | "delete"
                        if s.confirm.is_none()
                            && !s.selected.is_empty()
                            && s.focus.is_focused(w) =>
                    {
                        s.remove_selected();
                    }
                    _ => return,
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                if let Some(d) = s.drag.as_mut() {
                    if e.pressed_button != Some(MouseButton::Left) {
                        s.drag = None
                    } else {
                        d.update(e.position.x, s.data.order.len())
                    }
                    cx.notify()
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_drag))
            .child(body.vertical_scrollbar(&self.scroll))
            .when(!notice.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(12.))
                        .left(px(20.))
                        .right(px(20.))
                        .flex()
                        .justify_center()
                        .child(
                            line()
                                .rounded(px(12.))
                                .bg(style::paper(cx))
                                .shadow(style::lift(cx, true))
                                .p(px(9.))
                                .occlude()
                                .child(div().min_w_0().text_size(px(12.)).child(notice.clone()))
                                .child(
                                    icon_btn("dismiss", IconName::X, label("关闭", "Close"))
                                        .on_click(cx.listener(|s, _, _, cx| {
                                            s.dismissed_issue = s.data.global_issue.clone();
                                            s.notice.clear();
                                            command("dismiss");
                                            cx.notify()
                                        })),
                                ),
                        ),
                )
            })
            .when_some(self.confirm.as_ref(), |d, c| {
                d.child(self.confirmation(c, cx))
            })
    }
}
