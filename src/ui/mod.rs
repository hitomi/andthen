mod capture;
mod components;
mod editor;
mod main_window;
mod media_output;
mod panels;
pub mod pin;
mod theme;
pub mod viewer;

use crate::{hotkeys::Hotkeys, platform::TrayMenu};
pub(crate) use components::floating_window::{notify, warn};
use gpui::{prelude::*, *};
use gpui_component::{
    Root, WindowExt,
    highlighter::{GrammarConfig, LanguageRegistry},
    input,
};
use main_window::MainWindow;
use panels::actions;
use std::path::PathBuf;

const TRAFFIC_LIGHT_INSET: f32 = 14.;

struct MainView(Entity<MainWindow>);
impl Global for MainView {}

pub fn init(cx: &mut App, tray: &mut TrayMenu) {
    theme::init(cx);
    let jinja = GrammarConfig::new(
        "jinja",
        tree_sitter_jinja_dialects::LANGUAGE.into(),
        vec![],
        // Kit's default themes leave special punctuation and ordinary variables uncolored.
        &tree_sitter_jinja_dialects::HIGHLIGHTS_QUERY
            .replace("@punctuation.special", "@tag")
            .replace("@variable", "@variable.special"),
        "",
        "",
    );
    for name in ["jinja", "jinja2", "minijinja"] {
        LanguageRegistry::singleton().register(name, &jinja);
    }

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
    crate::keymap::Keymap::init(editor::preset_shortcuts(), cx);
    actions::init(cx);
    let libraries = panels::library::register(cx);
    let view = cx.new(|cx| MainWindow::new(libraries, cx));
    cx.set_global(MainView(view));
    tray.register("library.title", show_library);
    panels::clipboard::quick::init(cx, tray);
    panels::clipboard::current::init(cx, tray);
    capture::init(
        cx,
        tray,
        capture::Callbacks {
            image: screenshot,
            video: media_output::recording,
        },
    );
    editor::init(tray);
    Hotkeys::register(cx, "toggle-library", |cx| {
        if !hide_active(cx) {
            show_library(cx);
        }
    });
}

fn screenshot((output, image): capture::Submission, cx: &mut App) {
    use crate::preferences::Preferences;
    use capture::Output;
    use media_output::ImageOutput;

    let prefs = cx.global::<Preferences>();
    let settings = prefs.screenshots;
    let result = match output {
        Output::FollowUp(action) => return action.run(actions::image_input(image), None, cx),
        Output::Confirm => ImageOutput {
            archive: true,
            ..ImageOutput::copy()
        },
        Output::SaveAs => ImageOutput {
            copy: settings.copy_on_save_as,
            archive: settings.archive_on_save_as,
            ..ImageOutput::save_as()
        },
        Output::Pin(target) => {
            let mut options = prefs.pin;
            if let Some((display, bounds)) = target {
                options.position = Some(pin::Position {
                    display,
                    origin: bounds.origin,
                });
                options.initial_size = Some(bounds.size);
                options.zoom = 100;
                options.folded = false;
            }
            ImageOutput {
                copy: settings.copy_on_pin,
                archive: settings.archive_on_pin,
                ..ImageOutput::pin(options)
            }
        }
    };
    result.submit(image, "Screenshot", None, cx);
}

fn pick_file(prompt_key: &'static str, cx: &App) -> impl Future<Output = Option<PathBuf>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(rust_i18n::t!(prompt_key).into_owned().into()),
    });
    async move {
        let Ok(Ok(Some(mut paths))) = paths.await else {
            return None;
        };
        paths.pop()
    }
}

// AltGr and IME input can produce text even with modifiers held.
fn typing(event: &KeyDownEvent, cx: &App) -> bool {
    let key = &event.keystroke;
    event.prefer_character_input
        || (!key.modifiers.secondary(cx)
            && (key
                .key_char
                .as_ref()
                .is_some_and(|s| s.chars().any(|c| !c.is_control()))
                || (key.is_ime_in_progress() && !matches!(key.key.as_str(), "enter" | "tab"))))
}

// Kit writes input selections directly, so claim the copy before the input consumes it.
fn track_input_copies(view: Div) -> Div {
    fn can_copy(
        state: &gpui_base::input::InputBaseState<impl input::InputModeKind>,
        cut: bool,
    ) -> bool {
        state.is_copyable() && (!cut || state.is_editable())
    }

    let track = |cut: bool, window: &mut Window, cx: &mut App| {
        let copies = match window.focused_input(cx) {
            Some(input::AnyInputState::Input(field)) => can_copy(field.read(cx), cut),
            Some(input::AnyInputState::Textarea(field)) => can_copy(field.read(cx), cut),
            Some(input::AnyInputState::Editor(field)) => can_copy(field.read(cx), cut),
            _ => false,
        };
        if copies {
            crate::clipboard::begin_write(cx);
        } else if !cut {
            let text = gpui_base::TextSelection::selected_text(window, cx);
            if !text.is_empty() {
                crate::clipboard::write(text, cx);
                cx.stop_propagation();
            }
        }
    };
    view.capture_action(move |_: &input::Copy, window, cx| track(false, window, cx))
        .capture_action(move |_: &input::Cut, window, cx| track(true, window, cx))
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

fn show_library(cx: &mut App) {
    let view = cx.global::<MainView>().0.clone();
    view.update(cx, MainWindow::back_to_library);
    show(cx);
}

fn show_clipboard(item: Option<i64>, cx: &mut App) {
    let view = cx.global::<MainView>().0.clone();
    view.update(cx, MainWindow::show_clipboard);
    panels::clipboard::focus_history(item, cx);
    show(cx);
}

fn preferred_or_main(preferred: Option<AnyWindowHandle>, cx: &App) -> Option<AnyWindowHandle> {
    let windows = cx.windows();
    preferred
        .filter(|w| windows.contains(w))
        .or_else(|| windows.into_iter().find(|w| shows::<MainWindow>(w, cx)))
}

async fn open(cx: &mut AsyncApp, view: Entity<MainWindow>) {
    if let Some(handle) = cx.update(|cx| preferred_or_main(None, cx)) {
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
            title: Some("AndThen".into()),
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
