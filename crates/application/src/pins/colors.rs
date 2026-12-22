//! Color inspection never samples editable layers. The raster is the visible
//! composite, less excluded regions. One model outlives inspector handoffs.
mod bitmap;
pub use andthen_core::pins::sampler::Pixel;
use andthen_core::{
    Rect,
    pins::sampler::{Change, Edit, Effect, Event, Input, Sampler, Swatches},
};
pub use bitmap::{Raster, Rgb, strip};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    points: Vec<Pixel>,
    selected: usize,
    visible: bool,
    original: bool,
    automatic: bool,
    label_palette: bool,
    format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<[[f64; 2]; 2]>,
}
impl Default for Saved {
    fn default() -> Self {
        Self {
            points: vec![],
            selected: 0,
            visible: true,
            original: false,
            automatic: false,
            label_palette: false,
            format: "HEX".into(),
            region: None,
        }
    }
}
pub(super) fn orient(
    settings: &mut plist::Dictionary,
    size: andthen_core::Point,
    op: crate::content::media::Orientation,
) -> Option<()> {
    let mut saved: Saved = plist::from_value(&plist::Value::Dictionary(settings.clone())).ok()?;
    let (w, h) = (size.x as i64 - 1, size.y as i64 - 1);
    for point in &mut saved.points {
        (point.x, point.y) = op.project(point.x.clamp(0, w), point.y.clamp(0, h), w, h);
    }
    if let Some([[x, y], [dx, dy]]) = saved.region {
        let edge =
            |x: f64, y: f64| op.project(x.clamp(0., size.x), y.clamp(0., size.y), size.x, size.y);
        let (a, b) = edge(x, y);
        let (c, d) = edge(x + dx, y + dy);
        saved.region =
            (a != c && b != d).then_some([[a.min(c), b.min(d)], [(a - c).abs(), (b - d).abs()]]);
    }
    settings.remove("region");
    settings.extend(plist::to_value(&saved).ok()?.into_dictionary()?);
    Some(())
}
pub struct Inspector {
    sampler: Sampler,
    pub change: Change,
    pub original: bool,
    pub rgb: bool,
}
impl Inspector {
    pub(crate) fn restore(settings: &plist::Dictionary) -> Self {
        let saved: Saved =
            plist::from_value(&plist::Value::Dictionary(settings.clone())).unwrap_or_default();
        let mut sampler = Sampler::default();
        let settings = Swatches {
            selected: saved.selected.min(saved.points.len().saturating_sub(1)) as i64,
            visible: saved.visible,
            automatic: saved.automatic,
            labels: saved.label_palette,
            region: saved
                .region
                .map(|[[x, y], [w, h]]| Rect::new(x, y, w, h))
                .unwrap_or_default(),
        };
        sampler.restore(settings, &saved.points);
        Self {
            sampler,
            change: Change {
                settings,
                ..Default::default()
            },
            original: saved.original,
            rgb: saved.format == "RGB",
        }
    }
    pub(crate) fn update(&self, settings: &mut plist::Dictionary) -> Option<()> {
        // Dragging only replaces one element. The journal snapshots the
        // dictionary at its checkpoint instead of serializing every event.
        if self.change.edit == Edit::Move
            && let Some(points) = settings
                .get_mut("points")
                .and_then(plist::Value::as_array_mut)
            && points.len() == self.points().len()
            && let Some(point) = points.get_mut(self.selected())
        {
            *point = plist::to_value(&self.points()[self.selected()]).ok()?;
            return Some(());
        }
        let s = self.change.settings;
        let r = s.region;
        let state = plist::to_value(&Saved {
            points: self.sampler.points().to_vec(),
            selected: s.selected as usize,
            visible: s.visible,
            original: self.original,
            automatic: s.automatic,
            label_palette: s.labels,
            region: (r.width > 0. && r.height > 0.).then_some([[r.x, r.y], [r.width, r.height]]),
            format: self.format().into(),
        })
        .ok()?;
        settings.remove("region");
        settings.extend(state.into_dictionary()?);
        Some(())
    }
    pub fn format(&self) -> &'static str {
        if self.rgb { "RGB" } else { "HEX" }
    }
    pub fn points(&self) -> &[Pixel] {
        self.sampler.points()
    }
    pub fn selected(&self) -> usize {
        self.change.settings.selected as usize
    }
    pub fn checked(&self, id: &str, value: &str) -> Option<Pixel> {
        let p = *self.points().get(id.parse::<usize>().ok()?)?;
        (value == format!("{},{}", p.x, p.y)).then_some(p)
    }
    pub fn apply(
        &mut self,
        op: &str,
        id: &str,
        value: &str,
        raster: Option<&Raster>,
    ) -> Option<Response> {
        let mut index = -1;
        let mut point = Pixel::default();
        let mut end = Pixel::default();
        let event = match op {
            "beginSample" => Event::Start,
            "endSample" => Event::Stop,
            "invalidate" => Event::Invalidate,
            _ if !self.change.active => return None,
            "escape" => Event::Escape,
            "labels" => Event::Labels,
            "visible" => Event::Visible,
            "delete" => Event::Delete,
            "chooseRange" => Event::ToggleRange,
            "full" => Event::Full,
            "automatic" if matches!(id, "0" | "1") => {
                index = i64::from(id == "1");
                Event::Automatic
            }
            "source" if matches!(id, "preview" | "original") => {
                self.original = id == "original";
                Event::Invalidate
            }
            "format" if matches!(id, "HEX" | "RGB") => {
                self.rgb = id == "RGB";
                self.change.edit = Edit::Update;
                return Some(Response {
                    save: true,
                    ..Default::default()
                });
            }
            "choose" => {
                self.checked(id, value)?;
                index = id.parse().ok()?;
                Event::Select
            }
            "nudge" => {
                let (x, y) = match id {
                    "left" => (-1, 0),
                    "right" => (1, 0),
                    "up" => (0, -1),
                    "down" => (0, 1),
                    _ => return None,
                };
                point = Pixel { x, y };
                Event::Nudge
            }
            "range" | "rangeEnd" => {
                let [x, y, w, h] = serde_json::from_str::<[i64; 4]>(value).ok()?;
                point = Pixel { x, y };
                end = Pixel { x: w, y: h };
                if op == "range" {
                    Event::Range
                } else {
                    Event::CommitRange
                }
            }
            "lens" | "pick" | "move" | "release" => {
                let [x, y] = serde_json::from_str::<[i64; 2]>(value).ok()?;
                point = Pixel { x, y };
                match op {
                    "lens" => Event::Lens,
                    "move" => Event::Drag,
                    "release" => Event::Release,
                    _ => {
                        if !id.is_empty() {
                            index = i64::try_from(id.parse::<usize>().ok()?).ok()?;
                        }
                        Event::Pick
                    }
                }
            }
            _ => return None,
        };
        let (width, height) = raster.map(Raster::size).unwrap_or_default();
        self.change = self.sampler.apply(Input {
            event,
            index,
            point,
            end,
            width: width.into(),
            height: height.into(),
            opaque: raster.is_some_and(|r| r.at(point).is_some()),
        });
        let c = &self.change;
        Some(Response {
            point: c.point,
            save: c.edit != Edit::None || op == "source",
            effect: if event == Event::Stop {
                Effect::Hide
            } else {
                c.effect
            },
        })
    }
}

#[derive(Default)]
pub struct Response {
    pub point: Pixel,
    pub save: bool,
    pub effect: Effect,
}

#[cfg(test)]
mod tests;
