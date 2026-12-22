//! Probe original availability without letting the platform read the catalog.
use andthen_storage::{live::Live, media::overview::Availability};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

const INVALID: i32 = -2;
type Result<T> = std::result::Result<T, i32>;

// A single preview may need the composite, source and several attachments.
// Query each distinct volume just once. Probe external paths after releasing
// the catalog to avoid blocking unrelated writes while a drive is asleep.
pub(crate) fn volumes(store: &Live, digests: &[&str], missing: bool) -> Result<Option<Vec<i64>>> {
    if !missing {
        let [digest] = digests else {
            return Err(INVALID);
        };
        return store.read(|db, _| db.volume_numbers(digest).map(Some));
    }
    let (copies, probes) = store.read(|db, reserved| {
        let mut probes = HashMap::new();
        let mut copies = Vec::with_capacity(digests.len());
        for digest in digests {
            let locations = db.volume_locations(digest)?;
            for id in &locations {
                if probes.contains_key(id) {
                    continue;
                }
                let key = Uuid::parse_str(id).map_err(|_| INVALID)?;
                probes.insert(
                    id.clone(),
                    db.volume_probe(id, reserved.contains(key.as_bytes()))?,
                );
            }
            copies.push(locations);
        }
        Ok((copies, probes))
    })?;
    let mut checked = HashMap::new();
    let mut absent: Option<BTreeSet<i64>> = None;
    'original: for ids in &copies {
        let mut numbers = Vec::new();
        for id in ids {
            let &(number, available) = &*checked.entry(id).or_insert_with(|| probes[id].inspect());
            if available == Availability::Online {
                continue 'original;
            }
            numbers.push(number);
        }
        absent.get_or_insert_default().extend(numbers);
    }
    Ok(absent.map(|values| values.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{images::publication::Render, library::new_record_id};

    #[test]
    fn stale_composite_never_exports_even_when_its_bytes_are_readable() {
        let root = std::env::temp_dir().join(new_record_id());
        let live = Live::open(&root, false, 4 << 30).unwrap();
        let id = new_record_id();
        let render = Render::import(
            id.clone(),
            "截图".into(),
            "4×3".into(),
            b"full image",
            b"preview",
        );
        let published = render.publish(&live).unwrap();
        let digest = published.record.digest.as_str();
        let mut baseline = published.baseline;
        baseline.verify(&live, &id, None).unwrap();
        assert!(baseline.verify(&live, &id, Some(b"new markup")).is_err());
        baseline.version += 1;
        assert!(baseline.verify(&live, &id, None).is_err());
        let bytes = live
            .read(|db, reserved| db.original_for_paste(live.root(), digest, reserved))
            .unwrap();
        assert_eq!(bytes.as_deref(), Some(&b"full image"[..]));
        assert_eq!(volumes(&live, &[digest], false).unwrap(), Some(vec![1]));
        assert_eq!(volumes(&live, &[digest, digest], true).unwrap(), None);
        assert_eq!(
            volumes(&live, &[digest, &"0".repeat(64)], true).unwrap(),
            Some(vec![])
        );
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
    }
}
