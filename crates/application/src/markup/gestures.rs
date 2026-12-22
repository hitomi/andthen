use super::*;
use andthen_core::graphics::markup::Press;

pub(super) struct Drag {
    control: Gesture,
    original: Mark,
    pub index: Option<usize>,
    pub preview: Mark,
}

#[derive(Default, Clone, Copy)]
pub struct Input {
    pub point: Point,
    pub style: Ink,
    pub scale: f64,
    pub time: f64,
    pub steps: i64,
    pub clicks: usize,
    pub tool: u8,
    pub shift: bool,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum Effect {
    #[default]
    Ignored,
    Pass,
    Redraw,
    Text,
    MissingWatermark,
    Preview,
    Append,
    Wheel,
    NumberPreview,
    InvalidNumber,
    Stale,
}

impl Canvas {
    fn hit(&self, input: Input, metrics: &[Metrics], text_only: bool) -> Option<usize> {
        // The masks paint in two separate passes over other annotations. A
        // hidden label must never open its editor through a redaction.
        let marks = &self.page().marks;
        for solid in [true, false] {
            if let Some(i) = marks.iter().rposition(|m| {
                if !(if solid {
                    m.shape.tool == MASK
                } else {
                    matches!(m.shape.tool, MOSAIC | BLUR)
                }) {
                    return false;
                }
                let r = m.stroke().bounds(&m.path);
                let p = input.point;
                p.x >= r.x.floor()
                    && p.x < r.right().ceil()
                    && p.y >= r.y.floor()
                    && p.y < r.top().ceil()
            }) {
                return (!text_only).then_some(i);
            }
        }
        marks.iter().zip(metrics).rposition(|(m, size)| {
            (!text_only || matches!(m.shape.tool, TEXT | NUMBER))
                && m.stroke().hit(
                    &m.path,
                    size.content,
                    size.measurement,
                    input.point,
                    input.scale,
                )
        })
    }

    pub(super) fn press(&mut self, i: Input, metrics: &[Metrics]) -> Effect {
        self.draft = None;
        self.pages.end_style();
        self.pages.end_wheel();
        let text = if i.clicks >= 2 || i.tool == TEXT {
            self.hit(i, metrics, true)
        } else {
            None
        };
        let current = self
            .selected
            .and_then(|k| self.page().marks.get(k))
            .map_or_else(Stroke::default, |m| m.stroke());
        let state = andthen_stroke_press(
            i.tool,
            i.clicks,
            text.is_some(),
            current,
            i.point,
            i.scale,
            self.next,
        );
        let mut index = None;
        let mark = match state.action {
            Press::Pass => return Effect::Pass,
            Press::Edit => {
                let Some(k) = text else { return Effect::Pass };
                self.edit = Some((text, (*self.page().marks[k]).clone()));
                return Effect::Text;
            }
            Press::Select | Press::Start | Press::End => {
                index = if state.action == Press::Select {
                    self.hit(i, metrics, false)
                } else {
                    self.selected
                };
                self.selected = index;
                let Some(k) = index else { return Effect::Pass };
                (*self.page().marks[k]).clone()
            }
            _ => {
                let mut mark = Mark::new(i.tool, i.point, i.style);
                match state.action {
                    Press::Text => {
                        self.edit = Some((None, mark));
                        return Effect::Text;
                    }
                    Press::Number => {
                        mark.text = self.next.to_string().into();
                        self.next = state.next_number;
                        self.write(None, mark, 0, 0.);
                        return Effect::Redraw;
                    }
                    Press::Watermark => {
                        if self.watermark.is_none() {
                            return Effect::MissingWatermark;
                        }
                        mark.watermark.clone_from(&self.watermark);
                    }
                    Press::Ink => Arc::make_mut(&mut mark.path).push(i.point),
                    _ => {}
                }
                mark
            }
        };
        self.draft = Some(Drag {
            control: state,
            index,
            preview: mark.clone(),
            original: mark,
        });
        Effect::Preview
    }

    pub(super) fn drag(&mut self, i: Input, finish: bool) -> Effect {
        let Some(d) = self.draft.as_mut() else {
            return Effect::Ignored;
        };
        let motion = d.control.drag(d.original.stroke(), i.point, i.shift);
        if motion.append {
            d.preview.shape.end = i.point;
            Arc::make_mut(&mut d.preview.path).push(i.point);
        } else if !motion.ignore {
            d.preview = if motion.translate {
                d.original.transformed(1., motion.delta)
            } else {
                d.original.clone()
            };
            d.preview.shape.start = motion.start;
            d.preview.shape.end = motion.end;
            if motion.reset_mask {
                d.preview.shape.has_origin = false;
            }
        }
        if !finish {
            return if motion.ignore {
                Effect::Ignored
            } else if motion.append {
                Effect::Append
            } else {
                Effect::Preview
            };
        }
        let Some(d) = self.draft.take() else {
            return Effect::Ignored;
        };
        let stroke = d.preview.stroke();
        let bounds = stroke.bounds(&d.preview.path);
        if andthen_stroke_commit(
            stroke,
            bounds.width <= 0. || bounds.height <= 0.,
            d.index.is_some(),
        ) {
            self.write(d.index, d.preview, 0, 0.);
        }
        Effect::Redraw
    }

    pub(super) fn finish_text(&mut self, input: Input, text: &str) -> Effect {
        let Some((index, mut mark)) = self.edit.take() else {
            return Effect::Stale;
        };
        if let Some(k) = index
            && self
                .page()
                .marks
                .get(k)
                .is_none_or(|old| old.token != mark.token)
        {
            return Effect::Stale;
        }
        let normalized;
        let text = if mark.shape.tool == NUMBER {
            let Some(n) = label::number(text) else {
                self.edit = Some((index, mark));
                return Effect::InvalidNumber;
            };
            self.next = (n + 1).min(99999);
            normalized = n.to_string();
            normalized.as_str()
        } else {
            text
        };
        if !text.trim().is_empty() {
            mark.text = text.into();
            mark.shape.style = input.style;
            if index.is_none() && mark.shape.tool == TEXT {
                mark.shape.start = input.point;
                mark.shape.end = input.point;
            }
            self.write(index, mark, 0, 0.);
        }
        Effect::Redraw
    }

    pub(super) fn wheel(&mut self, i: Input, metrics: &[Metrics]) -> (Effect, f64) {
        let target = if i.tool == NUMBER {
            self.hit(i, metrics, false)
                .filter(|k| self.page().marks[*k].shape.tool == NUMBER)
                .or(self.selected)
        } else {
            self.selected
        };
        let mark = target.and_then(|index| self.pages.layers().marks.get(index));
        let active = mark.map_or(i.tool, |m| m.shape.tool);
        let field = andthen_stroke_wheel(active);
        let mut style = mark.map_or(i.style, |m| m.shape.style);
        let slot = match field {
            1 => &mut style.width,
            2 => &mut style.font,
            3 | 4 => &mut style.strength,
            _ => return (Effect::Ignored, 0.),
        };
        let value = andthen_stroke_adjust(field, *slot, i.steps);
        *slot = value;
        match field {
            1 => self.tools.ink.width = value,
            2 => self.tools.ink.font = value,
            _ => self.tools.ink.strength = value,
        }
        if let (Some(k), Some(mark)) = (target, mark) {
            let mut next = (**mark).clone();
            next.shape.style = style;
            self.write(Some(k), next, 1 << 63 | k as u64, i.time);
        } else {
            self.pages.end_wheel();
            if active == NUMBER {
                let mut hint = Mark::new(NUMBER, i.point, style);
                hint.text = self.next.to_string().into();
                self.number_hint = Some(hint);
                return (Effect::NumberPreview, value);
            }
        }
        (Effect::Wheel, value)
    }
}
