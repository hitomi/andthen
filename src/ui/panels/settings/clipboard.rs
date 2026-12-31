use super::super::{clipboard::is_app_name, file_size};
use super::*;
use crate::{
    clipboard::{RecordedCopy, local_image_bytes},
    platform,
    ui::components::dropdown::dropdown_menu,
};
use gpui_component::{
    Disableable,
    button::Button,
    menu::{PopupMenu, PopupMenuItem},
};

pub(super) fn page(
    library: &Entity<LibraryPanel>,
    window: &mut Window,
    cx: &mut App,
) -> SettingsPage {
    let usage = window.use_keyed_state("clipboard-storage", cx, |_, cx| {
        cx.observe_global::<RecordedCopy>(|usage: &mut Usage, cx| {
            if !matches!(usage, Usage::Loading) && cx.global::<RecordedCopy>().image {
                *usage = Usage::scan(false, cx);
            }
        })
        .detach();
        Usage::scan(false, cx)
    });
    let settings = &cx.global::<Preferences>().clipboard;
    let interval_title = t!("settings.clipboard_interval").into_owned();
    let interval = dropdown(
        "clipboard-interval",
        interval_title.clone(),
        settings.poll_interval_ms,
        [50, 100, 250, 350, 500, 1000],
        |ms| format!("{ms} ms"),
        |ms, cx| Preferences::update(cx, |p| p.clipboard.poll_interval_ms = ms),
    );
    let duration_title = t!("settings.clipboard_pin_hint_duration").into_owned();
    let duration = dropdown(
        "clipboard-preview-duration",
        duration_title.clone(),
        settings.pin_hint_duration_ms,
        [500, 1000, 1500, 2000, 3000, 4000, 6000, 10000],
        |ms| t!("settings.seconds", value = *ms as f64 / 1000.).into_owned(),
        |ms, cx| Preferences::update(cx, |p| p.clipboard.pin_hint_duration_ms = ms),
    );
    let title = t!("settings.clipboard_excluded_apps");
    let hint = if cfg!(windows) {
        t!("settings.clipboard_excluded_windows_hint")
    } else {
        t!("settings.clipboard_excluded_hint")
    };
    let apps = dropdown_menu(
        "clipboard-exclusions",
        &title,
        t!(
            "settings.clipboard_manage_apps",
            count = settings
                .excluded_apps
                .iter()
                .filter(|(id, name)| is_app_name(id, name))
                .count()
        )
        .into_owned(),
        None,
        exclusions_menu,
    );
    SettingsPage::new([section(
        "clipboard",
        t!("settings.general").into_owned(),
        [
            toggle(
                "settings.clipboard_record",
                Some(t!("settings.clipboard_record_hint").into_owned()),
                settings.enabled,
                |enabled, _, cx| Preferences::update(cx, |p| p.clipboard.enabled = *enabled),
                cx,
            ),
            setting(interval_title, None, interval, cx),
            toggle(
                "settings.clipboard_pin_hint",
                Some(t!("settings.clipboard_pin_hint_details").into_owned()),
                settings.pin_hint,
                |enabled, _, cx| Preferences::update(cx, |p| p.clipboard.pin_hint = *enabled),
                cx,
            ),
            setting(duration_title, None, duration, cx),
            setting(title.into_owned(), Some(hint.into_owned()), apps, cx),
            LibraryPanel::destination_setting(library, Destination::Clipboard, cx),
            storage(usage, cx),
        ],
        cx,
    )])
}

enum Usage {
    Loading,
    Ready { bytes: u64, cleaned: bool },
    Failed,
}

impl Usage {
    fn scan(clean: bool, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { local_image_bytes(clean) })
                .await;
            let _ = this.update(cx, |state, cx| {
                *state = result.map_or(Self::Failed, |bytes| Self::Ready {
                    bytes,
                    cleaned: clean,
                });
                cx.notify();
            });
        })
        .detach();
        Self::Loading
    }
}

fn storage(usage: Entity<Usage>, cx: &App) -> form::SettingRow {
    let state = usage.read(cx);
    let (note, label, clean) = match state {
        Usage::Ready { bytes, cleaned } => (
            t!("settings.clipboard_storage_hint", size = file_size(*bytes)),
            if *cleaned {
                t!("settings.clipboard_cleaned")
            } else {
                t!("settings.clipboard_cleanup")
            },
            true,
        ),
        Usage::Loading => (
            t!("settings.clipboard_storage_loading"),
            t!("settings.clipboard_cleanup"),
            false,
        ),
        Usage::Failed => (
            t!("settings.clipboard_storage_failed"),
            t!("shortcuts.retry"),
            false,
        ),
    };
    let button = Button::new("cleanup-clipboard")
        .small()
        .label(label.into_owned())
        .loading(matches!(state, Usage::Loading))
        .disabled(matches!(
            state,
            Usage::Loading | Usage::Ready { bytes: 0, .. } | Usage::Ready { cleaned: true, .. }
        ))
        .on_click(move |_, _, cx| {
            usage.update(cx, |state, cx| {
                *state = Usage::scan(clean, cx);
                cx.notify();
            })
        });
    form::editor_row(
        t!("settings.clipboard_storage").into_owned(),
        Some(note.into_owned()),
        div().flex_none().child(button),
        false,
        cx,
    )
}

fn exclusions_menu(
    mut menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    menu = menu.scrollable(true).item(
        PopupMenuItem::new(t!("settings.clipboard_add_apps").into_owned())
            .icon(IconName::Plus)
            .on_click(|_, _, cx| add_apps(cx)),
    );
    let mut apps = cx.global::<Preferences>().clipboard.excluded_apps.clone();
    apps.retain(|id, name| is_app_name(id, name));
    if !apps.is_empty() {
        menu = menu.separator();
    }
    for (id, name) in apps {
        menu = menu.submenu(name, window, cx, move |menu, _, _| {
            let id = id.clone();
            menu.item(
                PopupMenuItem::new(t!("settings.clipboard_remove_app").into_owned())
                    .icon(IconName::Minus)
                    .on_click(move |_, _, cx| {
                        Preferences::update(cx, |p| {
                            p.clipboard.excluded_apps.remove(&id);
                        });
                    }),
            )
        });
    }
    menu
}

fn add_apps(cx: &mut App) {
    let selection = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(t!("settings.clipboard_exclude").into_owned().into()),
    });
    cx.spawn(async move |cx| {
        let paths = match selection.await {
            Ok(Ok(None)) => return,
            Ok(Ok(Some(paths))) if paths.is_empty() => return,
            Ok(Ok(Some(paths))) => paths,
            _ => return cx.update(|cx| crate::ui::warn(&t!("settings.clipboard_add_failed"), cx)),
        };
        let count = paths.len();
        let apps = cx
            .background_spawn(async move {
                paths
                    .iter()
                    .filter_map(|path| platform::clipboard::application(path))
                    .collect::<Vec<_>>()
            })
            .await;
        cx.update(|cx| {
            if apps.len() < count {
                crate::ui::warn(
                    &t!(
                        "settings.clipboard_apps_skipped",
                        count = count - apps.len()
                    ),
                    cx,
                );
            }
            if !apps.is_empty() {
                Preferences::update(cx, |p| p.clipboard.excluded_apps.extend(apps));
            }
        });
    })
    .detach();
}
