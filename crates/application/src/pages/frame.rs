//! A frame is immutable and owns the bytes used by lazy action lookups. For
//! display, GPUI reads the cards directly without decoding native records.
use super::{Card, Frame, Id};
use std::sync::Arc;

impl Frame {
    pub(super) fn new(
        cards: Vec<Arc<Card>>,
        candidates: Arc<Vec<Id>>,
        start: usize,
        end: usize,
    ) -> Self {
        let positions = cards.iter().enumerate().map(|(i, c)| (c.key, i)).collect();
        Self {
            cards,
            positions,
            matches: Default::default(),
            candidates,
            start,
            end,
        }
    }

    pub(super) fn step(&self, current: &Id, backwards: bool) -> Step {
        let Some(&start) = self.positions.get(current) else {
            return Step::Unchanged;
        };
        if !self.cards[start].picture {
            return Step::Unchanged;
        }
        let count = self.cards.len();
        let mut pos = start;
        for _ in 0..count {
            if (backwards && pos == 0) || (!backwards && pos + 1 == count) {
                // Off-page candidates can be filtered or unavailable. The
                // reader, not this preview, decides when actual wrap occurs.
                if self.start > 0 || self.end < self.candidates.len() {
                    return Step::Seek;
                }
                pos = if backwards { count - 1 } else { 0 };
            } else if backwards {
                pos -= 1;
            } else {
                pos += 1;
            }
            if pos == start {
                return Step::Unchanged;
            }
            let card = &self.cards[pos];
            if card.picture {
                return Step::Show(card.key);
            }
        }
        Step::Unchanged
    }
}

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Step {
    Unchanged,
    Show(Id),
    Seek,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::Title;
    #[test]
    fn preview_skips_text_and_does_not_wrap_across_unread_records() {
        let ids = Arc::new(vec![[1; 16], [2; 16], [3; 16]]);
        let cards = ids
            .iter()
            .map(|&key| {
                Arc::new(Card {
                    key,
                    id: uuid::Uuid::from_bytes(key).to_string(),
                    kind: "clipboard".into(),
                    title: Title::Image,
                    subtitle: String::new(),
                    favorite: false,
                    version: 1,
                    picture: key[0] != 2,
                    files: false,
                    offline: false,
                    video: false,
                    day: String::new(),
                    time: String::new(),
                    thumbnail: None,
                    payload: Default::default(),
                })
            })
            .collect();
        let frame = Frame::new(cards, ids, 0, 3);
        assert_eq!(frame.step(&[1; 16], false), Step::Show([3; 16]));
        assert_eq!(frame.step(&[1; 16], true), Step::Show([3; 16]));
        assert_eq!(frame.step(&[2; 16], false), Step::Unchanged);
        assert_eq!(frame.step(&[4; 16], false), Step::Unchanged);
        let frame = Frame::new(frame.cards[..2].to_vec(), frame.candidates.clone(), 0, 2);
        assert_eq!(frame.step(&[1; 16], false), Step::Seek);
        assert_eq!(frame.step(&[1; 16], true), Step::Seek);
    }
}
