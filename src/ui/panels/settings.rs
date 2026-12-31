mod clipboard;
mod ocr;
mod pin;
mod shortcuts;
mod variables;

use super::{MainWindow, Panel, library::LibraryPanel};
use crate::{
    i18n::Language,
    preferences::Preferences,
    ui::{
        components::{
            dropdown::dropdown,
            form::{self, SettingsPage, preview, section, setting, toggle},
            sidebar,
        },
        theme,
    },
};
use andthen::library::Destination;
use gpui::{prelude::*, *};
use gpui_component::{Icon, Sizable, h_flex, progress::Progress};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use shortcuts::ShortcutEditor;
use std::sync::{Arc, LazyLock};

const SAMPLE_WIDTH: Pixels = px(256.);
const PLAYBACK_HEIGHT: Pixels = px(40.);
const LIMITS: [usize; 7] = [0, 16, 32, 64, 128, 256, 512];

fn wheel_setting(
    alternative: &'static str,
    selected: bool,
    set: fn(&mut Preferences, bool),
    cx: &App,
) -> form::SettingRow {
    let key = if cfg!(target_os = "macos") {
        "Option"
    } else {
        "Alt"
    };
    let wheel = form::segmented(
        alternative,
        [
            t!("settings.wheel_zoom").into_owned(),
            t!(alternative).into_owned(),
        ],
        usize::from(selected),
        move |index, _, cx| Preferences::update(cx, |p| set(p, *index == 1)),
        cx,
    );
    setting(
        t!("settings.wheel").into_owned(),
        Some(t!("settings.wheel_hint", key = key).into_owned()),
        wheel,
        cx,
    )
}

struct Page {
    title: &'static str,
    icon: IconName,
    content: fn(&mut Settings, Pixels, &mut Window, &mut Context<Settings>) -> SettingsPage,
}

const PAGES: &[Page] = &[
    Page {
        title: "settings.general",
        icon: IconName::Settings,
        content: |settings, width, _, cx| settings.general(width, cx),
    },
    Page {
        title: "settings.screenshots",
        icon: IconName::Camera,
        content: |settings, _, _, cx| settings.screenshots(cx),
    },
    Page {
        title: "settings.recording",
        icon: IconName::Video,
        content: |settings, _, _, cx| settings.recording(cx),
    },
    Page {
        title: "settings.clipboard",
        icon: IconName::Clipboard,
        content: |settings, _, window, cx| clipboard::page(&settings.library, window, cx),
    },
    Page {
        title: "library.title",
        icon: IconName::Database,
        content: |settings, _, _, cx| settings.library(cx),
    },
    Page {
        title: "settings.pin",
        icon: IconName::Copy,
        content: |_, width, window, cx| pin::page(width, window, cx),
    },
    Page {
        title: "variables.title",
        icon: IconName::Variable,
        content: |settings, _, window, cx| variables::page(settings, window, cx),
    },
    Page {
        title: "settings.shortcuts",
        icon: IconName::Keyboard,
        content: |_, _, window, cx| {
            window
                .use_keyed_state("shortcuts", cx, ShortcutEditor::new)
                .update(cx, |editor, cx| editor.page(window, cx))
        },
    },
];

pub(super) fn register(library: Entity<LibraryPanel>, cx: &mut Context<MainWindow>) -> Panel {
    let settings = cx.new(|cx| {
        cx.subscribe(&library, |_, _, event, cx| {
            if matches!(event, super::library::LibraryChange::Settings) {
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<super::actions::Catalog>(|_, cx| cx.notify())
            .detach();
        Settings {
            page: &PAGES[0],
            library,
            ocr: ocr::Download::Idle,
            variables: None,
        }
    });
    cx.subscribe(&settings, |main, _, _, cx| main.back_to_library(cx))
        .detach();
    Panel {
        title: "settings.title",
        icon: IconName::Settings,
        view: settings.into(),
        id: super::PanelId::Settings,
    }
}

struct Settings {
    page: &'static Page,
    library: Entity<LibraryPanel>,
    ocr: ocr::Download,
    variables: Option<variables::Inputs>,
}

impl EventEmitter<DismissEvent> for Settings {}

fn sample() -> Img {
    static ART: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Webp,
            include_bytes!("../../../assets/settings.webp").to_vec(),
        ))
    });
    img(ART.clone()).size_full().object_fit(ObjectFit::Cover)
}

fn sample_frame() -> Div {
    div()
        .w(relative(0.86))
        .max_w(SAMPLE_WIDTH)
        .aspect_ratio(16. / 9.)
}

fn video_sample(video: crate::ui::viewer::VideoOptions) -> Div {
    let volume = if video.muted {
        IconName::VolumeX
    } else {
        IconName::Volume2
    };
    let bar = move |row: Div, progress: f32| {
        let playing = video.autoplay && progress < 1.;
        row.child(
            Icon::new(if playing {
                IconName::Pause
            } else {
                IconName::Play
            })
            .small(),
        )
        .child(
            div()
                .flex_1()
                .child(Progress::new("position").small().value(progress * 100.)),
        )
        .when(video.looping, |d| {
            d.child(Icon::new(IconName::Repeat).small())
        })
        .child(Icon::new(volume).small())
    };
    let controls = h_flex()
        .absolute()
        .bottom_0()
        .w_full()
        .h(PLAYBACK_HEIGHT)
        .px_3()
        .gap_2()
        .rounded_b(theme::PIN_RADIUS)
        .text_color(theme::overlay::FOREGROUND)
        .bg(theme::settings::playback_gradient());
    let controls = if video.autoplay {
        let animation = Animation::new(std::time::Duration::from_secs(8)).with_max_fps(12.);
        controls
            .with_animation(
                ("playback", video.looping as usize),
                if video.looping {
                    animation.repeat()
                } else {
                    animation
                },
                bar,
            )
            .into_any_element()
    } else {
        bar(controls, 0.).into_any_element()
    };
    sample_frame()
        .relative()
        .rounded(theme::PIN_RADIUS)
        .shadow_lg()
        .child(sample().rounded(theme::PIN_RADIUS))
        .child(controls)
}

impl Settings {
    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let back = sidebar::item(
            "settings-back",
            IconName::ChevronLeft,
            t!("settings.back").into_owned(),
            false,
            cx,
            cx.listener(|_, _, window, cx| {
                window.blur(cx);
                cx.emit(DismissEvent);
            }),
        );
        sidebar::column(cx)
            .child(back)
            .child(sidebar::group(t!("settings.title").into_owned(), None, cx))
            .children(PAGES.iter().map(|page| {
                sidebar::item(
                    page.title,
                    page.icon,
                    t!(page.title).into_owned(),
                    self.page.title == page.title,
                    cx,
                    cx.listener(move |this, _, window, cx| {
                        window.blur(cx);
                        this.page = page;
                        cx.notify();
                    }),
                )
            }))
    }

    fn general(&self, width: Pixels, cx: &Context<Self>) -> SettingsPage {
        let prefs = cx.global::<Preferences>();
        let language = dropdown(
            "language",
            t!("settings.language").into_owned(),
            prefs.language.clone(),
            Language::options(),
            Language::name,
            Language::select,
        );
        let video = prefs.video;
        let controls = [
            toggle(
                "settings.autoplay",
                Some(t!("settings.video_hint").into_owned()),
                video.autoplay,
                |v, _, cx| Preferences::update(cx, |p| p.video.autoplay = *v),
                cx,
            ),
            toggle(
                "video.mute",
                None,
                video.muted,
                |v, _, cx| Preferences::update(cx, |p| p.video.muted = *v),
                cx,
            ),
            toggle(
                "video.loop",
                None,
                video.looping,
                |v, _, cx| Preferences::update(cx, |p| p.video.looping = *v),
                cx,
            ),
        ];
        SettingsPage::new([
            section(
                "interface",
                t!("settings.interface").into_owned(),
                [setting(
                    t!("settings.language").into_owned(),
                    None,
                    language,
                    cx,
                )],
                cx,
            ),
            self.ocr_section(cx),
            preview(
                "video",
                t!("settings.video").into_owned(),
                video_sample(video),
                controls,
                width,
                cx,
            ),
        ])
    }

    fn screenshots(&self, cx: &App) -> SettingsPage {
        let screenshots = cx.global::<Preferences>().screenshots;
        let double_click = form::segmented(
            "screenshot-double-click",
            [
                t!("global.copy").into_owned(),
                t!("settings.pin_action").into_owned(),
            ],
            usize::from(screenshots.pin_on_double_click),
            |index, _, cx| {
                Preferences::update(cx, |p| p.screenshots.pin_on_double_click = *index == 1)
            },
            cx,
        );
        let interval_title = t!("settings.scroll_interval").into_owned();
        let interval = dropdown(
            "scroll-interval",
            interval_title.clone(),
            screenshots.scroll_interval_ms,
            [40, 80, 120, 200],
            |ms| format!("{ms} ms"),
            |ms, cx| Preferences::update(cx, |p| p.screenshots.scroll_interval_ms = ms),
        );
        SettingsPage::new([
            section(
                "screenshots",
                t!("settings.general").into_owned(),
                [
                    LibraryPanel::destination_setting(&self.library, Destination::Screenshots, cx),
                    setting(
                        t!("settings.double_click").into_owned(),
                        None,
                        double_click,
                        cx,
                    ),
                ],
                cx,
            ),
            section(
                "save-as",
                t!("settings.on_save_as").into_owned(),
                [
                    toggle(
                        "settings.copy_on_save_as",
                        None,
                        screenshots.copy_on_save_as,
                        |v, _, cx| Preferences::update(cx, |p| p.screenshots.copy_on_save_as = *v),
                        cx,
                    ),
                    toggle(
                        "settings.archive_on_save_as",
                        None,
                        screenshots.archive_on_save_as,
                        |v, _, cx| {
                            Preferences::update(cx, |p| p.screenshots.archive_on_save_as = *v)
                        },
                        cx,
                    ),
                ],
                cx,
            ),
            section(
                "pin-screenshot",
                t!("settings.on_pin").into_owned(),
                [
                    toggle(
                        "settings.copy_on_pin",
                        None,
                        screenshots.copy_on_pin,
                        |v, _, cx| Preferences::update(cx, |p| p.screenshots.copy_on_pin = *v),
                        cx,
                    ),
                    toggle(
                        "settings.archive_on_pin",
                        None,
                        screenshots.archive_on_pin,
                        |v, _, cx| Preferences::update(cx, |p| p.screenshots.archive_on_pin = *v),
                        cx,
                    ),
                ],
                cx,
            ),
            section(
                "scrolling-screenshots",
                t!("settings.scrolling_screenshots").into_owned(),
                [setting(
                    interval_title,
                    Some(t!("settings.scroll_interval_hint").into_owned()),
                    interval,
                    cx,
                )],
                cx,
            ),
        ])
    }

    fn recording(&self, cx: &App) -> SettingsPage {
        let options = cx.global::<Preferences>().recording;
        let title = t!("settings.frame_rate").into_owned();
        let rate = dropdown(
            "recording-fps",
            title.clone(),
            options.fps,
            [15, 24, 30, 60],
            |fps| format!("{fps} fps"),
            |fps, cx| Preferences::update(cx, |p| p.recording.fps = fps),
        );
        SettingsPage::new([section(
            "recording",
            t!("settings.general").into_owned(),
            [
                LibraryPanel::destination_setting(&self.library, Destination::Screenshots, cx),
                setting(title, None, rate, cx),
                toggle(
                    "settings.record_cursor",
                    None,
                    options.show_cursor,
                    |v, _, cx| Preferences::update(cx, |p| p.recording.show_cursor = *v),
                    cx,
                ),
            ],
            cx,
        )])
    }

    fn library(&self, cx: &App) -> SettingsPage {
        let prefs = &cx.global::<Preferences>().library;
        let bytes = self.library.read(cx).thumbnail_bytes();
        let usage = match bytes {
            0..1024 => format!("{bytes} B"),
            1024..1048576 => format!("{:.1} KiB", bytes as f64 / 1024.),
            _ => format!("{:.1} MiB", bytes as f64 / 1048576.),
        };
        let cache_title = t!("settings.thumbnail_cache").into_owned();
        let limit = prefs.thumbnail_cache_mib;
        let cache = dropdown(
            "thumbnail-cache",
            cache_title.clone(),
            limit,
            LIMITS,
            |mib| match mib {
                0 => t!("settings.visible_only").into_owned(),
                _ => format!("{mib} MiB"),
            },
            |mib, cx| Preferences::update(cx, |p| p.library.thumbnail_cache_mib = mib),
        );
        let cache = setting(
            cache_title,
            Some(t!("settings.cache_usage", size = usage).into_owned()),
            cache,
            cx,
        );
        let cache = if limit > 0 {
            cache.with_progress(
                "cache-usage",
                bytes as f32 * 100. / (limit as f32 * 1048576.),
            )
        } else {
            cache
        };
        SettingsPage::new([
            section(
                "image-viewer",
                t!("settings.image_viewer").into_owned(),
                [wheel_setting(
                    "settings.wheel_browse",
                    prefs.wheel_browse,
                    |p, v| p.library.wheel_browse = v,
                    cx,
                )],
                cx,
            ),
            section(
                "library",
                t!("settings.index").into_owned(),
                [
                    cache,
                    toggle(
                        "settings.scan",
                        Some(t!("settings.scan_hint").into_owned()),
                        prefs.scan_on_startup,
                        |v, _, cx| Preferences::update(cx, |p| p.library.scan_on_startup = *v),
                        cx,
                    ),
                ],
                cx,
            ),
        ])
    }
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = container_query(cx.processor(|this, size: Size<Pixels>, window, cx| {
            let page = this.page;
            (page.content)(this, size.width, window, cx).render(page.title.into(), page.title, cx)
        }));
        h_flex()
            .size_full()
            .child(self.sidebar(cx))
            .child(content.flex_1().min_w_0())
    }
}
