use super::{pin, preferred_or_main};
use crate::{
    clipboard,
    image_file::{self, Saved},
    platform,
};
use gpui::{prelude::*, *};
use gpui_component::{WindowExt, notification::Notification};
use image::RgbaImage;
use rust_i18n::t;
use std::{rc::Rc, sync::Arc};

type SavedCallback = dyn Fn(Saved, &mut App);
struct OnSaved(Rc<SavedCallback>);
impl Global for OnSaved {}

pub(super) fn on_saved(cx: &mut App, callback: impl Fn(Saved, &mut App) + 'static) {
    cx.set_global(OnSaved(Rc::new(callback)));
}

#[derive(Clone, Copy, Default)]
pub(super) struct ImageOutput {
    pub copy: bool,
    pub archive: bool,
    pub notify_saved: bool,
    pub save_as: bool,
    pub pin: Option<pin::Options>,
}

impl ImageOutput {
    pub fn copy() -> Self {
        Self {
            copy: true,
            ..Self::default()
        }
    }

    pub fn save_as() -> Self {
        Self {
            save_as: true,
            ..Self::default()
        }
    }

    pub fn pin(options: pin::Options) -> Self {
        Self {
            pin: Some(options),
            ..Self::default()
        }
    }

    pub fn save_to_library() -> Self {
        Self {
            archive: true,
            notify_saved: true,
            ..Self::default()
        }
    }

    pub fn submit(
        self,
        image: Task<Option<RgbaImage>>,
        prefix: &'static str,
        window: Option<AnyWindowHandle>,
        cx: &mut App,
    ) {
        let copy = self.copy.then(|| clipboard::begin_write(cx));
        cx.spawn(async move |cx| {
            let Some(image) = image.await else {
                return platform::show_warning(&t!("editor.render_failed"));
            };
            let image = Arc::new(image);
            if let Some(options) = self.pin {
                let pin = cx.update(|cx| pin::open(image.clone(), options, cx));
                cx.spawn(async move |_| {
                    if let Err(err) = pin.await {
                        platform::show_warning(&t!("image.pin_failed", error = err.to_string()));
                    }
                })
                .detach();
            }
            if copy.is_none() && !self.archive && !self.save_as {
                return;
            }
            let encoded = cx.background_spawn(async move { image_processing::encode_png(&image) });
            let name = (self.archive || self.save_as).then(|| {
                let time = jiff::Zoned::now().strftime("%Y-%m-%d %H-%M-%S-%3f");
                format!("{prefix} {time}")
            });
            let dialog = name.as_ref().filter(|_| self.save_as).map(|name| {
                let dir = dirs::picture_dir()
                    .or_else(dirs::home_dir)
                    .unwrap_or_default();
                cx.update(|cx| {
                    cx.activate(true);
                    cx.prompt_for_new_path(&dir, Some(&format!("{name}.png")))
                })
            });
            let png = match encoded.await {
                Ok(bytes) => Arc::new(bytes),
                Err(err) => {
                    return platform::show_warning(&t!(
                        "image.encode_failed",
                        error = err.to_string()
                    ));
                }
            };
            let save_as = dialog.map(|dialog| {
                let png = png.clone();
                cx.background_spawn(async move {
                    if let Some(path) = dialog.await?? {
                        image_file::save_as(path, &png)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
            });
            cx.update(|cx| {
                if let Some(name) = name.filter(|_| self.archive) {
                    archive(name, png.clone(), self.notify_saved, window, cx);
                }
                if let Some(copy) = copy {
                    copy.write_png(png, cx);
                }
            });
            if let Some(save) = save_as
                && let Err(err) = save.await
            {
                platform::show_warning(&t!("image.save_as_failed", error = err.to_string()));
            }
        })
        .detach();
    }
}

fn archive(
    name: String,
    png: Arc<Vec<u8>>,
    notify_saved: bool,
    window: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let save = cx.background_spawn(async move { image_file::save(&name, &png) });
    cx.spawn(async move |cx| {
        let saved = match save.await {
            Ok(saved) => saved,
            Err(err) => {
                return platform::show_warning(&t!("image.save_failed", error = err.to_string()));
            }
        };
        cx.update(|cx| {
            if notify_saved || !matches!(saved, Saved::Indexed(_)) {
                show_saved(&saved, window, cx);
            }
            if let Some(callback) = cx.try_global::<OnSaved>().map(|handler| handler.0.clone()) {
                callback(saved, cx);
            }
        });
    })
    .detach();
}

fn show_saved(saved: &Saved, window: Option<AnyWindowHandle>, cx: &mut App) {
    let target = preferred_or_main(window, cx);
    let notice = match saved {
        Saved::Indexed(_) => Notification::success(t!("image.saved").into_owned()),
        Saved::Local(path) => {
            if target.is_none() {
                return platform::show_warning(&t!("library.staged_path", path = path.display()));
            }
            let path = path.clone();
            Notification::info(t!("library.staged").into_owned())
                .on_click(move |_, _, cx| cx.reveal_path(&path))
        }
        Saved::Unindexed(path) => {
            let message = t!("library.unindexed", path = path.display()).into_owned();
            if target.is_none() {
                return platform::show_warning(&message);
            }
            Notification::warning(message)
        }
    };
    if let Some(target) = target {
        let _ = target.update(cx, |_, window, cx| window.push_notification(notice, cx));
    }
}
