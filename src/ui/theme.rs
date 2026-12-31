pub(super) mod overlay;
pub(super) mod settings;

use gpui::*;
use gpui_component::{ActiveTheme, Colorize, Root, Theme, ThemeMode};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) struct TextRole {
    size: Pixels,
    line_height: Pixels,
    weight: FontWeight,
}

impl TextRole {
    pub(super) fn metrics(self) -> (Pixels, Pixels) {
        (self.size, self.line_height)
    }
}

const fn text(size: f32, line_height: f32, weight: FontWeight) -> TextRole {
    TextRole {
        size: px(size),
        line_height: px(line_height),
        weight,
    }
}

pub(super) trait Typography: Styled + Sized {
    fn type_style(self, role: TextRole) -> Self {
        self.text_size(role.size)
            .line_height(role.line_height)
            .font_weight(role.weight)
    }
}

impl<T: Styled> Typography for T {}

pub(super) const DESCRIPTION: TextRole = text(11., 14., FontWeight::NORMAL);
pub(super) const CAPTION: TextRole = text(12., 16., FontWeight::NORMAL);
pub(super) const MUTED: TextRole = text(12., 16., FontWeight::MEDIUM);
pub(super) const LABEL: TextRole = text(13., 17., FontWeight::NORMAL);
pub(super) const KEYCAP: TextRole = text(13., 16., FontWeight::MEDIUM);
pub(super) const EMPHASIS: TextRole = text(13., 17., FontWeight::SEMIBOLD);
pub(super) const BODY: TextRole = text(14., 17., FontWeight::NORMAL);
pub(super) const SECTION_TITLE: TextRole = text(14., 18., FontWeight::SEMIBOLD);
pub(super) const READING: TextRole = text(15., 22., FontWeight::NORMAL);
pub(super) const PAGE_TITLE: TextRole = text(22., 28., FontWeight::BOLD);

pub(super) const ICON_SM: Pixels = px(12.);
pub(super) const ICON: Pixels = px(16.);
pub(super) const CONTROL_COMPACT: Pixels = px(28.);
pub(super) const CONTROL_HEIGHT: Pixels = px(30.);
pub(super) const CONTROL_WIDTH: Pixels = px(176.);
pub(super) const DISABLED_OPACITY: f32 = 0.65;

pub(super) const PIN_GRIP_SIZE: Pixels = px(22.);
pub(super) const PIN_RADIUS: Pixels = px(12.);
pub(super) const FLOATING_INSET: Pixels = px(12.);

pub(super) fn pin_shadow() -> BoxShadow {
    BoxShadow::new(px(0.), px(2.), black().opacity(0.22)).blur_radius(px(3.5))
}

pub(super) const FOLDED_PIN_RADIUS: Pixels = px(10.);
pub(super) const PIN_SPRING: SpringConfig = SpringConfig::new(1225., 70., 1.);
pub(super) const LIBRARY_HEADER_HEIGHT: Pixels = px(49.);
pub(super) const SIDEBAR_SPRING: SpringConfig = SpringConfig::new(900., 60., 1.);

pub(super) fn init(cx: &mut App) {
    // Amber.svg in the app icon.
    let amber = Hsla::from(rgb(0xff730e));
    let tint = |opacity| Some(amber.opacity(opacity).to_hex().into());

    // Kit reloads the selected config when the system appearance changes.
    Theme::update(cx, |theme| {
        for (config, dark) in [
            (&mut theme.light_theme, false),
            (&mut theme.dark_theme, true),
        ] {
            let colors = &mut Rc::make_mut(config).colors;
            let pair = |day: &'static str, night: &'static str| {
                Some(SharedString::from(if dark { night } else { day }))
            };
            colors.primary = tint(1.);
            colors.primary_foreground = Some("#23170f".into());
            colors.primary_hover = Some("#ff852e".into());
            colors.primary_active = Some("#ed6505".into());
            colors.ring = colors.primary.clone();
            colors.link = pair("#a94400", "#ffa566");
            colors.link_hover = pair("#8c3900", "#ffbc8c");
            colors.link_active = colors.link_hover.clone();
            colors.list_highlight_foreground = colors.link.clone();
            colors.list_hover = pair("black/6", "white/9");
            colors.list_active = tint(if dark { 0.20 } else { 0.14 });
            colors.list_active_border = colors.primary.clone();

            // Clear Kit's fixed defaults so these inherit primary and list colors.
            colors.slider_bar = None;
            colors.progress_bar = None;
            colors.drag_border = None;
            colors.drop_target = None;
            colors.selection = None;
            colors.table_active = None;
            colors.table_active_border = None;
            colors.table_hover = None;

            colors.group_box = pair("#f7f7f7", "#2c2c2e");
            colors.sidebar = pair("#eff0f3", "#25262a");
            colors.sidebar_border = pair("#dfe1e5", "#35363a");
            colors.sidebar_foreground = pair("#45474d", "#c7c9ce");
            colors.sidebar_accent = colors.list_active.clone();
            colors.sidebar_accent_foreground = colors.foreground.clone();
            colors.sidebar_primary = pair("#c65000", "#ff9b52");
        }
    });
    Theme::sync_system_appearance(None, cx);

    // Pins and editors can outlive the main window. Kit refreshes every window on change.
    fn sync(window: &mut Window, cx: &mut App) {
        let mode = ThemeMode::from(window.appearance());
        if cx.theme().mode != mode {
            Theme::change(mode, Some(window), cx);
        }
    }
    cx.observe_new::<Root>(|_, window, cx| {
        if let Some(window) = window {
            sync(window, cx);
            window.observe_window_appearance(sync).detach();
        }
    })
    .detach();
}

pub(super) fn library_background(cx: &App) -> Rgba {
    rgb(if cx.theme().is_dark() {
        0x1d1e21
    } else {
        0xf7f8fa
    })
}

pub(super) struct AssetCard {
    pub background: Rgba,
    pub border: Hsla,
    pub hover: Hsla,
    pub caption: Hsla,
    pub shadows: Vec<BoxShadow>,
}

pub(super) fn asset_card(selected: bool, cx: &App) -> AssetCard {
    let theme = cx.theme();
    let (background, edge, scale) = if theme.is_dark() {
        (rgb(0x303135), white().opacity(0.09), 2.2)
    } else {
        (rgb(0xffffff), black().opacity(0.06), 1.)
    };
    let tint = theme.primary;
    let (offset, blur, alpha) = if selected {
        (5., 18., 0.105)
    } else {
        (2., 8., 0.055)
    };
    let mut shadows = vec![
        BoxShadow::new(px(0.), px(1.), black().opacity(0.052 * scale)).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(offset), black().opacity(alpha * scale))
            .blur_radius(px(blur))
            .spread_radius(px(-1.)),
    ];
    if selected {
        shadows.push(BoxShadow::new(px(0.), px(0.), tint).spread_radius(px(1.)));
    }
    AssetCard {
        background,
        border: if selected { tint } else { edge },
        hover: tint.opacity(0.35),
        caption: if selected {
            tint.opacity(0.10)
        } else {
            theme.foreground.opacity(0.022)
        },
        shadows,
    }
}
