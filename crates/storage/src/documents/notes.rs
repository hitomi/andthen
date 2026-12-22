//! Note edits are guarded by the exact body that was used to resolve a
//! draft. Identity, ranking, tags, attachments and event history survive.
use super::Catalog;
use crate::{
    catalog,
    sqlite::{Result, Value::*},
};

impl Catalog<'_> {
    pub fn note_body(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let mut body = None;
        self.0.query(
            c"SELECT body FROM records WHERE id=? AND kind='note'",
            &[Text(id)],
            |row| {
                body = Some(row.bytes(0)?.to_vec());
                Ok(())
            },
        )?;
        Ok(body)
    }

    pub fn replace_note(&self, id: &str, before: &[u8], text: &str) -> Result<bool> {
        let db = self.0;
        db.transaction(|| {
            let (after, version) = patch(before, text)?;
            db.run(
                c"UPDATE records SET body=? WHERE id=? AND kind='note' AND body=?",
                &[Blob(&after), Text(id), Blob(before)],
            )?;
            if db.changes() != 1 {
                return Ok(false);
            }
            crate::content::edit_note(db, id, version, text)?;
            self.finish_record(id, &after)?;
            let row = db.scalar(c"SELECT rowid FROM records WHERE id=?", &[Text(id)])?;
            catalog::index_body(db, row, &after)?;
            Ok(true)
        })
    }
}

use crate::{INVALID_ARGUMENT as INVALID, content::title};

// Patch only the version, title and text. Avoid re-encoding extension fields
// and floating point timestamps that belong to other writers.
fn patch(before: &[u8], text: &str) -> Result<(Vec<u8>, i64)> {
    let map: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
        serde_json::from_slice(before).map_err(|_| INVALID)?;
    let field = |key: &str| map.get(key).map(|v| v.get()).ok_or(INVALID);
    let version = field("version")?;
    let next = version
        .parse::<i64>()
        .ok()
        .filter(|v| *v > 0)
        .and_then(|v| v.checked_add(1))
        .ok_or(INVALID)?;
    let mut fields = [
        (field("text")?, Some(text)),
        (field("title")?, Some(title(text))),
        (version, None),
    ];
    fields.sort_by_key(|(field, _)| field.as_ptr());
    let mut result = Vec::new();
    let mut position = 0;
    for (source, value) in fields {
        let start = (source.as_ptr() as usize)
            .checked_sub(before.as_ptr() as usize)
            .ok_or(INVALID)?;
        result.extend_from_slice(before.get(position..start).ok_or(INVALID)?);
        match value {
            Some(text) => serde_json::to_writer(&mut result, text),
            None => serde_json::to_writer(&mut result, &next),
        }
        .map_err(|_| INVALID)?;
        position = start + source.len();
    }
    result.extend_from_slice(before.get(position..).ok_or(INVALID)?);
    Ok((result, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_limit_preserves_graphemes_and_only_note_fields_change() {
        let text = format!("{}👨‍👩‍👦ignored", "片".repeat(47));
        assert_eq!(title(&text), format!("{}👨‍👩‍👦", "片".repeat(47)));
        let before =
            br#"{"id":"uid", "kind":"note","version":9,"title":"","extra":0.1234567890123456789,"text":"x"}"#;
        assert_eq!(patch(before, "a\nb").unwrap().0, br#"{"id":"uid", "kind":"note","version":10,"title":"a","extra":0.1234567890123456789,"text":"a\nb"}"#);
    }
}
