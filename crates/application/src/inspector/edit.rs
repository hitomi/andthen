//! Resolve against the authoritative record within the writer transaction.
//! The draft survives errors and only the committed revision can be released.
use andthen_core::browse::drafts::DraftBook;
use andthen_storage::live::Live;
use serde::Deserialize;
use serde_json::value::RawValue;
use uuid::Uuid;

const MISSING: i32 = -1;
const INVALID: i32 = -2;
const CONFLICT: i32 = -3;
const NO_DRAFT: i32 = -4;

#[derive(Deserialize)]
struct Metadata<'a> {
    id: Uuid,
    kind: String,
    #[serde(borrow)]
    tags: &'a RawValue,
    #[serde(borrow)]
    comment: &'a RawValue,
}

fn patch_fields(before: &[u8], mut fields: Vec<(&str, Vec<u8>)>) -> Result<Vec<u8>, i32> {
    fields.sort_by_key(|(field, _)| field.as_ptr());
    let mut after = Vec::with_capacity(before.len());
    let mut pos = 0;
    for (field, value) in fields {
        let offset = (field.as_ptr() as usize)
            .checked_sub(before.as_ptr() as usize)
            .ok_or(INVALID)?;
        after.extend_from_slice(before.get(pos..offset).ok_or(INVALID)?);
        after.extend_from_slice(&value);
        pos = offset + field.len();
    }
    after.extend_from_slice(before.get(pos..).ok_or(INVALID)?);
    Ok(after)
}

pub fn append_tags(live: &Live, id: Uuid, tags: Vec<String>) -> Result<(), i32> {
    use unicode_normalization::UnicodeNormalization;
    let key = id.to_string().to_ascii_uppercase();
    live.publish_record(false, |repo| {
        let found = repo.catalog().edit_inspector(&key, |before| {
            let row: Metadata = serde_json::from_slice(before).map_err(|_| INVALID)?;
            if row.id != id || row.kind == "recording" {
                return Err(INVALID);
            }
            let mut current: Vec<String> =
                serde_json::from_str(row.tags.get()).map_err(|_| INVALID)?;
            let mut seen = current
                .iter()
                .map(|s| s.nfc().collect::<String>())
                .collect::<std::collections::HashSet<_>>();
            current.extend(
                tags.into_iter()
                    .filter(|s| seen.insert(s.nfc().collect::<String>())),
            );
            patch_fields(
                before,
                vec![(
                    row.tags.get(),
                    serde_json::to_vec(&current).map_err(|_| INVALID)?,
                )],
            )
        })?;
        found.then_some(()).ok_or(MISSING)
    })
}

pub(crate) fn save(live: &Live, book: &DraftBook, id: Uuid) -> Result<(), i32> {
    let mut revision = 0;
    let key = id.to_string().to_ascii_uppercase();
    live.publish_record(false, |repository| {
        let found = repository.catalog().edit_inspector(&key, |before| {
            let row: Metadata = serde_json::from_slice(before).map_err(|_| INVALID)?;
            if row.id != id || row.kind == "recording" {
                return Err(INVALID);
            }
            let comment: String = serde_json::from_str(row.comment.get()).map_err(|_| INVALID)?;
            let tags = serde_json::from_str(row.tags.get()).map_err(|_| INVALID)?;
            let (token, changes) = book
                .reconcile_inspector(id, &comment, tags)
                .ok_or(NO_DRAFT)?;
            if changes.conflict {
                return Err(CONFLICT);
            }
            revision = token;
            let mut fields = Vec::with_capacity(2);
            if let Some(tags) = changes.tags {
                fields.push((
                    row.tags.get(),
                    serde_json::to_vec(&tags).map_err(|_| INVALID)?,
                ));
            }
            if let Some(text) = changes.comment {
                fields.push((
                    row.comment.get(),
                    serde_json::to_vec(&text).map_err(|_| INVALID)?,
                ));
            }
            // Never decode/re-encode unrelated timestamps or image fields.
            patch_fields(before, fields)
        })?;
        found.then_some(()).ok_or(MISSING)
    })?;
    book.inspector_committed(id, revision);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comment_save_reindexes_in_place_and_a_conflict_preserves_the_draft() {
        let id = Uuid::new_v4();
        let key = id.to_string().to_ascii_uppercase();
        let root = std::env::temp_dir().join(format!("AndThen-inspector-{id}"));
        let live = Live::open(&root, false, 1 << 20).unwrap();
        live.write(|db| db.create_note(&key, 11., "正文")).unwrap();
        let book = DraftBook::default();
        let stale = DraftBook::default();
        let edit = |book: &DraftBook, text| {
            use andthen_core::browse::drafts::InspectorField;
            assert!(book.edit_inspector(id, InspectorField::Comment, "", "", text));
        };
        edit(&book, "特殊备注");
        edit(&stale, "保留我的草稿");
        save(&live, &book, id).unwrap();
        assert!(book.inspector(id).is_none());
        assert_eq!(save(&live, &stale, id), Err(CONFLICT));
        assert_eq!(
            stale.inspector(id).unwrap().1.as_deref(),
            Some("保留我的草稿")
        );
        assert_eq!(live.revision(), 1);
        live.read(|db, _| {
            let mut hits = 0;
            db.matching_ids("特殊备注", None, true, false, |record| {
                assert_eq!(record, key);
                hits += 1;
                Ok(())
            })?;
            assert_eq!(hits, 1);
            Ok(())
        })
        .unwrap();
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
    }
}
