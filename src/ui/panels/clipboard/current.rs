use super::*;
use crate::{
    hotkeys::Hotkeys,
    platform::{TrayMenu, clipboard as native},
    ui::{
        components::floating_window::{FloatingWindow, dismiss_button, near_pointer, outer_shadow},
        pin, shows, warn,
    },
};
use andthen::Content;
use std::time::Instant;

#[derive(Default)]
struct Request {
    reading: Option<Task<()>>,
    sequence: Option<u64>,
}
impl Global for Request {}

pub(in crate::ui) fn init(cx: &mut App, tray: &mut TrayMenu) {
    let pin_current = |cx: &mut App| read_and_pin(false, cx);
    Hotkeys::register(cx, "pin-clipboard", pin_current);
    Hotkeys::register(cx, "special-copy", |cx| read_and_pin(true, cx));
    tray.register("shortcuts.pin_clipboard", pin_current);
    tray.register("clipboard.title", |cx| crate::ui::show_clipboard(None, cx));
    let mut label = record_label(cx);
    let index = tray.register(label, |cx| {
        Preferences::update(cx, |p| p.clipboard.enabled = !p.clipboard.enabled)
    });
    cx.observe_global::<Preferences>(move |cx| {
        let next = record_label(cx);
        if next != label {
            label = next;
            TrayMenu::set_label(index, label, cx);
        }
        if !cx.global::<Preferences>().clipboard.pin_hint {
            close_hint(cx);
        }
    })
    .detach();
    // The listener outlives patches. Resolve the current hint function on every copy.
    #[cfg(feature = "hot-reload")]
    let hint = |sequence, parts: &[Content], cx: &mut App| {
        subsecond::HotFn::current(hint).call((sequence, parts, cx))
    };
    crate::clipboard::init(hint, cx);
}

fn record_label(cx: &App) -> &'static str {
    if cx.global::<Preferences>().clipboard.enabled {
        "clipboard.pause"
    } else {
        "clipboard.resume"
    }
}

pub(super) fn pin_content(content: Content, hint: Option<&Window>, cx: &mut App) {
    let mut options = cx.global::<Preferences>().pin;
    let hint = hint.map(|window| {
        options.position = pin::Position::from_window(window, cx).ok();
        options.toolbar = true;
        window.window_handle()
    });
    let task = pin::open(content, options, cx);
    cx.spawn(async move |cx| {
        let result = task.await;
        if let Some(handle) = hint {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        if result.is_err() {
            cx.update(|cx| warn(&t!("viewer.unreadable"), cx));
        }
    })
    .detach();
}

fn read_and_pin(copy_first: bool, cx: &mut App) {
    let reading = cx.spawn(async move |cx| {
        let result = read_content(copy_first, cx).await;
        cx.update(|cx| {
            let request = cx.global_mut::<Request>();
            request.reading = None;
            match result {
                Ok((sequence, content)) => {
                    request.sequence = Some(sequence);
                    pin_content(content, None, cx);
                }
                Err(key) => warn(&t!(key), cx),
            }
        });
    });
    cx.default_global::<Request>().reading = Some(reading);
}

async fn read_content(copy_first: bool, cx: &mut AsyncApp) -> Result<(u64, Content), &'static str> {
    let before = if copy_first {
        Some(send_copy(cx).await?)
    } else {
        None
    };
    let start = Instant::now();
    let mut error = if copy_first {
        "clipboard.copy_unchanged"
    } else {
        "clipboard.pin_empty"
    };
    loop {
        // Some apps clear the clipboard and publish its contents in separate steps.
        if let Some(sequence) = native::sequence().filter(|&s| Some(s) != before) {
            error = "clipboard.pin_empty";
            let content = cx
                .background_spawn(async move {
                    native::current(sequence, |part| pin::label(part.mime()).is_some())
                })
                .await;
            if let Some(content) = content {
                return Ok((sequence, content));
            }
        }
        if !copy_first || start.elapsed() >= Duration::from_millis(900) {
            return Err(error);
        }
        cx.background_executor()
            .timer(Duration::from_millis(30))
            .await;
    }
}

async fn send_copy(cx: &mut AsyncApp) -> Result<u64, &'static str> {
    const NOT_SENT: &str = "clipboard.copy_not_sent";
    let before = if let Some(handle) = cx.update(local_window) {
        let before = native::sequence().ok_or(NOT_SENT)?;
        handle
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(
                    Keystroke {
                        modifiers: Modifiers::secondary_key(cx),
                        key: "c".into(),
                        key_char: None,
                    },
                    cx,
                );
            })
            .map_err(|_| NOT_SENT)?;
        before
    } else {
        let target = native::destination().ok_or(NOT_SENT)?;
        #[cfg(target_os = "macos")]
        if target.needs_access() && !target.request_access() {
            return Err("clipboard.copy_permission");
        }
        #[cfg(windows)]
        {
            if cx.update(|cx| cx.global::<Hotkeys>().intercepts_copy()) {
                return Err(NOT_SENT);
            }
            // SendInput inherits held modifiers, including the shortcut's Alt.
            let start = Instant::now();
            while native::copy_held() {
                if start.elapsed() >= Duration::from_millis(900) {
                    return Err(NOT_SENT);
                }
                cx.background_executor()
                    .timer(Duration::from_millis(15))
                    .await;
            }
        }
        let before = native::sequence().ok_or(NOT_SENT)?;
        if !target.copy() {
            return Err(NOT_SENT);
        }
        before
    };
    Ok(before)
}

struct Hint {
    panel: FloatingWindow,
    content: Content,
    title: Option<SharedString>,
    hovered: bool,
    dismiss: Option<Task<()>>,
}

fn close_hint(cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find(|w| shows::<Hint>(w, cx)) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

fn eligible(sequence: u64, cx: &App) -> bool {
    let s = &cx.global::<Preferences>().clipboard;
    s.pin_hint
        && native::sequence() == Some(sequence)
        && cx
            .try_global::<Request>()
            .is_none_or(|r| r.sequence != Some(sequence) && r.reading.is_none())
}

fn hint(sequence: u64, parts: &[Content], cx: &mut App) {
    if !eligible(sequence, cx) {
        return;
    }
    close_hint(cx);
    let Some(content) = parts
        .iter()
        .find(|part| pin::label(part.mime()).is_some())
        .or_else(|| parts.first())
        .cloned()
    else {
        return;
    };
    let title = match &content {
        Content::Text(text) => {
            let sample: String = text.chars().take(160).collect();
            Some(SharedString::from(timeline::preview(Kind::Text, &sample)))
        }
        Content::Path(path) if !content.mime().starts_with("image/") => {
            Some(timeline::preview(Kind::Files, &path.to_string_lossy()).into())
        }
        _ => None,
    };
    cx.spawn(async move |cx| {
        let _ = FloatingWindow::open(
            false,
            move |window, cx| {
                crate::platform::set_popup_shadow(window, false);
                let mut hint = Hint {
                    panel: FloatingWindow::default(),
                    content,
                    title,
                    hovered: false,
                    dismiss: None,
                };
                let Some(frame) =
                    near_pointer(hint.size(window, cx), cx).filter(|_| eligible(sequence, cx))
                else {
                    window.remove_window();
                    return hint;
                };
                hint.panel.place(Some(frame), window, cx);
                let handle = window.window_handle();
                let duration = Duration::from_millis(
                    cx.global::<Preferences>().clipboard.pin_hint_duration_ms,
                );
                hint.dismiss = Some(cx.spawn(async move |hint, cx| {
                    let mut deadline = Instant::now() + duration;
                    loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        cx.background_executor()
                            .timer(remaining.min(Duration::from_millis(120)))
                            .await;
                        let now = Instant::now();
                        if hint.read_with(cx, |hint, _| hint.hovered).unwrap_or(false) {
                            deadline = deadline.max(now + duration.min(Duration::from_secs(2)));
                        }
                        if now >= deadline || !cx.update(|cx| eligible(sequence, cx)) {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                            break;
                        }
                    }
                }));
                hint
            },
            cx,
        )
        .await;
    })
    .detach();
}

impl Hint {
    fn size(&self, window: &Window, cx: &App) -> Size<Pixels> {
        let space = cx.theme().spacing_tokens();
        let height = px(36.);
        let Some(title) = &self.title else {
            return size(px(160.), height);
        };
        let mut run = window.text_style().to_run(title.len());
        run.font.family = cx.theme().font_family.clone();
        let line = window.text_system().layout_line(
            title.clone(),
            theme::CAPTION.metrics().0,
            &[run],
            None,
        );
        let mut width = line.width.ceil() + space.md * 2. + space.xs;
        if matches!(self.content, Content::Path(_)) {
            width += theme::ICON_SM + space.sm;
        }
        size(width.clamp(height + space.md, px(224.)), height)
    }
}

impl Render for Hint {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let space = cx.theme().spacing_tokens();
        let mut preview = h_flex().size_full().gap(space.sm).px(space.md);
        let title = if let Some(title) = &self.title {
            if matches!(self.content, Content::Path(_)) {
                let kind = Kind::of(std::slice::from_ref(&self.content));
                preview = preview.child(
                    Icon::new(timeline::symbol(kind))
                        .size(theme::ICON_SM)
                        .text_color(cx.theme().muted_foreground),
                );
            }
            title.clone()
        } else {
            let view = window.use_keyed_state("hint-content", cx, |_, cx| {
                let image = self.content.clone();
                Detail::load(move || Some(vec![image]), cx)
            });
            let (image, title) = view.read(cx).image_preview(size(px(44.), px(24.)), cx);
            preview = preview.child(image);
            title
        };
        let preview = preview.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .type_style(theme::CAPTION)
                .text_color(cx.theme().popover_foreground)
                .child(title),
        );
        let (dismiss, hovered) =
            dismiss_button(t!("global.dismiss").into_owned(), true, window, cx);
        self.hovered = hovered;
        let bar = div()
            .size_full()
            .rounded_full()
            .child(outer_shadow(window.viewport_size().height / 2., 1.))
            .bg(theme::overlay::floating_surface(cx));
        let bar = if pin::label(self.content.mime()).is_none() {
            bar.child(preview)
        } else {
            bar.child(
                Button::new("pin")
                    .ghost()
                    .rounded_full()
                    .size_full()
                    .px_0()
                    .accessibility_label(t!("clipboard.pin_preview").into_owned())
                    .child(preview)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.dismiss.take().is_some() {
                            pin_content(this.content.clone(), Some(window), cx);
                        }
                    })),
            )
        };
        bar.child(dismiss)
    }
}
