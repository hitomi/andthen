use super::super::Editor;
use super::*;
use gpui::{App, Entity, Task};
pub(in crate::ui) struct Preset {
    pub(in crate::ui::editor) id: &'static str,
    pub(in crate::ui::editor) tool: &'static Tool,
    pub(in crate::ui::editor) icon: IconName,
    pub(in crate::ui::editor) tint: Option<u32>,
    pub(in crate::ui::editor) style: Style,
}
impl Preset {
    const fn new(tool: &'static Tool, icon: IconName) -> Self {
        Self {
            id: tool.id,
            tool,
            icon,
            tint: None,
            style: Style::DEFAULT,
        }
    }
    pub fn activate(
        &'static self,
        editor: &Entity<Editor>,
        pick: impl FnOnce(&mut App) -> Task<Option<Image>>,
        cx: &mut App,
    ) {
        let Some(make_layer) = self.tool.on_image else {
            return editor.update(cx, |e, cx| e.choose(self, cx));
        };
        let image = pick(cx);
        editor.update(cx, |e, cx| {
            e.pending_image = Some(cx.spawn(async move |editor, cx| {
                let image = image.await;
                let _ = editor.update(cx, |e, cx| {
                    e.pending_image = None;
                    if let Some(image) = image {
                        e.choose(&SELECT, cx);
                        let layer = make_layer(image, e.state.page.crop, e.preset_style(self));
                        e.place(layer, cx);
                    }
                });
            }));
        });
    }
}
pub(in crate::ui::editor) const SELECT: Preset =
    Preset::new(&Tool::DEFAULT, IconName::MousePointer);
const DRAW: &[Preset] = &[
    Preset::new(&contour::PEN, IconName::Pencil),
    Preset {
        style: Style {
            color: [255, 230, 0, 89],
            width: 24.,
            ..Style::DEFAULT
        },
        ..Preset::new(&highlighter::TOOL, IconName::Highlighter)
    },
    Preset::new(&geometry::RECT, IconName::RectangleHorizontal),
    Preset::new(&geometry::OVAL, IconName::Circle),
    Preset::new(&geometry::TRIANGLE, IconName::Triangle),
    Preset::new(&contour::POLYGON, IconName::Pentagon),
    Preset::new(&arrow::TOOL, IconName::ArrowUpRight),
    Preset::new(&line::TOOL, IconName::Slash),
];
const QUICK: &[Preset] = &[
    Preset {
        id: "quick_mosaic",
        tool: &geometry::RECT,
        icon: IconName::Grid3x3,
        tint: None,
        style: Style {
            stroke: false,
            fill: Fill::Mosaic,
            strength: 16.,
            ..Style::DEFAULT
        },
    },
    Preset {
        id: "quick_blur",
        tool: &geometry::RECT,
        icon: IconName::Droplet,
        tint: None,
        style: Style {
            stroke: false,
            fill: Fill::Blur,
            strength: 20.,
            ..Style::DEFAULT
        },
    },
    Preset {
        id: "red_outline",
        tool: &geometry::RECT,
        icon: IconName::Square,
        tint: Some(0xff0000),
        style: Style {
            color: [255, 0, 0, 255],
            width: 8.,
            ..Style::DEFAULT
        },
    },
];
const LABELS: &[Preset] = &[
    Preset::new(&label::TOOL, IconName::Type),
    Preset::new(&number::TOOL, IconName::Hash),
    Preset {
        style: Style {
            color: [52, 199, 89, 255],
            ..Style::DEFAULT
        },
        ..Preset::new(&checkmark::TOOL, IconName::CircleCheck)
    },
    Preset::new(&lens::TOOL, IconName::ZoomIn),
    Preset::new(&measure::TOOL, IconName::Ruler),
];
const WATERMARK: Preset = Preset::new(&watermark::TOOL, IconName::Stamp);
pub(in crate::ui::editor) const GROUPS: &[&[Preset]] = &[
    &[SELECT],
    DRAW,
    QUICK,
    LABELS,
    &[WATERMARK, Preset::new(&crop::TOOL, IconName::Crop)],
];
pub(in crate::ui::editor) fn all() -> impl Iterator<Item = &'static Preset> {
    GROUPS.iter().copied().flatten()
}
pub(in crate::ui::editor) fn capture() -> impl Iterator<Item = &'static Preset> {
    all().filter(|preset| preset.tool.gesture != Gesture::Crop)
}
