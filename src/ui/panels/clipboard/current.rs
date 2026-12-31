use super::*;
use crate::{
    hotkeys::Hotkeys,
    platform::{TrayMenu, clipboard as native, floating},
    ui::{
        components::{
            floating_window::{FloatingWindow, near_pointer},
            toolbar::{divider, surface},
        },
        pin, shows, warn,
    },
};
use andthen_next::Content;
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
    let index = tray.register(record_label(cx), |cx| {
        Preferences::update(cx, |p| p.clipboard.enabled = !p.clipboard.enabled)
    });
    cx.observe_global::<Preferences>(move |cx| {
        TrayMenu::set_label(index, record_label(cx), cx);
        close_hint(cx);
    })
    .detach();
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
    _panel: FloatingWindow,
    content: Content,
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
    let Some(frame) = near_pointer(size(px(320.), px(52.)), cx) else {
        return;
    };
    cx.spawn(async move |cx| {
        let _ = FloatingWindow::open(
            false,
            move |window, cx| {
                let mut panel = FloatingWindow::default();
                if eligible(sequence, cx) {
                    panel.place(Some(frame), window, cx);
                }
                let handle = window.window_handle();
                let dismiss = cx.spawn(async move |_, cx| {
                    let mut deadline = Instant::now() + Duration::from_secs(6);
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(120))
                            .await;
                        let now = Instant::now();
                        if frame.contains(&floating::pointer()) {
                            deadline = deadline.max(now + Duration::from_secs(2));
                        }
                        if now >= deadline || !cx.update(|cx| eligible(sequence, cx)) {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                            break;
                        }
                    }
                });
                Hint {
                    _panel: panel,
                    content,
                    dismiss: Some(dismiss),
                }
            },
            cx,
        )
        .await;
    })
    .detach();
}

impl Render for Hint {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = surface(cx).size_full().items_center();
        let part = &self.content;
        let kind = Kind::of(std::slice::from_ref(part));
        let (leading, title) = if kind == Kind::Image {
            let view = window.use_keyed_state("hint-content", cx, |_, cx| {
                let image = part.clone();
                Detail::load(move || Some(vec![image]), cx)
            });
            view.read(cx).image_preview(size(px(64.), px(36.)), cx)
        } else {
            let text = match part {
                Content::Text(text) => text.chars().take(160).collect(),
                Content::Path(path) => path.to_string_lossy().into_owned(),
                Content::Image { .. } => t!("clipboard.image").into_owned(),
            };
            (
                Icon::new(timeline::symbol(kind))
                    .size(theme::ICON)
                    .text_color(cx.theme().muted_foreground)
                    .into_any_element(),
                SharedString::from(timeline::preview(kind, &text)),
            )
        };
        let preview = h_flex().size_full().gap_2().px_1().child(leading).child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .type_style(theme::LABEL)
                .child(title),
        );
        if pin::label(part.mime()).is_none() {
            return bar.child(preview);
        }
        bar.child(
            Button::new("pin")
                .ghost()
                .size_full()
                .px_0()
                .accessibility_label(t!("shortcuts.pin_clipboard").into_owned())
                .child(
                    preview.child(divider()).child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .type_style(theme::EMPHASIS)
                            .text_color(cx.theme().blue)
                            .child(Icon::new(IconName::Pin).size(theme::ICON))
                            .child(t!("clipboard.pin_preview").into_owned()),
                    ),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.dismiss.take().is_some() {
                        pin_content(this.content.clone(), Some(window), cx);
                    }
                })),
        )
    }
}
