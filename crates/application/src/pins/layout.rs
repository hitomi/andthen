//! Each instance has an expanded home, an optional folded home and a
//! separate travel trajectory. Only explicit user actions can replace the
//! saved anchors. A temporary monitor fallback is a read-only projection.
use super::recovery::{BoxRect, bounds, visible_coordinates};
#[cfg(test)]
use andthen_core::intelligence::PromptData;
use andthen_core::{
    Point, Rect,
    graphics::layout::best_display,
    pins::{
        interaction::{
            andthen_pin_icon, andthen_pin_placement, andthen_pin_resize_frame, visible_icon,
        },
        session::{Anchor, Display},
    },
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

fn shape(r: Rect) -> BoxRect {
    [[r.x, r.y], [r.width, r.height]]
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct Placement {
    frame: BoxRect,
    #[serde(rename = "screenID")]
    screen_id: Option<String>,
    relative_center: Option<[f64; 2]>,
    moved_icon: Option<BoxRect>,
    moved_preview: Option<BoxRect>,
    capture_layout: Option<HashMap<String, BoxRect>>,
}

#[derive(Deserialize, Serialize, Clone)]
pub(super) struct Anchors {
    pub(super) placement: Placement,
    pub(super) icon: Option<Placement>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    id: String,
    area: BoxRect,
    display_frame: Option<BoxRect>,
}

impl Monitor {
    pub fn new(id: String, area: Rect, bounds: Rect) -> Self {
        Self {
            id,
            area: shape(area),
            display_frame: Some(shape(bounds)),
        }
    }
    pub(super) fn display(&self) -> Display {
        Display {
            bounds: self.bounds(),
            area: self.area(),
            original: Rect::default(),
        }
    }

    fn bounds(&self) -> Rect {
        bounds(self.display_frame.unwrap_or(self.area))
    }
    pub fn area(&self) -> Rect {
        bounds(self.area)
    }
    pub fn best(frame: Rect, screens: &[Self]) -> Option<&Self> {
        let displays = screens.iter().map(Monitor::bounds).collect::<Vec<_>>();
        best_display(frame, &displays).map(|i| &screens[i])
    }
}

impl Placement {
    pub(super) fn valid(&self) -> bool {
        let valid = |r: BoxRect| r[1][0] > 0. && r[1][1] > 0. && visible_coordinates(r);
        self.relative_center
            .is_none_or(|[x, y]| x.is_finite() && y.is_finite())
            && valid(self.frame)
            && self.moved_icon.is_none_or(valid)
            && self.moved_preview.is_none_or(valid)
            && self
                .capture_layout
                .as_ref()
                .is_none_or(|layout| layout.values().copied().all(valid))
    }

    fn resolve(&self, screens: &[Monitor]) -> Rect {
        let displays = screens
            .iter()
            .map(|m| Display {
                bounds: m.bounds(),
                area: m.area(),
                original: self
                    .capture_layout
                    .as_ref()
                    .and_then(|map| map.get(&m.id))
                    .copied()
                    .map(bounds)
                    .unwrap_or_default(),
            })
            .collect::<Vec<_>>();
        let anchor = Anchor {
            frame: bounds(self.frame),
            moved_icon: self.moved_icon.map(bounds).unwrap_or_default(),
            moved_preview: self.moved_preview.map(bounds).unwrap_or_default(),
            relative: self
                .relative_center
                .map(|p| Point::new(p[0], p[1]))
                .unwrap_or_default(),
            has_relative: self.relative_center.is_some(),
            home: screens
                .iter()
                .position(|s| Some(&s.id) == self.screen_id.as_ref())
                .unwrap_or(screens.len()),
            participants: self.capture_layout.as_ref().map_or(0, HashMap::len),
        };
        anchor.resolve(&displays)
    }

    pub(super) fn captured(frame: Rect, screens: &[Monitor]) -> Option<Self> {
        let home = Monitor::best(frame, screens)?;
        let mut p = Self::placed(
            home,
            frame,
            Point::new(frame.width, frame.height),
            false,
            false,
        );
        p.frame = shape(frame);
        p.capture_layout = Some(
            screens
                .iter()
                .filter(|s| s.bounds().intersection(frame).is_some())
                .map(|s| (s.id.clone(), shape(s.bounds())))
                .collect(),
        );
        p.valid().then_some(p)
    }

    pub(super) fn placed(
        screen: &Monitor,
        preview: Rect,
        preferred: Point,
        folded: bool,
        moved: bool,
    ) -> Self {
        let next = andthen_pin_placement(preview, preferred, screen.area(), folded, moved);
        Self {
            frame: shape(next.frame),
            screen_id: Some(screen.id.clone()),
            relative_center: Some([next.relative.x, next.relative.y]),
            moved_icon: (next.icon.width > 0.).then(|| shape(next.icon)),
            moved_preview: (next.preview.width > 0.).then(|| shape(next.preview)),
            capture_layout: None,
        }
    }
}

impl Anchors {
    pub(super) fn project(&self, screens: &[Monitor]) -> Rect {
        let content = self.placement.resolve(screens);
        let Some(icon) = &self.icon else {
            return content;
        };
        let proposed = icon.resolve(screens);
        let displays = screens
            .iter()
            .map(|m| Display {
                bounds: m.bounds(),
                area: m.area(),
                original: Rect::default(),
            })
            .collect::<Vec<_>>();
        visible_icon(content, proposed, &displays)
    }

    pub(super) fn change(
        &mut self,
        command: u8,
        actual: Rect,
        screens: &[Monitor],
        moving: bool,
    ) -> Option<()> {
        let actual_size = Point::new(actual.width, actual.height);
        match command {
            1 => {
                let target = Monitor::best(actual, screens)?;
                let [w, h] = self.placement.frame[1];
                let expanded =
                    Placement::placed(target, actual, Point::new(w, h), self.icon.is_some(), true);
                self.icon = expanded.moved_icon.map(|frame| Placement {
                    frame,
                    moved_icon: None,
                    ..expanded.clone()
                });
                self.placement = expanded;
            }
            2 if self.icon.is_none() => {
                let home = if moving {
                    self.placement.resolve(screens)
                } else {
                    actual
                };
                let target = Monitor::best(home, screens)?;
                let preview = if moving {
                    andthen_pin_resize_frame(home, actual_size, target.area(), true)
                } else {
                    actual
                };
                self.placement = Placement::placed(target, preview, actual_size, false, false);
            }
            3 => {
                if self.icon.is_some() {
                    self.icon = None;
                } else {
                    let frame = andthen_pin_icon(actual, self.placement.resolve(screens), moving);
                    self.icon = Some(match Monitor::best(frame, screens) {
                        Some(target) => Placement::placed(
                            target,
                            frame,
                            Point::new(frame.width, frame.height),
                            false,
                            false,
                        ),
                        None => Placement {
                            frame: shape(frame),
                            screen_id: None,
                            relative_center: None,
                            moved_icon: None,
                            moved_preview: None,
                            capture_layout: None,
                        },
                    });
                }
            }
            _ => return None,
        }
        Some(())
    }
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct Home {
    anchors: Option<Anchors>,
    displays: Vec<Monitor>,
}

#[cfg(test)]
#[repr(C)]
struct View {
    frame: Rect,
    anchors: PromptData,
}
#[cfg(test)]
impl Home {
    fn apply(
        &mut self,
        command: u8,
        actual: Rect,
        moving: bool,
        initial: &[u8],
        displays: &[u8],
    ) -> Option<View> {
        if !displays.is_empty() {
            self.displays = serde_json::from_slice(displays).ok()?;
        }
        if !initial.is_empty() {
            let pair: Anchors = serde_json::from_slice(initial).ok()?;
            if !pair.placement.valid() || !pair.icon.as_ref().is_none_or(Placement::valid) {
                return None;
            }
            self.anchors = Some(pair);
        }
        let current = self.anchors.as_ref()?;
        if command == 0 {
            return Some(View {
                frame: current.project(&self.displays),
                anchors: PromptData::INVALID,
            });
        }
        let mut next = current.clone();
        next.change(command, actual, &self.displays, moving)?;
        if !next.placement.valid() || !next.icon.as_ref().is_none_or(Placement::valid) {
            return None;
        }
        let frame = next.project(&self.displays);
        let anchors = PromptData::owned(serde_json::to_vec(&next).ok()?);
        self.anchors = Some(next);
        Some(View { frame, anchors })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_in_the_menu_bar_keeps_its_pixels_even_across_a_screen_seam() {
        let left = Monitor::new(
            "left".into(),
            Rect::new(-900., -300., 900., 1168.),
            Rect::new(-900., -300., 900., 1200.),
        );
        let right = Monitor::new(
            "right".into(),
            Rect::new(0., 0., 1440., 868.),
            Rect::new(0., 0., 1440., 900.),
        );
        let screens = [left, right];
        let frame = Rect::new(-60.5, 870., 168.5, 30.);
        let placement = Placement::captured(frame, &screens).unwrap();
        assert_eq!(placement.resolve(&screens), frame);
        let fallback = placement.resolve(&screens[1..]);
        assert!(screens[1].area().encloses(fallback));
        assert_eq!(placement.resolve(&screens), frame);
    }

    #[test]
    fn folding_a_travelling_window_and_monitor_loss_preserve_the_saved_display() {
        let input = br#"{"placement":{"frame":[[-700,120],[320,180]],"screenID":"left","relativeCenter":[0.46,0.35]}}"#;
        let screens = br#"[{"id":"left","area":[[-1000,0],[1000,600]]},{"id":"right","area":[[0,0],[1000,600]]}]"#;
        let right = br#"[{"id":"right","area":[[0,0],[1000,600]]}]"#;
        let mut home = Home::default();
        let original = home
            .apply(0, Rect::default(), true, input, screens)
            .unwrap()
            .frame;
        assert!(original.x < 0.);
        let travelling = bounds([[100., 100.], [320., 180.]]);
        let folded = home.apply(3, travelling, true, &[], &[]).unwrap();
        assert!(folded.frame.x < 0.);
        let bytes = unsafe { folded.anchors.into_bytes().unwrap() };
        let mut restored = Home::default();
        let fallback = restored
            .apply(0, Rect::default(), false, &bytes, right)
            .unwrap();
        assert!(fallback.frame.x >= 0.);
        let expanded = restored
            .apply(3, fallback.frame, false, &[], screens)
            .unwrap();
        assert_eq!(shape(expanded.frame), shape(original));
        let _ = unsafe { expanded.anchors.into_bytes() };
        let resized = restored
            .apply(2, bounds([[300., 230.], [200., 130.]]), true, &[], &[])
            .unwrap();
        assert!(resized.frame.x < 0.);
        assert_eq!(resized.frame.width, 200.);
        let _ = unsafe { resized.anchors.into_bytes() };
        let moved = restored.apply(1, travelling, false, &[], &[]).unwrap();
        let layout: Anchors =
            serde_json::from_slice(&unsafe { moved.anchors.into_bytes().unwrap() }).unwrap();
        assert_eq!(layout.placement.screen_id.as_deref(), Some("right"));
    }
}
