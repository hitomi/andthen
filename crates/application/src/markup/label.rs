//! A single lease binds an inline editor to the exact layer and document.
//! The platform never sees the draft and cannot commit another editor's text.
use super::*;

pub struct Label {
    art: Artwork,
    revision: u64,
    source: u64,
    pub pixels: Point,
    pub anchor: Point,
    pub existing: bool,
    pub number: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Resolution {
    Closed,
    InvalidNumber,
    Stale,
}

impl Label {
    pub fn open(art: &Artwork) -> Option<(Self, Arc<str>)> {
        let mut c = art.change();
        let (index, mark) = c.edit.as_ref()?;
        let crop = c.page().crop();
        let lease = Self {
            art: art.clone(),
            revision: c.pages.revision(),
            source: mark.token,
            pixels: Point::new(crop.width, crop.height),
            anchor: mark.shape.start,
            existing: index.is_some(),
            number: mark.shape.tool == NUMBER,
        };
        let text = mark.text.clone();
        c.apply(Action::Editing, Default::default(), &[], &[]);
        Some((lease, text))
    }
    pub fn fitted_anchor(&self, measured: Point) -> Point {
        Point::new(
            self.anchor.x.min(self.pixels.x - measured.x).max(0.),
            self.anchor.y.max(measured.y).min(self.pixels.y),
        )
    }
    pub fn belongs_to(&self, art: &Artwork) -> bool {
        self.art.same(art)
    }
    pub fn ink(&self) -> Ink {
        self.art.read().ink()
    }
    pub fn resolve(&self, submit: Option<(&str, Point)>) -> Resolution {
        use gestures::{Effect, Input};
        let mut c = self.art.change();
        if c.edit.as_ref().is_none_or(|(_, m)| m.token != self.source) {
            return Resolution::Stale;
        }
        let changed = c.pages.revision() != self.revision;
        let Some((text, point)) = submit.filter(|_| !changed) else {
            c.apply(Action::CancelText, Input::default(), &[], &[]);
            return if changed {
                Resolution::Stale
            } else {
                Resolution::Closed
            };
        };
        let input = Input {
            point,
            style: c.ink(),
            ..Default::default()
        };
        match c.apply(Action::CommitText, input, &[], text.as_bytes()).0 {
            Effect::InvalidNumber => Resolution::InvalidNumber,
            Effect::Stale => Resolution::Stale,
            _ => {
                if c.pages.revision() != self.revision {
                    c.changed();
                }
                Resolution::Closed
            }
        }
    }
}

/// Accept digits produced by Chinese/Japanese IMEs without accepting
/// punctuation, signs, scientific notation or arbitrary Unicode numerals.
pub(super) fn number(text: &str) -> Option<u32> {
    let digits = text.trim();
    if digits.is_empty() {
        return None;
    }
    digits.chars().try_fold(0_u32, |value, c| {
        let digit = match c {
            '0'..='9' => c as u32 - '0' as u32,
            '０'..='９' => c as u32 - '０' as u32,
            _ => return None,
        };
        let n = value * 10 + digit;
        (n <= 99999).then_some(n)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn begin(tool: u8) -> (Artwork, Label) {
        let mut c = Canvas::test_canvas(tool);
        c.edit = Some((None, Mark::new(tool, Point::new(3., 4.), c.ink())));
        let art = Artwork::testing(c);
        let (lease, _) = Label::open(&art).unwrap();
        (art, lease)
    }
    #[test]
    fn invalid_number_keeps_composition_and_fullwidth_digits_commit_once() {
        let (art, label) = begin(NUMBER);
        for text in ["+5", "100000", "４二", ""] {
            assert_eq!(
                label.resolve(Some((text, label.anchor))),
                Resolution::InvalidNumber
            );
            assert_eq!(art.edit_state(), (0, true));
        }
        assert_eq!(
            label.resolve(Some(("　０３5　", label.anchor))),
            Resolution::Closed
        );
        assert_eq!(art.edit_state(), (1, false));
        assert_eq!(&*art.read().page().marks[0].text, "35");
        assert_eq!(art.read().next, 36);
        assert_eq!(label.resolve(Some(("9", label.anchor))), Resolution::Stale);
        assert_eq!(art.edit_state(), (1, false));
    }
    #[test]
    fn late_commit_cannot_overwrite_a_newer_revision() {
        let (art, label) = begin(TEXT);
        let page = art.read().page().clone();
        art.change().pages.replace(page, 0, 0.);
        assert_eq!(
            label.resolve(Some(("旧输入", label.anchor))),
            Resolution::Stale
        );
        assert_eq!(art.edit_state(), (1, false));
        assert!(art.read().page().marks.is_empty());
    }
    #[test]
    fn multiline_preserves_whitespace_and_the_final_fitted_anchor() {
        let (art, label) = begin(TEXT);
        let point = Point::new(12., 99.);
        let text = " 中文\n第二行 ";
        assert_eq!(label.resolve(Some((text, point))), Resolution::Closed);
        let c = art.read();
        assert_eq!(c.page().marks[0].shape.start, point);
        assert_eq!(&*c.page().marks[0].text, text);
    }
}
