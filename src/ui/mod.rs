mod capture;
mod components;
mod editor;
mod main_window;
mod panels;
pub mod pin;
mod theme;
pub mod viewer;

use crate::{hotkeys::Hotkeys, platform::TrayMenu};
use gpui::{prelude::*, *};
use gpui_component::{Root, Theme};
use main_window::MainWindow;

const TRAFFIC_LIGHT_INSET: f32 = 14.;

struct MainView(Entity<MainWindow>);
impl Global for MainView {}

pub fn init(cx: &mut App, tray: &mut TrayMenu) {
    theme::init(cx);
    #[cfg(target_os = "macos")]
    cx.on_window_closed(|cx, _| {
        if !cx
            .windows()
            .iter()
            .any(|w| shows::<MainWindow>(w, cx) || shows::<editor::EditorWindow>(w, cx))
        {
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
    })
    .detach();
    crate::keymap::Keymap::init(editor::preset_ids(), cx);
    let libraries = panels::library::register(cx);
    let panel = libraries.view.downgrade();
    let view = cx.new(|cx| MainWindow::new(libraries, cx));
    cx.set_global(MainView(view));
    tray.register("library.title", show);
    capture::init(cx, tray, move |image, cx| {
        save_screenshot(image, panel.clone(), cx)
    });
    editor::init(tray);
    Hotkeys::register(cx, "toggle-library", |cx| {
        if !hide_active(cx) {
            show(cx);
        }
    });
}

fn save_screenshot(image: image::RgbaImage, panel: WeakEntity<panels::LibraryPanel>, cx: &mut App) {
    use crate::screenshot::{self, Saved};
    use gpui_component::{WindowExt, notification::Notification};
    use rust_i18n::t;

    cx.spawn(async move |cx| {
        let result = cx
            .background_spawn(async move { screenshot::save(image) })
            .await;
        cx.update(|cx| {
            panels::LibraryPanel::check_pending(panel.clone(), cx);
            let notice = match result {
                Ok(Saved::Indexed(item)) => {
                    let _ = panel.update(cx, |panel, cx| panel.insert_items([*item], cx));
                    return;
                }
                Ok(Saved::Local(path)) => Notification::info(t!("library.staged").into_owned())
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
                Ok(Saved::Unindexed(path)) => Notification::warning(
                    t!("library.unindexed", path = path.display()).into_owned(),
                ),
                Err(err) => {
                    return crate::platform::show_warning(&t!(
                        "library.screenshot_failed",
                        error = err.to_string()
                    ));
                }
            };
            if let Some(window) = cx
                .windows()
                .into_iter()
                .find(|w| shows::<MainWindow>(w, cx))
            {
                let _ = window.update(cx, |_, window, cx| window.push_notification(notice, cx));
            }
        });
    })
    .detach();
}

fn shows<V: 'static>(handle: &AnyWindowHandle, cx: &App) -> bool {
    handle
        .downcast::<Root>()
        .and_then(|root| root.read(cx).ok())
        .is_some_and(|root| root.view().entity_type() == std::any::TypeId::of::<V>())
}

fn hide_active(cx: &mut App) -> bool {
    let Some(handle) = cx.active_window().filter(|w| shows::<MainWindow>(w, cx)) else {
        return false;
    };
    handle
        .update(cx, |_, window, _| {
            let active = window.is_window_active();
            if active {
                window.remove_window();
            }
            active
        })
        .unwrap_or(false)
}

pub fn show(cx: &mut App) {
    let view = cx.global::<MainView>().0.clone();
    cx.spawn(async move |cx| open(cx, view).await).detach();
}

async fn open(cx: &mut AsyncApp, view: Entity<MainWindow>) {
    if let Some(handle) = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|w| shows::<MainWindow>(w, cx))
    }) {
        cx.update(|cx| {
            cx.activate(true);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        return;
    }

    let bounds = cx.update(|cx| Bounds::centered(None, size(px(1110.), px(740.)), cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(690.), px(560.))),
        #[cfg(target_os = "macos")]
        window_background: WindowBackgroundAppearance::Blurred,
        titlebar: Some(TitlebarOptions {
            title: Some("AndThen Next".into()),
            appears_transparent: true,
            traffic_light_position: cfg!(target_os = "macos").then(|| {
                // AppKit's button bounds extend 1 pt beyond GPUI's origin.
                let origin = px(TRAFFIC_LIGHT_INSET + 1.);
                point(origin, origin)
            }),
        }),
        app_owns_titlebar_drag: cfg!(windows),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        #[cfg(target_os = "macos")]
        cx.set_activation_policy(ActivationPolicy::Regular);
        Theme::sync_system_appearance(Some(window), cx);
        window
            .observe_window_appearance(|window, cx| {
                Theme::sync_system_appearance(Some(window), cx);
            })
            .detach();
        cx.new(|cx| {
            let main = view.clone();
            cx.on_release(move |_, cx| main.update(cx, |main, cx| main.close_preview(cx)))
                .detach();
            let root = Root::new(view, window, cx);
            #[cfg(target_os = "macos")]
            let root = root.bg(transparent_black());
            root
        })
    })
    .await
    .expect("Could not open the AndThen window");
    cx.update(|cx| cx.activate(true));
}
