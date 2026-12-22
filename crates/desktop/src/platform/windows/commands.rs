//! Only explicit commands reach the clipboard. Both GPUI actions and the
//! system-wide shortcut capture the revision at the time of the gesture.
use super::{COMPOSER, PASTE, QR_REVISION, System, label, open_pin};
use crate::{platform::input::*, qr};
use gpui::*;
use gpui_component::{WindowExt, notification::Notification};
pub(super) fn notice(cx: &mut AsyncApp, error: ReadError) {
    let text = match error {
        ReadError::Unavailable => {
            label("暂时无法访问剪贴板。", "Clipboard unavailable. Try again.")
        }
        ReadError::Changed => label("剪贴板内容已变更。", "Clipboard changed. Try again."),
        ReadError::Sensitive => label(
            "已跳过私密剪贴板内容。",
            "Private clipboard content skipped.",
        ),
        ReadError::Unsupported => {
            label("没有可用的剪贴板内容。", "No compatible clipboard content.")
        }
        ReadError::TooLarge => label("剪贴板内容过大。", "Clipboard content is too large."),
    };
    if let Some(owner) = COMPOSER
        .get()
        .or_else(|| cx.update(|cx| cx.windows().first().copied()))
    {
        let _ = owner.update(cx, |_, w, cx| {
            w.push_notification(Notification::warning(text), cx);
        });
    }
}

actions!(andthen_windows, [PasteText, OpenClipboardItem]);

pub(super) fn start(cx: &mut App) -> impl Fn(Result<Sequence, ReadError>) + use<> {
    let (requests, receiver) = async_channel::bounded(2);
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-v", PasteText, None),
        KeyBinding::new("ctrl-shift-q", OpenClipboardItem, None),
    ]);
    let paste = requests.clone();
    cx.on_action(move |_: &PasteText, cx| {
        if let Some(token) = PASTE.get()
            && COMPOSER.get() == cx.active_window()
        {
            let _ = paste.try_send((System.sequence(), Some(token)));
        } else {
            cx.propagate();
        }
    });
    let local = requests.clone();
    cx.on_action(move |_: &OpenClipboardItem, _| {
        let _ = local.try_send((System.sequence(), None));
    });
    cx.spawn(async move |cx| {
        while let Ok((sequence, paste_token)) = receiver.recv().await {
            let owner = COMPOSER.get();
            let revision = QR_REVISION.get();
            let kind = if paste_token.is_some() {
                ContentKind::PlainText
            } else {
                ContentKind::ImageOrText
            };
            let content = cx
                .background_executor()
                .spawn(async move { System.read(sequence?, kind) })
                .await;
            let item = match content {
                Ok(content) if System.sequence() == sequence => content,
                Ok(_) => {
                    notice(cx, ReadError::Changed);
                    continue;
                }
                Err(error) => {
                    notice(cx, error);
                    continue;
                }
            };
            match item {
                ClipboardContent::Text(text) => cx.update(|cx| {
                    if owner != COMPOSER.get() || revision != QR_REVISION.get() {
                        return;
                    }
                    if let Some(token) = paste_token {
                        if owner == cx.active_window() && qr::paste_token(cx) == Some(token) {
                            qr::paste(token, &text, cx);
                        }
                    } else {
                        qr::open(text, cx);
                    }
                }),
                ClipboardContent::Png(bytes) => {
                    if let Err(error) = open_pin(bytes, cx).await
                        && let Some(owner) = owner
                    {
                        let _ = owner.update(cx, |_, w, cx| {
                            w.push_notification(Notification::error(error), cx);
                        });
                    }
                }
            }
        }
    })
    .detach();
    move |sequence| {
        let _ = requests.try_send((sequence, None));
    }
}
