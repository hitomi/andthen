//! AndThen draws the header. The platform still owns window management,
//! including snapping, fullscreen transitions and title-bar double-click policy.
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;

pub fn apply_palette(cx: &mut App) {
    let accent = crate::platform::accent();
    gpui_component::Theme::update(cx, |theme| {
        let dark = theme.is_dark();
        let tone = |light, night| Hsla::from(rgb(if dark { night } else { light }));
        let c = &mut theme.colors;
        c.foreground = tone(0x26282d, 0xeeeeef);
        c.muted_foreground = tone(0x696e78, 0xa9abb3);
        c.primary = rgb(accent).into();
        c.ring = c.primary;
        c.primary_foreground = white();
        c.primary_hover = c.primary.opacity(0.86);
        c.primary_active = c.primary.opacity(0.74);
        c.button_primary = c.primary;
        c.button_primary_foreground = c.primary_foreground;
        c.button_primary_hover = c.primary_hover;
        c.button_primary_active = c.primary_active;
        c.sidebar = tone(0xeff0f3, 0x25262a);
        c.sidebar_foreground = c.foreground;
        c.sidebar_primary = c.primary;
        c.sidebar_accent = c.primary.opacity(if dark { 0.25 } else { 0.12 });
        c.border = tone(0xe5e6e9, 0x393a40);
        c.sidebar_border = tone(0xdfe1e5, 0x35363a);
    });
}

pub fn install(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "macos")]
    window.set_native_titlebar_visibility(false);
    fn sync(w: &mut Window, cx: &mut App) {
        // A single theme is shared by all windows. An appearance change
        // generates one callback per window but only requires one refresh.
        let mode = gpui_component::ThemeMode::from(w.appearance());
        if cx.theme().mode != mode {
            gpui_component::Theme::change(mode, None, cx);
            apply_palette(cx);
        }
    }
    sync(window, cx);
    window.observe_window_appearance(sync).detach();
}

pub fn options(title: &'static str) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        app_owns_titlebar_drag: true,
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
pub fn header(window: &mut Window, cx: &mut App, compact: bool) -> Div {
    let background = drag_area("header-drag", window, cx);
    let mut row = div()
        .relative()
        .flex()
        .items_center()
        .w_full()
        .h(px(48.))
        .flex_shrink_0()
        .child(background);
    let mut controls = div()
        .group("controls")
        .flex()
        .items_center()
        .ml(px(if compact { 3. } else { 10. }));
    let en = crate::english();
    for (index, (color, symbol, title)) in [
        (0xff6059, "×", if en { "Close" } else { "关闭" }),
        (0xffbc30, "−", if en { "Minimize" } else { "最小化" }),
        (
            0x29c841,
            if window.is_fullscreen() { "↙" } else { "↗" },
            match (window.is_fullscreen(), en) {
                (true, true) => "Exit Full Screen",
                (true, false) => "退出全屏",
                (false, true) => "Enter Full Screen",
                (false, false) => "进入全屏",
            },
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let fill = if window.is_window_active() {
            rgb(color).into()
        } else {
            cx.theme().muted_foreground.opacity(0.42)
        };
        controls = controls.child(
            div()
                .id(("window-control", index))
                .aria_label(title)
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .w(px(20.))
                .h(px(30.))
                .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(title).build(w, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .size(px(12.))
                        .bg(fill)
                        .border_1()
                        .border_color(black().opacity(0.09))
                        .text_size(px(11.))
                        .line_height(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(transparent_black())
                        .group_hover("controls", |s| {
                            s.bg(rgb(color)).text_color(black().opacity(0.68))
                        })
                        .child(symbol),
                )
                .on_click(move |event, w, cx| match index {
                    0 => {
                        if crate::shell::allow_close(w, cx) && crate::overlay::allow_close(w, cx) {
                            w.remove_window();
                        }
                    }
                    1 => w.minimize_window(),
                    _ if event.modifiers().alt => w.zoom_window(),
                    _ => w.toggle_fullscreen(),
                }),
        );
    }
    row = row.child(controls);
    row
}

pub fn title(title: &'static str, w: &mut Window, cx: &mut App) -> impl IntoElement {
    let label = div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(title);
    #[cfg(target_os = "macos")]
    {
        header(w, cx, false).child(
            div()
                .flex_1()
                .flex()
                .justify_center()
                .mr(px(70.))
                .child(label),
        )
    }
    #[cfg(windows)]
    {
        let _ = w;
        gpui_component::TitleBar::new()
            .bg(cx.theme().sidebar)
            .child(label)
    }
}

#[cfg(windows)]
pub fn header(window: &mut Window, cx: &mut App, _compact: bool) -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .w_full()
        .h(px(32.))
        .flex_shrink_0()
        .child(drag_area("header-drag", window, cx))
}

pub fn drag_area(id: &'static str, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    // Only the background accepts a drag. Pressing a control and then
    // moving the pointer must never pick up the window.
    let drag = window.use_keyed_state(id, cx, |_, _| false);
    div()
        .id(id)
        .absolute()
        .size_full()
        .on_mouse_down_out(window.listener_for(&drag, |armed, _, _, _| *armed = false))
        .on_mouse_down(
            MouseButton::Left,
            window.listener_for(&drag, |armed, _, _, _| *armed = true),
        )
        .on_mouse_up(
            MouseButton::Left,
            window.listener_for(&drag, |armed, _, _, _| *armed = false),
        )
        .on_mouse_move(
            window.listener_for(&drag, |armed, e: &MouseMoveEvent, w, _| {
                if std::mem::take(armed)
                    && e.pressed_button == Some(MouseButton::Left)
                    && !w.is_fullscreen()
                {
                    w.start_window_move();
                }
            }),
        )
        .on_click(|event, w, _| {
            if event.click_count() == 2 {
                #[cfg(target_os = "macos")]
                w.titlebar_double_click();
                #[cfg(windows)]
                w.zoom_window();
            }
        })
}
