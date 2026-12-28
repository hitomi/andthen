use super::{IconName, Object, Snapshot, Style};

#[derive(Clone, Copy)]
pub(in crate::ui::editor) enum Property {
    Shape,
    Color,
    Toggle(&'static str, IconName, fn(&mut Style) -> &mut bool),
    Number(Number),
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) enum Color {
    Stroke,
    Fill,
}

impl Color {
    pub fn id(self) -> &'static str {
        match self {
            Self::Stroke => "color",
            Self::Fill => "fill_color",
        }
    }

    pub fn value(self, mut style: Style) -> [u8; 4] {
        *self.edit(&mut style)
    }

    pub fn edit(self, style: &mut Style) -> &mut [u8; 4] {
        match self {
            Self::Stroke => &mut style.color,
            Self::Fill => &mut style.fill_color,
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) enum Unit {
    Plain,
    Percent,
    Zoom,
}

impl Unit {
    pub fn scale(self) -> f32 {
        match self {
            Self::Percent => 100.,
            _ => 1.,
        }
    }

    pub fn suffix(self) -> Option<&'static str> {
        match self {
            Self::Plain => None,
            Self::Percent => Some("%"),
            Self::Zoom => Some("×"),
        }
    }

    pub fn format(self, value: f32) -> String {
        match self {
            Self::Plain => ((value * 100.).round() / 100.).to_string(),
            Self::Percent => format!("{:.0}", value * self.scale()),
            Self::Zoom => format!("{value:.1}"),
        }
    }

    pub fn normalize(self, input: f32) -> f32 {
        match self {
            Self::Zoom => (input * 10.).round() / 10.,
            _ => input.round() / self.scale(),
        }
    }

    pub fn advance(self, value: f32, delta: f32, (min, max, step): (f32, f32, f32)) -> f32 {
        if delta == 0. {
            return value; // Preserve exact byte alpha and scaled widths.
        }
        let next = match self {
            Self::Plain => value + (delta * step).round(),
            _ => self.normalize((value + delta * step) * self.scale()),
        };
        // A DPI change may put an existing object outside the normal editing range.
        next.clamp(min.min(value), max.max(value))
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) enum Source {
    Style(fn(&mut Style) -> &mut f32),
    Data {
        read: fn(&Snapshot, Option<&Object>) -> f32,
        write: fn(&mut Snapshot, Option<usize>, f32),
    },
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) struct Number {
    pub id: &'static str,
    pub limits: (f32, f32, f32),
    pub source: Source,
    pub unit: Unit,
    pub wheel: bool,
}

impl Number {
    pub(super) const fn wheel(mut self) -> Property {
        self.wheel = true;
        Property::Number(self)
    }

    pub fn step(self, value: f32, direction: f32) -> f32 {
        self.unit.advance(value, direction, self.limits)
    }

    pub fn format(self, value: f32) -> String {
        self.unit.format(value) + self.unit.suffix().unwrap_or_default()
    }

    pub(super) const fn new(
        id: &'static str,
        limits: (f32, f32, f32),
        field: fn(&mut Style) -> &mut f32,
    ) -> Self {
        Self {
            id,
            limits,
            source: Source::Style(field),
            unit: Unit::Plain,
            wheel: false,
        }
    }
}

pub(super) const WIDTH: Number = Number::new("width", (1., 80., 1.), |s| &mut s.width);
pub(super) const WHEEL_WIDTH: Property = WIDTH.wheel();
pub(super) const WHEEL_FONT: Property =
    Number::new("font", (8., 256., 2.), |s| &mut s.font).wheel();
pub(super) const WHEEL_STRENGTH: Property =
    Number::new("strength", (2., 100., 1.), |s| &mut s.strength).wheel();
pub(super) const DASHED: Property =
    Property::Toggle("dashed", IconName::SquareDashed, |s| &mut s.dashed);
