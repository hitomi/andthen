//! Sampling lives with the pin, not its inspector. A grip is valid only until
//! the next selection, raster invalidation or inspector handoff. The caller
//! supplies native pixel availability for insertions; existing points can
//! cross transparent gaps so keyboard nudges never get stuck.
use crate::Rect;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[repr(C)]
pub struct Pixel {
    pub x: i64,
    pub y: i64,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Swatches {
    pub selected: i64,
    pub region: Rect,
    pub visible: bool,
    pub automatic: bool,
    pub labels: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Event {
    Start,
    Stop,
    Invalidate,
    Escape,
    Lens,
    Add,
    Pick,
    Select,
    Hold,
    Move,
    MoveHeld,
    Drag,
    Release,
    Delete,
    Nudge,
    ToggleRange,
    Range,
    CommitRange,
    Full,
    Automatic,
    Labels,
    Visible,
    CancelGrip,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Input {
    pub width: i64,
    pub height: i64,
    pub index: i64,
    pub point: Pixel,
    pub end: Pixel,
    pub event: Event,
    pub opaque: bool,
}

impl Input {
    fn contains(self, p: Pixel) -> bool {
        (0..self.width).contains(&p.x) && (0..self.height).contains(&p.y)
    }
}

#[derive(Default, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Edit {
    #[default]
    None,
    Update,
    Insert,
    Move,
    Remove,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Effect {
    #[default]
    None,
    Pin,
    Brief,
    Hide,
    Blocked,
    Refresh,
    Close,
}

#[derive(Default)]
#[repr(C)]
pub struct Change {
    pub settings: Swatches,
    pub point: Pixel,
    pub preview: Rect,
    pub index: i64,
    pub revision: i64,
    pub generation: i64,
    pub edit: Edit,
    pub effect: Effect,
    pub active: bool,
    pub held: bool,
    pub choosing: bool,
}

#[derive(Default)]
pub struct Sampler {
    points: Vec<Pixel>,
    saved: Swatches,
    revision: i64,
    generation: i64,
    active: bool,
    held: bool,
    choosing: bool,
    preview: Rect,
}

impl Sampler {
    fn invalidate(&mut self) {
        self.held = false;
        self.choosing = false;
        self.preview = Rect::default();
    }

    fn focus(&mut self, index: i64, held: bool, out: &mut Change) {
        let Some(&p) = self.points.get(index as usize) else {
            return;
        };
        self.revision = self.revision.wrapping_add(1);
        self.held = held;
        if self.saved.selected != index {
            self.saved.selected = index;
            out.edit = Edit::Update;
        }
        out.point = p;
        out.effect = if held { Effect::Pin } else { Effect::Brief };
    }

    pub fn points(&self) -> &[Pixel] {
        &self.points
    }

    pub fn restore(&mut self, saved: Swatches, values: &[Pixel]) {
        self.held = false;
        self.saved = saved;
        self.points.clear();
        self.points.extend_from_slice(values);
    }

    pub fn apply(&mut self, input: Input) -> Change {
        let mut change = Change::default();
        self.reduce(input, &mut change);
        change.settings = self.saved;
        change.preview = self.preview;
        change.revision = self.revision;
        change.generation = self.generation;
        change.active = self.active;
        change.held = self.held;
        change.choosing = self.choosing;
        change
    }

    fn reduce(&mut self, input: Input, out: &mut Change) {
        use Event::*;
        let Input {
            point,
            index,
            event,
            ..
        } = input;
        let selected = self.saved.selected;
        out.index = selected;
        match event {
            Start => {
                if !self.active {
                    self.generation = self.generation.wrapping_add(1);
                }
                self.active = true;
            }
            Stop => {
                self.active = false;
                self.invalidate();
            }
            CancelGrip => self.held = false,
            Invalidate => {
                self.invalidate();
                out.effect = Effect::Hide;
            }
            _ if !self.active => {}
            Escape if !self.choosing => out.effect = Effect::Close,
            Escape => self.invalidate(),
            Labels => {
                self.saved.labels = !self.saved.labels;
                out.edit = Edit::Update;
            }
            Visible => {
                self.saved.visible = !self.saved.visible;
                out.edit = Edit::Update;
            }
            Automatic => {
                self.invalidate();
                self.saved.automatic = index == 1;
                out.edit = Edit::Update;
                out.effect = Effect::Refresh;
            }
            _ if input.width <= 0 || input.height <= 0 => self.held = false,
            Lens if !self.choosing && input.contains(point) => {
                out.point = point;
                out.effect = Effect::Pin;
            }
            Select | Hold => self.focus(index, event == Hold, out),
            Pick if index != -1 => {
                self.held = false;
                if self.saved.visible
                    && input.contains(point)
                    && self.points.get(index as usize) == Some(&point)
                {
                    self.focus(index, true, out);
                }
            }
            Add | Pick => {
                self.held = false;
                if !input.contains(point) || !input.opaque {
                    out.effect = Effect::Blocked;
                    return;
                }
                self.saved.visible = true;
                self.saved.selected = self.points.len() as i64;
                self.points.push(point);
                out.point = point;
                out.edit = Edit::Insert;
                if event == Pick {
                    self.focus(self.saved.selected, true, out);
                }
            }
            Drag | Release if !self.held => {}
            Move | MoveHeld | Drag | Release | Nudge => {
                let Some(p) = self.points.get_mut(selected as usize) else {
                    return;
                };
                let next = if event == Nudge {
                    Pixel {
                        x: p.x.saturating_add(point.x),
                        y: p.y.saturating_add(point.y),
                    }
                } else {
                    point
                };
                if !input.contains(next) {
                    return;
                }
                if *p != next {
                    *p = next;
                    out.point = next;
                    out.edit = Edit::Move;
                    if matches!(event, Nudge | Move) {
                        self.revision = self.revision.wrapping_add(1);
                        self.held = false;
                        out.effect = Effect::Brief;
                    } else {
                        out.effect = Effect::Pin;
                    }
                }
                if event == Release {
                    self.focus(selected, false, out);
                }
            }
            Delete if self.points.get(selected as usize).is_some() => {
                self.held = false;
                self.points.remove(selected as usize);
                self.saved.selected = selected.min(self.points.len().saturating_sub(1) as i64);
                out.edit = Edit::Remove;
                out.effect = Effect::Hide;
            }
            ToggleRange if self.saved.automatic => {
                self.held = false;
                self.choosing = !self.choosing;
                self.preview = Rect::default();
                out.effect = Effect::Hide;
            }
            Full if self.saved.automatic => {
                self.invalidate();
                self.saved.region = Rect::default();
                out.edit = Edit::Update;
                out.effect = Effect::Refresh;
            }
            Range | CommitRange
                if self.choosing && input.contains(point) && input.contains(input.end) =>
            {
                let other = input.end;
                self.preview = Rect::new(
                    point.x.min(other.x) as f64,
                    point.y.min(other.y) as f64,
                    point.x.abs_diff(other.x) as f64 + 1.,
                    point.y.abs_diff(other.y) as f64 + 1.,
                );
                if event == CommitRange {
                    self.saved.region = self.preview;
                    self.invalidate();
                    out.edit = Edit::Update;
                    out.effect = Effect::Refresh;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(event: Event, x: i64, y: i64) -> Input {
        Input {
            event,
            point: Pixel { x, y },
            end: Pixel::default(),
            index: -1,
            width: 32,
            height: 16,
            opaque: true,
        }
    }

    #[test]
    fn keyboard_or_reselection_ends_drag_even_when_point_returns_to_origin() {
        let mut s = Sampler::default();
        s.apply(event(Event::Start, 0, 0));
        let picked = s.apply(event(Event::Pick, 7, 5));
        assert_eq!(picked.edit, Edit::Insert);
        assert!(picked.held);
        s.apply(event(Event::Nudge, -1, 0));
        s.apply(event(Event::Nudge, 1, 0));
        assert_eq!(s.apply(event(Event::Release, 21, 10)).edit, Edit::None);
        assert_eq!(s.points, [Pixel { x: 7, y: 5 }]);
        s.apply(Input {
            index: 0,
            ..event(Event::Pick, 7, 5)
        });
        let again = s.apply(Input {
            index: 0,
            ..event(Event::Select, 0, 0)
        });
        assert_ne!(again.revision, picked.revision);
        assert_eq!(again.edit, Edit::None);
        assert_eq!(s.apply(event(Event::Drag, 22, 2)).edit, Edit::None);
    }

    #[test]
    fn block_new_points_on_masks_but_allow_existing_point_to_cross_gaps() {
        let mut s = Sampler::default();
        s.apply(event(Event::Start, 0, 0));
        let invalid = Input {
            opaque: false,
            ..event(Event::Pick, 4, 8)
        };
        assert_eq!(s.apply(invalid).effect, Effect::Blocked);
        assert!(s.points.is_empty());
        s.apply(event(Event::Pick, 3, 8));
        let moved = s.apply(Input {
            event: Event::Drag,
            ..invalid
        });
        assert_eq!(moved.edit, Edit::Move);
        assert_eq!(moved.point, invalid.point);
        s.apply(event(Event::Invalidate, 0, 0));
        assert_eq!(s.apply(event(Event::Release, 7, 7)).edit, Edit::None);
    }

    #[test]
    fn inspector_handoff_cancels_only_the_uncommitted_area() {
        let mut s = Sampler::default();
        let first = s.apply(event(Event::Start, 0, 0));
        s.apply(Input {
            index: 1,
            ..event(Event::Automatic, 0, 0)
        });
        s.apply(event(Event::ToggleRange, 0, 0));
        let area = Input {
            end: Pixel { x: 5, y: 6 },
            ..event(Event::CommitRange, 9, 3)
        };
        let saved = s.apply(area);
        assert_eq!(saved.settings.region, Rect::new(5., 3., 5., 4.));
        s.apply(event(Event::ToggleRange, 0, 0));
        s.apply(event(Event::Range, 3, 2));
        s.apply(event(Event::Stop, 0, 0));
        let next = s.apply(event(Event::Start, 0, 0));
        assert_ne!(first.generation, next.generation);
        assert!(!next.choosing);
        assert_eq!(next.preview, Rect::default());
        assert_eq!(
            s.apply(event(Event::CommitRange, 7, 3)).settings.region,
            saved.settings.region
        );
    }
}
