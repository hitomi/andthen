use super::*;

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
}

pub(in crate::ui::editor) const SELECT: Preset =
    Preset::new(&Tool::DEFAULT, IconName::MousePointer);
const PEN: Preset = Preset::new(&contour::PEN, IconName::Pencil);
const HIGHLIGHTER: Preset = Preset {
    style: Style {
        color: [255, 230, 0, 89],
        width: 24.,
        ..Style::DEFAULT
    },
    ..Preset::new(&highlighter::TOOL, IconName::Highlighter)
};
const RECT: Preset = Preset::new(&geometry::RECT, IconName::RectangleHorizontal);
const OVAL: Preset = Preset::new(&geometry::OVAL, IconName::Circle);
const ARROW: Preset = Preset::new(&arrow::TOOL, IconName::ArrowUpRight);
const MOSAIC: Preset = Preset {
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
};
const BLUR: Preset = Preset {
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
};
const TEXT: Preset = Preset::new(&label::TOOL, IconName::Type);
const NUMBER: Preset = Preset::new(&number::TOOL, IconName::Hash);

pub(in crate::ui::editor) const CAPTURE_GROUPS: &[&[Preset]] = &[
    &[SELECT],
    &[PEN, HIGHLIGHTER, RECT, OVAL, ARROW],
    &[MOSAIC, BLUR],
    &[TEXT, NUMBER],
];

const DRAW: &[Preset] = &[
    PEN,
    HIGHLIGHTER,
    RECT,
    OVAL,
    Preset::new(&geometry::TRIANGLE, IconName::Triangle),
    Preset::new(&contour::POLYGON, IconName::Pentagon),
    ARROW,
    Preset::new(&line::TOOL, IconName::Slash),
];
const QUICK: &[Preset] = &[
    MOSAIC,
    BLUR,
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
    TEXT,
    NUMBER,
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
