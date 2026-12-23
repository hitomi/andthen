//! Only explicit commands reach the clipboard. Both GPUI actions and the
//! system-wide shortcut capture the revision at the time of the gesture.
use super::{COMPOSER, PASTE, QR_REVISION, System, clipboard, label, workspace};
use crate::{platform::input::*, qr};
use andthen_application::{input::output::ClipboardItem, workspace::DesktopWorkspace};
use gpui::*;
pub(super) fn notice(_cx: &mut AsyncApp, error: ReadError) {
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
    workspace::feedback(text.into());
}

actions!(andthen_windows, [OpenClipboardItem]);

pub(super) fn start(cx: &mut App) -> impl Fn(Result<Sequence, ReadError>) + use<> {
    let (requests, receiver) = async_channel::bounded(2);
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-v", qr::PastePlainText, None),
        KeyBinding::new("ctrl-shift-q", OpenClipboardItem, None),
    ]);
    let submit = move |sequence, token| {
        if requests
            .try_send((DesktopWorkspace::generation(), sequence, token))
            .is_err()
        {
            workspace::feedback(
                label(
                    "剪贴板操作排队失败，请重试。",
                    "Could not queue clipboard action. Try again.",
                )
                .into(),
            );
        }
    };
    let paste = submit.clone();
    cx.on_action(move |_: &qr::PastePlainText, cx| {
        if let Some(token) = PASTE.get()
            && COMPOSER.get() == cx.active_window()
        {
            paste(System.sequence(), Some(token));
        } else {
            cx.propagate();
        }
    });
    let local = submit.clone();
    cx.on_action(move |_: &OpenClipboardItem, _| {
        local(System.sequence(), None);
    });
    cx.spawn(async move |cx| {
        while let Ok((generation, sequence, paste_token)) = receiver.recv().await {
            let current = || generation.is_some() && DesktopWorkspace::generation() == generation;
            if !current() {
                continue;
            }
            let owner = COMPOSER.get();
            let revision = QR_REVISION.get();
            let result = async {
                let seq = sequence?;
                let app = DesktopWorkspace::application().ok_or(ReadError::Unavailable)?;
                if let Some(token) = paste_token {
                    let read = async {
                        cx.background_executor()
                            .spawn(async move { System.read(seq, ContentKind::PlainText) })
                            .await
                    };
                    let input = app.qr_clipboard(seq, read, || System.sequence()).await?;
                    if current() && owner == COMPOSER.get() && revision == QR_REVISION.get() {
                        cx.update(|cx| {
                            if owner == cx.active_window() && qr::paste_token(cx) == Some(token) {
                                qr::paste_selection(token, &input, cx);
                            }
                        });
                    }
                    return Ok(());
                }
                let read = cx
                    .background_executor()
                    .spawn(async move { clipboard::explicit(seq) });
                match app
                    .open_clipboard_item(seq, read, || System.sequence())
                    .await?
                {
                    ClipboardItem::Qr(input) => {
                        if owner == COMPOSER.get()
                            && revision == QR_REVISION.get()
                            && !cx.update(|cx| qr::open_selection(input, cx))
                        {
                            return Err(ReadError::Changed);
                        }
                    }
                    ClipboardItem::Pin(mounted) => {
                        cx.spawn(async move |_| {
                            if mounted.mounted().await.is_err()
                                && DesktopWorkspace::generation() == generation
                            {
                                workspace::feedback(
                                    label("无法创建贴窗。", "Could not open pin.").into(),
                                );
                            }
                        })
                        .detach();
                    }
                }
                Ok(())
            }
            .await;
            if current()
                && let Err(e) = result
            {
                notice(cx, e);
            }
        }
    })
    .detach();
    move |sequence| submit(sequence, None)
}
