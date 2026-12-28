use super::{
    capture::{Output, Submission},
    panels::LibraryPanel,
    pin,
};
use crate::{clipboard, platform, preferences::Preferences, screenshot};
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::sync::Arc;

pub(super) fn finish((output, image): Submission, panel: WeakEntity<LibraryPanel>, cx: &mut App) {
    let prefs = cx.global::<Preferences>();
    let settings = prefs.screenshots;
    let mut options = prefs.pin;
    let (copy, archive) = match output {
        Output::Confirm => (true, true),
        Output::SaveAs => (settings.copy_on_save_as, settings.archive_on_save_as),
        Output::Pin(_) => (settings.copy_on_pin, settings.archive_on_pin),
    };
    let copy = copy.then(|| clipboard::begin_write(cx));
    cx.spawn(async move |cx| {
        let Some(image) = image.await else {
            return platform::show_warning(&t!("editor.render_failed"));
        };
        let image = Arc::new(image);
        if let Output::Pin(target) = output {
            if let Some((display, bounds)) = target {
                options.position = Some(pin::Position {
                    display,
                    origin: bounds.origin,
                });
                options.initial_size = Some(bounds.size);
                options.zoom = 100;
                options.folded = false;
            }
            let pin = cx.update(|cx| pin::open(image.clone(), options, cx));
            cx.spawn(async move |_| {
                if let Err(err) = pin.await {
                    platform::show_warning(&t!("capture.pin_failed", error = err.to_string()));
                }
            })
            .detach();
            if copy.is_none() && !archive {
                return;
            }
        }

        let name = jiff::Zoned::now()
            .strftime("Screenshot %Y-%m-%d %H-%M-%S-%3f")
            .to_string();
        let save_as = (output == Output::SaveAs).then(|| cx.update(|cx| prompt_save_as(&name, cx)));
        let encoded = cx
            .background_spawn(async move { image_processing::encode_png(&image) })
            .await;
        let png = match encoded {
            Ok(bytes) => Arc::new(bytes),
            Err(err) => {
                return platform::show_warning(&t!(
                    "capture.encode_failed",
                    error = err.to_string()
                ));
            }
        };
        cx.update(|cx| {
            if archive {
                LibraryPanel::save_screenshot(panel, name, png.clone(), cx);
            }
            if let Some(save_as) = save_as {
                save_as(png.clone(), cx);
            }
            if let Some(copy) = copy {
                copy.write_png(png, cx);
            }
        });
    })
    .detach();
}

fn prompt_save_as(name: &str, cx: &mut App) -> impl FnOnce(Arc<Vec<u8>>, &mut App) + use<> {
    let dir = dirs::picture_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default();
    cx.activate(true);
    let dialog = cx.prompt_for_new_path(&dir, Some(&format!("{name}.png")));
    move |png, cx| {
        let save = cx.background_spawn(async move {
            if let Some(path) = dialog.await?? {
                screenshot::save_as(path, &png)?;
            }
            Ok::<_, anyhow::Error>(())
        });
        cx.spawn(async move |_| {
            if let Err(err) = save.await {
                platform::show_warning(&t!("capture.save_as_failed", error = err.to_string()));
            }
        })
        .detach();
    }
}
