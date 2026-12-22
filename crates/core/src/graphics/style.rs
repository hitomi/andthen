//! Editor control domains. Only the edited field may be clamped: historical
//! layers can have stroke widths outside the toolbar range after reframing.

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Color {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
}
impl Color {
    fn parse(text: &str) -> Option<Self> {
        if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let rgb = u32::from_str_radix(text, 16).ok()?;
        let channel = |shift: u32| f64::from((rgb >> shift) & 255) / 255.;
        Some(Self {
            red: channel(16),
            green: channel(8),
            blue: channel(0),
        })
    }
}

fn scalar(text: &str, lo: f64, hi: f64) -> Option<f64> {
    let value = text.parse::<f64>().ok()?;
    value.is_finite().then(|| value.clamp(lo, hi))
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Ink {
    pub color: Color,
    pub width: f64,
    pub font: f64,
    pub strength: f64,
    pub magnification: f64,
    pub opacity: f64,
    pub next: u32,
    pub dashed: bool,
    pub double_arrow: bool,
}
impl Ink {
    pub fn change(mut self, field: &str, value: &str) -> Option<Self> {
        match field {
            "color" => self.color = Color::parse(value)?,
            "width" => self.width = scalar(value, 1., 26.)?,
            "fontSize" => self.font = scalar(value, 8., 180.)?,
            "strength" => self.strength = scalar(value, 2., 60.)?,
            "magnification" => self.magnification = scalar(value, 1.1, 8.)?,
            "opacity" => self.opacity = scalar(value, 0.05, 1.)?,
            "next" => self.next = scalar(value, 0., 99999.)? as u32,
            "dashed" => self.dashed = !self.dashed,
            "doubleArrow" => self.double_arrow = !self.double_arrow,
            _ => return None,
        }
        Some(self)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Backdrop {
    pub background: Color,
    pub second: Color,
    pub padding: f64,
    pub radius: f64,
    pub shadow: f64,
    pub ratio: f64,
    pub gradient: bool,
}
impl Backdrop {
    pub fn change(mut self, field: &str, value: &str) -> Option<Self> {
        match field {
            "gradient" => self.gradient = !self.gradient,
            "ratio" => {
                let ratio = value.parse::<f64>().ok()?;
                if ratio != 0. && !(0.01..=100.).contains(&ratio) {
                    return None;
                }
                self.ratio = ratio;
            }
            "padding" => self.padding = scalar(value, 0., 320.)?,
            "radius" => self.radius = scalar(value, 0., 120.)?,
            "shadow" => self.shadow = scalar(value, 0., 100.)?,
            "background" => self.background = Color::parse(value)?,
            "second" => self.second = Color::parse(value)?,
            "colors" => {
                let (a, b) = value.split_once(',')?;
                self.background = Color::parse(a)?;
                self.second = Color::parse(b)?;
            }
            _ => return None,
        }
        Some(self)
    }
}
