pub(crate) fn measure(
    composite: &[u8],
    base: &[u8],
    marks: Option<&[u8]>,
) -> Option<andthen_application::pins::registry::managed::RasterInfo> {
    andthen_application::pins::registry::managed::RasterInfo::inspect(
        composite, base, marks, raster,
    )
}
#[cfg(windows)]
fn raster(
    data: &[u8],
    preview: bool,
) -> Option<andthen_application::pages::delivery::media::Image> {
    use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
    use std::io::Cursor;
    let mut decoder = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    if !andthen_core::canvas::andthen_image_size_valid(width.into(), height.into()) {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut pixels = DynamicImage::from_decoder(decoder).ok()?;
    pixels.apply_orientation(orientation);
    let mut out = Cursor::new(Vec::new());
    if preview {
        pixels
            .thumbnail(440, 440)
            .write_to(&mut out, ImageFormat::Png)
            .ok()?;
    }
    Some(andthen_application::pages::delivery::media::Image {
        width: pixels.width(),
        height: pixels.height(),
        thumbnail: out.into_inner(),
    })
}
pub(crate) use andthen_application::platform::{self as input, ImageOutput};
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(all(test, not(windows)))]
#[path = "windows/payload.rs"]
mod windows_payload;

/// Preserve the exact selection for authorization and history policy.
pub(crate) fn copy_selected_text(
    selection: &andthen_application::content::Selection,
    w: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    copy_selected_text_then(selection, copy_intent(), w, cx, |_, _| {});
}

/// GPUI's normal field actions write straight to the OS, bypassing history
/// policy. Resolve the visible range against the owning session first.
pub(crate) fn copy_field_fragment(
    field: &gpui::Entity<gpui_component::input::TextareaState>,
    cut: bool,
    w: &mut gpui::Window,
    cx: &mut gpui::App,
    resolve: impl Fn(&str, std::ops::Range<usize>) -> Option<andthen_application::content::Selection>
    + 'static,
) {
    use gpui::Focusable;
    cx.stop_propagation();
    let state = field.read(cx);
    if !state.is_copyable() || state.is_composing() || (cut && !state.is_editable()) {
        return;
    }
    let ranges = state.selections();
    let text = state.value();
    let selection = match ranges.as_slice() {
        [(range, _)] => resolve(&text, range.clone()),
        _ => None,
    };
    let Some(selection) = selection else {
        show_copy(None, w, cx);
        return;
    };
    if !cut {
        return copy_selected_text(&selection, w, cx);
    }
    // A late write can never cut a newer selection, even in the same field.
    let field = field.clone();
    let original = selection.clone();
    copy_selected_text_then(&selection, copy_intent(), w, cx, move |w, cx| {
        let state = field.read(cx);
        if field.focus_handle(cx).is_focused(w)
            && state.is_editable()
            && !state.is_composing()
            && state.value() == text
            && state.selections() == ranges
            && resolve(&text, ranges[0].0.clone()).is_some_and(|s| s.same_inputs(&original))
        {
            field.update(cx, |state, cx| state.replace("", w, cx));
        }
    });
}

pub(crate) fn copy_selected_text_then(
    selection: &andthen_application::content::Selection,
    intent: andthen_application::input::output::CopyIntent,
    w: &mut gpui::Window,
    cx: &mut gpui::App,
    copied: impl FnOnce(&mut gpui::Window, &mut gpui::App) + 'static,
) {
    use andthen_application::workspace::DesktopWorkspace;
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let selection = selection.clone();
    #[cfg(feature = "operation-probe")]
    let publish = {
        let _ = intent;
        |_: &mut gpui::Window, text: &str| crate::operations::probe::write_text(text)
    };
    #[cfg(not(feature = "operation-probe"))]
    let publish = move |w: &mut gpui::Window, text: &str| publish_output_checked(w, text, intent);
    let window = w.window_handle();
    cx.spawn(async move |cx| {
        let receipt = app
            .copy_selected_text(&selection, |text| {
                window
                    .update(cx, |_, w, _| publish(w, text))
                    .unwrap_or(andthen_application::input::output::Write::Failed)
            })
            .await;
        let _ = window.update(cx, |_, w, cx| {
            use andthen_application::input::output::Receipt;
            if matches!(receipt, Receipt::Copied | Receipt::Recording(_)) {
                copied(w, cx);
            }
            show_copy(Some(receipt), w, cx);
        });
    })
    .detach();
}

pub(crate) fn copy_output(text: &str, w: &mut gpui::Window, cx: &mut gpui::App) {
    use andthen_application::workspace::DesktopWorkspace;
    let result = DesktopWorkspace::application()
        .map(|app| app.copy_temporary(text, |text| publish_output(w, text)));
    show_copy(result, w, cx);
}

pub(crate) fn show_copy(
    result: Option<andthen_application::input::output::Receipt>,
    w: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    use crate::library::label;
    use andthen_application::input::output::Receipt;
    use gpui_component::{WindowExt, notification::Notification};
    // A notification inside a one-line bubble covers the next action.
    let transient = crate::overlay::transient(w.window_handle().window_id());
    let failure = match result {
        Some(Receipt::Recording(done)) => {
            let window = w.window_handle();
            cx.spawn(async move |cx| {
                if done.recv().await == Ok(true) {
                    cx.update(crate::library::refresh);
                } else {
                    let message = label(
                        "已复制，但未能保存剪贴板历史。",
                        "Copied, but could not save clipboard history.",
                    );
                    if transient {
                        cx.update(|cx| crate::feedback::show(message.into(), cx));
                    } else {
                        let _ = window.update(cx, |_, w, cx| {
                            w.push_notification(Notification::error(message), cx)
                        });
                    }
                }
            })
            .detach();
            None
        }
        Some(Receipt::Copied) => None,
        Some(Receipt::Unknown) => Some(label(
            "复制结果未知，请先检查剪贴板。未自动重试。",
            "Copy outcome unknown. Check the clipboard. No automatic retry.",
        )),
        Some(Receipt::Unsupported) => Some(label(
            "文本含有无法复制的空字符。",
            "Cannot copy text containing null characters.",
        )),
        _ => Some(label("无法写入剪贴板。", "Could not write to clipboard.")),
    };
    let text = failure.unwrap_or_else(|| label("已复制", "Copied"));
    if transient {
        return crate::feedback::show(text.into(), cx);
    }
    let notice = if failure.is_some() {
        Notification::error(text)
    } else {
        Notification::success(text)
    };
    w.push_notification(notice, cx);
}

fn output_name(qr: bool) -> String {
    dated_name(if qr { " QR" } else { " Image" }, "png")
}
pub(crate) fn dated_name(kind: &str, extension: &str) -> String {
    use std::hash::{BuildHasher, RandomState};
    let now = jiff::Zoned::now().strftime("%Y-%m-%d %H.%M.%S").to_string();
    let suffix = RandomState::new().hash_one(()) % 1_000_000;
    format!("AndThen{kind} {now} {suffix:06}.{extension}")
}

/// One live display, encoded off the UI thread in the formats required by the clipboard.
pub(crate) struct DisplayCopy {
    pub png: Vec<u8>,
    pub bitmap: Option<Vec<u8>>,
}

pub(crate) fn copy_intent() -> andthen_application::input::output::CopyIntent {
    use input::ClipboardSource;
    andthen_application::input::output::CopyIntent::observe(|| System.sequence().ok())
}

pub(crate) use self::read_image as read_material;

pub(crate) fn write_materials(
    app: &andthen_application::workspace::Application,
    intent: andthen_application::input::output::CopyIntent,
    items: andthen_application::input::output::ClipboardWrite<'_>,
) -> andthen_application::input::output::Write {
    #[cfg(target_os = "macos")]
    let board = macos::clipboard::NativeBoard;
    #[cfg(windows)]
    let board = windows::NativeBoard::default();
    app.write_clipboard(intent, &board, items)
}
