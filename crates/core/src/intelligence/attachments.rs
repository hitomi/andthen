//! Map each attachment in wire order to the first copy of its frozen bytes.
//! A draft edit has no reusable source, even if it still carries an old ID.
use std::collections::HashMap;

pub fn plan<'a>(
    sources: impl IntoIterator<Item = Option<&'a str>>,
    history: usize,
) -> Option<Vec<usize>> {
    let mut originals = HashMap::new();
    let mut order = Vec::new();
    let mut edits = 0;
    for (index, source) in sources.into_iter().enumerate() {
        let next = originals.len() + edits;
        order.push(match source {
            Some(id) => *originals.entry(id).or_insert(next),
            None if index < history => return None,
            None => {
                edits += 1;
                next
            }
        });
    }
    (history <= order.len()).then_some(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_snapshots_are_shared_but_edits_are_isolated() {
        let rows = [Some("A"), Some("A"), None, Some("A"), None, Some("B")];
        assert_eq!(plan(rows, 2).unwrap(), [0, 0, 1, 0, 2, 3]);
        assert!(plan(rows, 3).is_none());
        assert!(plan([Some("A")], 2).is_none());
    }
}
