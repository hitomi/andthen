use super::{Panel, library::LibraryPanel};
use crate::{
    i18n::Language,
    ui::components::{ShortcutEditor, dropdown},
};
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;
use gpui_kit_assets::IconName;
use rust_i18n::t;

const LIMITS: [usize; 7] = [0, 16, 32, 64, 128, 256, 512];

pub(super) struct ThumbnailLimit(pub usize);
impl Global for ThumbnailLimit {}

fn cache_preference() -> Option<std::path::PathBuf> {
    Some(
        dirs::config_dir()?
            .join("AndThen Next")
            .join("thumbnail-cache-mib"),
    )
}

impl ThumbnailLimit {
    pub(super) fn init(cx: &mut App) {
        let mib = cache_preference()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|v| v.trim().parse().ok())
            .filter(|v| LIMITS.contains(v))
            .unwrap_or(64);
        cx.set_global(Self(mib));
    }

    fn select(mib: usize, cx: &mut App) {
        if let Some(path) = cache_preference()
            && let Err(err) = std::fs::create_dir_all(path.parent().unwrap())
                .and_then(|_| std::fs::write(path, mib.to_string()))
        {
            eprintln!("Could not save thumbnail cache preference: {err}");
        }
        cx.set_global(Self(mib));
        cx.refresh_windows();
    }
}

pub(super) fn register(library: Entity<LibraryPanel>, cx: &mut App) -> Panel {
    Panel {
        title: "settings.title",
        icon: IconName::Settings,
        view: cx
            .new(|cx| {
                cx.observe(&library, |_, _, cx| cx.notify()).detach();
                Settings {
                    library,
                    shortcuts: cx.new(ShortcutEditor::new),
                }
            })
            .into(),
        footer: true,
    }
}

struct Settings {
    library: Entity<LibraryPanel>,
    shortcuts: Entity<ShortcutEditor>,
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bytes = self.library.read(cx).thumbnail_bytes();
        let usage = match bytes {
            0..1024 => format!("{bytes} B"),
            1024..1048576 => format!("{:.1} KiB", bytes as f64 / 1024.),
            _ => format!("{:.1} MiB", bytes as f64 / 1048576.),
        };
        let selector = dropdown(
            "language",
            cx.global::<Language>().clone(),
            Language::options(),
            Language::name,
            Language::select,
        );
        let card = || {
            div()
                .px(px(16.))
                .py(px(12.))
                .rounded(px(10.))
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
        };
        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap_3()
            .text_size(px(14.))
            .child(
                card()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(t!("settings.language").into_owned())
                    .child(selector),
            )
            .child(
                card()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(t!("settings.thumbnail_cache").into_owned())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("settings.cache_usage", size = usage).into_owned()),
                            ),
                    )
                    .child(dropdown(
                        "thumbnail-cache",
                        cx.global::<ThumbnailLimit>().0,
                        LIMITS,
                        |mib| {
                            if *mib == 0 {
                                t!("settings.visible_only").into_owned()
                            } else {
                                format!("{mib} MiB")
                            }
                        },
                        ThumbnailLimit::select,
                    )),
            )
            .child(
                div()
                    .mt_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("shortcuts.title").into_owned()),
            )
            .child(card().child(self.shortcuts.clone()))
    }
}
