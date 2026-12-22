//! Each surface owns a GPUI tree. The host supplies platform services and events.
use crate::library::Library;
use crate::{english, platform};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Root, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName;
use std::{cell::RefCell, ffi::CStr, time::Instant};

struct Section(&'static CStr, &'static str, &'static str, IconName);
const SECTIONS: [Section; 9] = [
    Section(c"library", "资料库", "Library", IconName::LayoutGrid),
    Section(c"favorites", "收藏", "Favorites", IconName::Star),
    Section(c"images", "图片", "Images", IconName::Images),
    Section(c"clipboard", "剪贴板", "Clipboard", IconName::Clipboard),
    Section(c"notes", "笔记", "Notes", IconName::NotebookPen),
    Section(
        c"conversations",
        "AI 对话",
        "AI Chats",
        IconName::MessagesSquare,
    ),
    Section(c"recordings", "录屏", "Recordings", IconName::MonitorPlay),
    Section(
        c"followUps",
        "后续操作",
        "Follow-up Actions",
        IconName::Workflow,
    ),
    Section(c"storage", "存储管理", "Storage", IconName::HardDrive),
];

#[cfg(windows)]
pub(crate) fn windows_tools() -> [(&'static str, &'static str, IconName); 4] {
    use crate::library::label;
    [
        ("capture", label("截图", "Capture screen"), IconName::Camera),
        (
            "snipping",
            label("系统截图工具", "Snipping Tool"),
            IconName::Scissors,
        ),
        (
            "qr",
            label("生成二维码", "Create QR code"),
            IconName::QrCode,
        ),
        ("pins", label("管理贴窗", "Manage pins"), IconName::Pin),
    ]
}

fn dispatch(name: &'static CStr) {
    if let Ok(op) = name.to_str() {
        andthen_application::dispatch(
            &platform::System,
            andthen_application::Surface::Shell,
            op,
            "",
            "",
        );
    }
}
const TABS: [Section; 6] = [
    Section(c"tab.general", "通用", "General", IconName::Settings),
    Section(c"tab.shortcuts", "快捷键", "Shortcuts", IconName::Keyboard),
    Section(c"tab.capture", "截取", "Capture", IconName::Scan),
    Section(
        c"tab.ai",
        "AI 服务",
        "AI Services",
        IconName::MessagesSquare,
    ),
    Section(c"tab.privacy", "隐私", "Privacy", IconName::ShieldCheck),
    Section(
        c"tab.advanced",
        "高级",
        "Advanced",
        IconName::SlidersHorizontal,
    ),
];

#[derive(Clone, Copy, Eq, PartialEq)]
#[repr(u8)]
enum Surface {
    Library,
    Settings,
    Access,
    Pins,
}
impl Surface {
    fn route(route: &str) -> Option<(Self, usize)> {
        if route == "settings" {
            let last = andthen_application::workspace::DesktopWorkspace::application()
                .and_then(|app| app.preferences.get().map(|p| p.settings_page()))
                .unwrap_or_default();
            let current = TABS
                .iter()
                .position(|tab| tab.0.to_bytes() == last.as_bytes())
                .unwrap_or_default();
            return Some((Self::Settings, current));
        }
        if route == "pins" {
            return Some((Self::Pins, 0));
        }
        if route == "access" {
            return Some((Self::Access, 0));
        }
        for (kind, items) in [
            (Self::Library, SECTIONS.as_slice()),
            (Self::Settings, TABS.as_slice()),
        ] {
            if let Some(index) = items
                .iter()
                .position(|item| item.0.to_bytes() == route.as_bytes())
            {
                return Some((kind, index));
            }
        }
        None
    }

    fn title(self) -> &'static str {
        match (self, english()) {
            (Self::Library, _) => "AndThen",
            (Self::Settings, true) => "Settings",
            (Self::Settings, false) => "设置",
            (Self::Pins, true) => "Manage Pins",
            (Self::Pins, false) => "管理贴窗",
            (Self::Access, true) => "Permissions & Access",
            (Self::Access, false) => "权限与访问",
        }
    }
    fn fallback(self) {
        dispatch(match self {
            Self::Library => c"library-fallback",
            Self::Settings => c"settings-fallback",
            Self::Access => c"access-fallback",
            Self::Pins => c"pins-fallback",
        })
    }
}

// Keep a single timeline so reversing mid-flight retraces the visible edge.
#[derive(Default)]
struct Sidebar {
    collapsed: bool,
    progress: f32,
    last_frame: Option<Instant>,
}

impl Sidebar {
    fn toggle(&mut self) {
        self.collapsed = !self.collapsed;
        self.last_frame = Some(Instant::now());
    }

    fn width(&mut self, w: &Window, cx: &App) -> f32 {
        if let Some(last) = self.last_frame {
            let now = Instant::now();
            let target = if self.collapsed { 1. } else { 0. };
            let step = (now - last).as_secs_f32() / 0.22;
            let remaining = target - self.progress;
            if cx.reduce_motion() || remaining.abs() <= step {
                self.progress = target;
                self.last_frame = None;
            } else {
                self.progress += step.copysign(remaining);
                self.last_frame = Some(now);
                w.request_animation_frame();
            }
        }
        let t = self.progress;
        let eased = t * t * (3. - 2. * t);
        (198. - 130. * eased).round()
    }
}

enum Content {
    Library(Entity<Library>),
    Settings {
        preferences: Entity<crate::preferences::Preferences>,
        services: Entity<crate::services::Services>,
    },
    Pins(Entity<crate::pin_manager::PinManager>),
    Access(Entity<crate::access::Access>),
}

struct Shell {
    surface: Surface,
    current: usize,
    sidebar: Sidebar,
    detail: Content,
    target: Option<crate::panels::PasteTarget>,
    focus: FocusHandle,
}
impl Shell {
    fn navigation(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let width = self.sidebar.width(w, cx);
        if let Content::Library(library) = &self.detail {
            library.update(cx, |view, _| view.inset = width);
        }
        #[cfg(target_os = "macos")]
        let header = crate::chrome::header(w, cx, true);
        let theme = cx.theme();
        let active = theme.sidebar_accent;
        let accent = theme.sidebar_primary;
        let normal = theme.sidebar_foreground;
        let secondary = theme.muted_foreground;
        let mut nav = div()
            .occlude()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .h_full()
            .w(px(width))
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .pb(px(10.))
            .gap(px(3.));
        #[cfg(target_os = "macos")]
        {
            nav = nav.child(header);
        }
        #[cfg(windows)]
        {
            // Windows already has a title bar above both columns. Align the
            // first 34 px row with the 49 px library toolbar.
            nav = nav.pt(px(7.5));
        }

        // The icon rail never moves. Clip the single-line labels instead of
        // letting their intrinsic widths push the icons or wrap a row.
        let opacity = ((width - 74.) / 90.).clamp(0., 1.);
        let row = |label: &'static str, icon, selected, color| {
            div()
                .mx(px(10.))
                .flex()
                .items_center()
                .h(px(34.))
                .flex_shrink_0()
                .rounded(px(8.))
                .overflow_hidden()
                .text_size(px(13.))
                .text_color(color)
                .when(selected, |d| d.bg(active).font_weight(FontWeight::SEMIBOLD))
                .when(!selected, |d| d.hover(move |d| d.bg(active.opacity(0.55))))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .w(px(48.))
                        .justify_center()
                        .child(Icon::new(icon).size(px(17.)).text_color(if selected {
                            accent
                        } else {
                            color
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .opacity(opacity)
                        .child(label),
                )
        };
        let footer = [
            Section(c"settings", "设置", "Settings", IconName::Settings),
            Section(c"more", "更多工具", "More tools", IconName::CircleEllipsis),
        ];
        let mut sections = Vec::with_capacity(SECTIONS.len() + 2);
        for (i, Section(id, zh, en, icon)) in SECTIONS.into_iter().chain(footer).enumerate() {
            if i == SECTIONS.len() {
                // Keep Settings and the sidebar toggle in reach when a short
                // window leaves less room for the Windows section list.
                #[cfg(windows)]
                {
                    use gpui_component::scroll::ScrollableElement;
                    nav = nav.child(
                        div()
                            .id("library-sections")
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .overflow_y_scrollbar()
                            .children(std::mem::take(&mut sections)),
                    );
                }
                #[cfg(target_os = "macos")]
                {
                    nav = nav
                        .children(std::mem::take(&mut sections))
                        .child(div().flex_1());
                }
            } else if i == 3 || i == 7 {
                sections.push(
                    div()
                        .flex_shrink_0()
                        .mx(px(18.))
                        .my(px(9.))
                        .h(px(1.))
                        .bg(theme.sidebar_border)
                        .into_any_element(),
                );
            }
            let label = if english() { en } else { zh };
            if id == c"more" {
                use gpui_component::menu::DropdownMenu;
                let button = Button::new("sidebar-tools")
                    .ghost()
                    .w(px(width - 20.))
                    .h(px(34.))
                    .px_0()
                    .accessibility_label(label)
                    .when(self.sidebar.collapsed, |b| b.tooltip(label))
                    .child(row(label, icon, false, secondary).mx_0().w_full());
                nav =
                    nav.child(div().mx(px(10.)).h(px(34.)).flex_shrink_0().child(
                        button.dropdown_menu_with_anchor(
                            Anchor::BottomLeft,
                            crate::library::tools_menu,
                        ),
                    ));
                continue;
            }
            let is_section = i < SECTIONS.len();
            let color = if is_section { normal } else { secondary };
            let item = row(label, icon, i == self.current, color)
                .id(("section", i))
                .aria_label(label)
                .when(self.sidebar.collapsed, |d| {
                    d.tooltip(move |w, cx| {
                        gpui_component::tooltip::Tooltip::new(label).build(w, cx)
                    })
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    if is_section {
                        if s.current == i {
                            return;
                        }
                        // Highlight the click without waiting for the host's route echo.
                        s.current = i;
                        cx.notify();
                    }
                    dispatch(id);
                }));
            if is_section {
                sections.push(item.into_any_element());
            } else {
                nav = nav.child(item);
            }
        }
        let collapse = if english() {
            "Collapse sidebar"
        } else {
            "收起侧栏"
        };
        let expand = if english() {
            "Expand sidebar"
        } else {
            "展开侧栏"
        };
        nav = nav.child(
            row(collapse, IconName::PanelLeft, false, secondary)
                .id("sidebar")
                .aria_label(if self.sidebar.collapsed {
                    expand
                } else {
                    collapse
                })
                .when(self.sidebar.collapsed, |d| {
                    d.tooltip(move |w, cx| {
                        gpui_component::tooltip::Tooltip::new(expand).build(w, cx)
                    })
                })
                .on_click(cx.listener(|s, _, _, cx| {
                    s.sidebar.toggle();
                    cx.notify()
                })),
        );
        nav
    }
}
impl Shell {
    fn pin_header(&self, w: &mut Window, cx: &mut App) -> Div {
        let en = english();
        let mut row = crate::chrome::header(w, cx, false)
            .child(
                div()
                    .ml(px(14.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().foreground)
                    .child(self.surface.title()),
            )
            .child(div().flex_1());
        for (name, icon, zh, label, action) in [
            (
                "show",
                IconName::Eye,
                "显示全部贴窗",
                "Show all pins",
                c"pins.show",
            ),
            (
                "hide",
                IconName::EyeOff,
                "隐藏全部贴窗",
                "Hide all pins",
                c"pins.hide",
            ),
        ] {
            row = row.child(
                Button::new(name)
                    .ghost()
                    .small()
                    .icon(icon)
                    .tooltip(if en { label } else { zh })
                    .on_click(move |_, _, _| dispatch(action)),
            );
        }
        row.child(
            div().mx(px(12.)).child(
                Button::new("disable-pass")
                    .small()
                    .label(if en {
                        "Disable Click-Through"
                    } else {
                        "全部取消穿透"
                    })
                    .on_click(|_, _, _| dispatch(c"pins.interactive")),
            ),
        )
    }

    fn settings(&self, w: &mut Window, cx: &mut App) -> Div {
        let mut header = crate::chrome::header(w, cx, false)
            .h(px(72.))
            .justify_between()
            .pr(px(12.));
        let editing = self.editing(cx);
        let theme = cx.theme();
        for (index, Section(id, zh, en, icon)) in TABS.into_iter().enumerate() {
            let active = self.current == index;
            let hover = theme.sidebar_accent.opacity(0.55);
            let label = if english() { en } else { zh };
            header = header.child(
                div()
                    .id(("settings", index))
                    .aria_label(label)
                    .occlude()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .w(px(82.))
                    .h(px(54.))
                    .rounded(px(10.))
                    .text_size(px(12.))
                    .text_color(theme.foreground)
                    .when(active, |d| {
                        d.bg(theme.sidebar_accent).font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active && !editing, |d| d.hover(move |s| s.bg(hover)))
                    .when(!active && editing, |d| d.opacity(0.48))
                    .child(Icon::new(icon).with_size(px(19.)))
                    .child(label)
                    .on_click(move |_, _, _| {
                        if !active && !editing {
                            dispatch(id)
                        }
                    }),
            );
        }
        #[cfg(windows)]
        let header = div()
            .flex()
            .flex_col()
            .child(crate::chrome::title(self.surface.title(), w, cx))
            .child(header);
        header
    }
    fn editing(&self, cx: &App) -> bool {
        matches!(&self.detail,Content::Settings{services,..} if self.current==3 && services.read(cx).blocks_navigation())
    }
}
impl Render for Shell {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().sidebar;
        let root = div().flex().size_full().bg(background);
        let body = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            .overflow_hidden();
        let panel = root
            .track_focus(&self.focus)
            .capture_key_down(|event, w, cx| {
                if event.keystroke.key == "w" && event.keystroke.modifiers.secondary(cx) {
                    cx.stop_propagation();
                    if allow_close(w, cx) {
                        w.remove_window();
                    }
                }
            });
        match &self.detail {
            Content::Library(library) => {
                let library = library.clone();
                let content = panel
                    .child(self.navigation(w, cx))
                    .child(body.h_full().child(library));
                #[cfg(windows)]
                let content = div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(crate::chrome::title("AndThen", w, cx))
                    .child(content.flex_1().min_h_0());
                content
            }
            Content::Settings {
                preferences,
                services,
            } => {
                let view = if self.current == 3 {
                    services.clone().into_any_element()
                } else {
                    preferences.clone().into_any_element()
                };
                panel
                    .flex_col()
                    .child(self.settings(w, cx))
                    .child(body.child(view))
            }
            Content::Pins(pins) => panel
                .flex_col()
                .child(self.pin_header(w, cx))
                .child(body.child(pins.clone())),
            Content::Access(access) => panel
                .flex_col()
                .child(crate::chrome::title(self.surface.title(), w, cx))
                .child(body.child(access.clone())),
        }
    }
}

pub(crate) fn allow_close(w: &mut Window, cx: &mut App) -> bool {
    if WINDOWS.with_borrow(|slots| matches!(
        &slots[Surface::Library as usize], Slot::Live(handle, _) if handle.window_id() == w.window_handle().window_id()
    )) {
        return !platform::request_library_close(w.window_handle());
    }
    let state = WINDOWS.with_borrow(|slots| match &slots[Surface::Settings as usize] {
        Slot::Live(handle, state) if handle.window_id() == w.window_handle().window_id() => {
            state.upgrade()
        }
        _ => None,
    });
    if let Some(state) = state
        && state.read(cx).editing(cx)
        && let Content::Settings { services, .. } = &state.read(cx).detail
    {
        services
            .clone()
            .update(cx, |service, cx| service.request_close(cx));
        return false;
    }
    #[cfg(windows)]
    if WINDOWS.with_borrow(|slots| {
        slots
            .iter()
            .any(|s| matches!(s,Slot::Live(h,_) if h.window_id()==w.window_handle().window_id()))
    }) {
        return crate::lifecycle::before_close(w.window_handle().window_id(), cx);
    }
    true
}

#[cfg(windows)]
pub(crate) fn remaining(exclude: Option<WindowId>) -> bool {
    WINDOWS.with_borrow(|slots| {
        slots.iter().any(|s| match s {
            Slot::Opening(_) => true,
            Slot::Live(h, _) => Some(h.window_id()) != exclude,
            Slot::Closed => false,
        })
    })
}

// The opening state coalesces navigation during asynchronous window creation.
// Keep weak entity handles only. Closing settings must not release the library.
enum Slot {
    Closed,
    Opening(usize),
    Live(AnyWindowHandle, WeakEntity<Shell>),
}
thread_local! {static WINDOWS:RefCell<[Slot;4]>=const{RefCell::new([const{Slot::Closed};4])};}

pub(super) fn show(route: &str, present: bool, cx: &mut App) {
    let Some((surface, current)) = Surface::route(route) else {
        return;
    };
    let key = surface as usize;
    let existing = WINDOWS.with_borrow_mut(|slots| match &mut slots[key] {
        Slot::Live(handle, state) => Some(Ok((*handle, state.clone()))),
        Slot::Opening(active) => {
            *active = current;
            Some(Err(()))
        }
        Slot::Closed => None,
    });
    if let Some(existing) = existing {
        if let Ok((handle, state)) = existing {
            if present {
                cx.activate(true);
            }
            let _ = handle.update(cx, |_, w, cx| {
                let _ = state.update(cx, |s, cx| {
                    if s.current != current {
                        if s.editing(cx) {
                            // External navigation must not replace an unfinished model edit.
                            return;
                        }
                        s.target = None;
                        w.focus(&s.focus, cx);
                        if let Content::Settings { preferences, .. } = &s.detail {
                            preferences.update(cx, |view, cx| {
                                view.select(TABS[current].0.to_str().unwrap(), w, cx)
                            });
                        }
                        s.current = current;
                        cx.notify()
                    }
                });
                if present {
                    w.activate_window()
                }
            });
        }
        return;
    }
    if !present {
        return;
    }
    let (width, height, min_w, min_h) = match surface {
        Surface::Library => (1110., 740., 690., 560.),
        Surface::Settings => (680., 660., 606., 466.),
        Surface::Pins => (590., 454., 475., 308.),
        Surface::Access => (590., 616., 524., 478.),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        window_min_size: Some(size(px(min_w), px(min_h))),
        ..crate::chrome::options(surface.title())
    };
    WINDOWS.with_borrow_mut(|slots| slots[key] = Slot::Opening(current));
    let result = cx.open_window(options, move |w, cx| {
        crate::chrome::install(w, cx);
        w.on_window_should_close(cx, allow_close);
        let current = WINDOWS.with_borrow(|slots| match slots[key] {
            Slot::Opening(index) => index,
            _ => current,
        });
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let detail = match surface {
            Surface::Library => Content::Library(cx.new(|cx| Library::new(w, cx))),
            Surface::Settings => Content::Settings {
                preferences: cx.new(|cx| {
                    let mut view = crate::preferences::Preferences::new(w, cx);
                    view.select(TABS[current].0.to_str().unwrap(), w, cx);
                    view
                }),
                services: cx.new(|cx| crate::services::Services::new(w, cx)),
            },
            Surface::Pins => Content::Pins(cx.new(|cx| crate::pin_manager::PinManager::new(w, cx))),
            Surface::Access => Content::Access(cx.new(|cx| crate::access::Access::new(w, cx))),
        };
        let shell = cx.new(|_| Shell {
            surface,
            current,
            sidebar: Sidebar::default(),
            detail,
            target: None,
            focus,
        });
        WINDOWS
            .with_borrow_mut(|slots| slots[key] = Slot::Live(w.window_handle(), shell.downgrade()));
        #[cfg(target_os = "macos")]
        if surface == Surface::Library {
            cx.set_activation_policy(ActivationPolicy::Regular);
        }
        platform::attached(surface as u8, w);
        cx.new(|cx| Root::new(shell, w, cx))
    });
    cx.spawn(async move |cx| {
        if result.await.is_err() {
            WINDOWS.with_borrow_mut(|slots| slots[key] = Slot::Closed);
            if surface == Surface::Library {
                crate::conversation::library_closed();
            }
            surface.fallback();
        } else {
            cx.update(|cx| cx.activate(true))
        }
    })
    .detach();
}

pub(super) fn install(cx: &mut App) {
    cx.on_window_closed(|_cx, id| {
        let removed = WINDOWS.with_borrow_mut(|slots| {
            let key = slots
                .iter()
                .position(|s| matches!(s,Slot::Live(handle,_) if handle.window_id()==id))?;
            slots[key] = Slot::Closed;
            Some(key)
        });
        if let Some(key) = removed {
            if key == Surface::Library as usize
                && let Some(app) = andthen_application::workspace::DesktopWorkspace::application()
            {
                crate::conversation::library_closed();
                app.library_closed(crate::english());
            }
            #[cfg(target_os = "macos")]
            if key == Surface::Library as usize {
                _cx.set_activation_policy(ActivationPolicy::Accessory);
            }
            platform::closed(key as u8)
        }
    })
    .detach();
}

pub(crate) fn settings_tab(cx: &App, tab: &str) -> Option<WindowId> {
    let (handle, state) = live(Surface::Settings)?;
    let shell = state.upgrade()?;
    (TABS[shell.read(cx).current].0.to_bytes() == tab.as_bytes()).then(|| handle.window_id())
}

pub(crate) fn library_window() -> Option<WindowId> {
    live(Surface::Library).map(|(window, _)| window.window_id())
}

pub(crate) fn apply_library(snapshot: crate::library::Snapshot, cx: &mut App) {
    let Some((handle, state)) =
        WINDOWS.with_borrow(|slots| match &slots[Surface::Library as usize] {
            Slot::Live(handle, state) => Some((*handle, state.clone())),
            _ => None,
        })
    else {
        return;
    };
    let Some((_, index)) = Surface::route(&snapshot.section) else {
        return;
    };
    let _ = handle.update(cx, |_, w, cx| {
        let _ = state.update(cx, |shell, cx| {
            if let Content::Library(library) = &shell.detail {
                if shell.current != index {
                    shell.current = index;
                    cx.notify();
                }
                library.update(cx, |library, cx| library.apply(snapshot, w, cx));
            }
        });
    });
}

pub(crate) fn section_title(route: &str) -> &'static str {
    let section = SECTIONS
        .iter()
        .find(|s| s.0.to_bytes() == route.as_bytes())
        .unwrap_or(&SECTIONS[0]);
    if english() { section.2 } else { section.1 }
}

pub(crate) fn with_library<T>(
    cx: &mut App,
    f: impl FnOnce(&mut Library, &mut Window, &mut Context<Library>) -> T,
) -> Option<T> {
    let (handle, state) = WINDOWS.with_borrow(|slots| match &slots[Surface::Library as usize] {
        Slot::Live(handle, state) => Some((*handle, state.clone())),
        _ => None,
    })?;
    let state = state.upgrade()?;
    handle
        .update(cx, |_, w, cx| {
            let Content::Library(view) = &state.read(cx).detail else {
                return None;
            };
            view.clone().update(cx, |lib, cx| Some(f(lib, w, cx)))
        })
        .ok()
        .flatten()
}

fn live(surface: Surface) -> Option<(AnyWindowHandle, WeakEntity<Shell>)> {
    WINDOWS.with_borrow(|slots| match &slots[surface as usize] {
        Slot::Live(handle, state) => Some((*handle, state.clone())),
        _ => None,
    })
}

pub(crate) fn services_editing(cx: &App) -> bool {
    live(Surface::Settings)
        .and_then(|(_, shell)| shell.upgrade())
        .is_some_and(|shell| shell.read(cx).editing(cx))
}

pub(crate) fn services_changed(cx: &mut App) {
    crate::operations::retire(cx);
    crate::overlay::retire_previous(cx);
    if let Some((handle, state)) = live(Surface::Library) {
        let _ = handle.update(cx, |_, w, cx| {
            let _ = state.update(cx, |shell, cx| {
                shell.detail = Content::Library(cx.new(|cx| Library::new(w, cx)));
                shell.current = 0;
                cx.notify();
            });
        });
    }
    refresh_pins(cx);
    if let Some((handle, _)) = live(Surface::Settings) {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    }
}

pub(super) fn refresh_pins(cx: &mut App) {
    if let Some((handle, state)) = live(Surface::Pins) {
        let _ = handle.update(cx, |_, w, cx| {
            let _ = state.update(cx, |shell, cx| {
                if let Content::Pins(view) = &shell.detail {
                    view.update(cx, |view, cx| view.reload(w, cx))
                }
            });
        });
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn permission_owner(panel: u8, cx: &App) -> bool {
    match panel {
        1 => settings_tab(cx, "tab.privacy").is_some() || settings_tab(cx, "tab.general").is_some(),
        2 => live(Surface::Access).is_some(),
        _ => false,
    }
}
#[cfg(target_os = "macos")]
pub(crate) fn watching_permissions(cx: &App) -> bool {
    live(Surface::Access).is_some() || settings_tab(cx, "tab.privacy").is_some()
}
#[cfg(target_os = "macos")]
pub(crate) fn close_access(cx: &mut App) {
    if let Some((handle, _)) = live(Surface::Access) {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    }
}
#[cfg(target_os = "macos")]
pub(crate) fn refresh_permissions(cx: &mut App) {
    for surface in [Surface::Access, Surface::Settings] {
        if let Some((_, state)) = live(surface) {
            let _ = state.update(cx, |shell, cx| match &shell.detail {
                Content::Access(view) => view.update(cx, |v, cx| v.refresh(cx)),
                Content::Settings { preferences, .. } => {
                    preferences.update(cx, |v, cx| v.permissions(cx))
                }
                _ => (),
            });
        }
    }
}
pub(super) fn settings_paste(insert: Option<(u64, &str)>, cx: &mut App) -> Option<u64> {
    let (handle, state) = live(Surface::Settings)?;
    let state = state.upgrade()?;
    handle
        .update(cx, |_, w, cx| {
            state.update(cx, |shell, cx| {
                if shell.current != 3 {
                    return None;
                }
                let Content::Settings { services, .. } = &shell.detail else {
                    return None;
                };
                let editor = services.read(cx);
                let field = editor.focused_input(w, cx)?;
                let document = editor.document();
                let token = crate::panels::PasteTarget::capture(
                    &mut shell.target,
                    &crate::library::Editor::Input(field.clone()),
                    crate::panels::SETTINGS_TOKEN,
                    document,
                    cx,
                )?;
                if let Some((expected, text)) = insert {
                    if expected != token || text.is_empty() {
                        return None;
                    }
                    shell.target = None;
                    field.update(cx, |field, cx| field.replace(text.to_owned(), w, cx));
                }
                Some(token)
            })
        })
        .ok()
        .flatten()
}
