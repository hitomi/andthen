//! A transient draw plan for the active gesture. It never enters history.
use super::*;

#[derive(Default)]
pub(super) struct Plan {
    pub(super) image: Option<Frozen>,
    pub(super) tile: Rect,
    outline: Rect,
    start: Point,
    end: Point,
    pub(super) opacity: f64,
    selected: bool,
    handles: bool,
}

pub(super) fn dirty(r: Rect, width: f64, frame: Rect) -> Option<Rect> {
    let margin = (width * 6.).max(2.);
    let x = (r.x - margin).floor();
    let y = (r.y - margin).floor();
    Rect::new(
        x,
        y,
        (r.right() + margin).ceil() - x,
        (r.top() + margin).ceil() - y,
    )
    .intersection(frame)
}

pub(super) fn plan(art: &Artwork, frame: Rect) -> Option<Plan> {
    let mut output = Plan {
        opacity: 1.,
        ..Default::default()
    };
    // Most frames only display the cached base. Avoid building any layer
    // projection until a selection or drag actually needs one.
    {
        let c = art.read();
        let crop = c.page().crop();
        if (frame.width, frame.height) != (crop.width, crop.height) {
            return None;
        }
        if c.draft.is_none() && c.selected.is_none() {
            if let Some(hint) = &c.number_hint {
                let extent = hint.number_bounds();
                if let Some(tile) = dirty(extent, hint.shape.style.width, frame) {
                    let page = Page {
                        sheet: c.page().sheet,
                        marks: vec![Arc::new(hint.clone())],
                        ..Default::default()
                    };
                    output.tile = tile;
                    output.opacity = 0.75;
                    output.image = Some(Frozen::new(&page, &[], frame)?);
                }
            }
            return Some(output);
        }
    }

    let metrics = art.metrics()?;
    let (revision, drag) = {
        let c = art.read();
        (
            c.pages.revision(),
            c.draft
                .as_ref()
                .and_then(|d| d.index.map(|i| (i, d.preview.clone()))),
        )
    };
    // A moved label needs its new glyph bounds. Native layout cannot be
    // called while the canvas is borrowed. Recheck before projecting it.
    let measured = drag.as_ref().map(|(_, m)| art.measure(m));
    let c = art.read();
    if revision != c.pages.revision() {
        return None;
    }
    let selected = if let Some((index, mark)) = &drag {
        let d = c.draft.as_ref()?;
        if d.index != Some(*index) || d.preview.shape != mark.shape || d.preview.token != mark.token
        {
            return None;
        }
        Some((mark, measured?))
    } else if let Some(index) = c.selected {
        Some((c.page().marks.get(index)?.as_ref(), *metrics.get(index)?))
    } else {
        None
    };
    if let Some((mark, bounds)) = selected {
        output.selected = true;
        output.outline = bounds.content;
        output.handles = !matches!(mark.shape.tool, TEXT | NUMBER | PEN);
        output.start = mark.shape.start;
        output.end = mark.shape.end;
    }
    if c.draft.is_some() {
        let (frozen, tile) = preview(&c, &metrics, measured.unwrap_or_default(), frame)?;
        output.image = Some(frozen);
        output.tile = tile;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markup::paint::tests::{doc, mark};

    #[test]
    fn selection_and_transient_hint_never_enter_the_exported_layers() {
        let item = mark(LINE, (6., 14.), (66., 39.));
        let mut canvas = Canvas::new(doc(vec![item]));
        let frame = canvas.page().full();
        canvas.selected = Some(0);
        let art = Artwork::testing(canvas);
        let selection = plan(&art, frame).unwrap();
        assert!(selection.selected && selection.handles);
        assert_eq!(selection.outline, Rect::new(6., 14., 60., 25.));
        assert!(selection.image.is_none());
        art.change().selected = None;
        let mut number = (*mark(NUMBER, (4., 8.), (4., 8.))).clone();
        number.text = "8".into();
        art.change().number_hint = Some(number);
        let hint = plan(&art, frame).unwrap();
        assert!(!hint.selected && hint.image.is_some());
        assert!(frame.encloses(hint.tile) && hint.tile.width > 0.);
        assert_eq!(art.read().page().marks.len(), 1);
        assert_eq!(art.edit_state(), (0, false));
    }
}
