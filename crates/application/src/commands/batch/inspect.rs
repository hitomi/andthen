//! Validate the exact composite the user selected. A second record sharing
//! the digest must not make an edited or deleted source valid again.
use crate::pages::catalog::{Adapter, KINDS, PageVolume};
use andthen_storage::documents::BrowseRecord;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Deserialize)]
struct Version {
    id: Uuid,
    kind: String,
    #[serde(rename = "imageID")]
    image: Option<String>,
    version: i64,
    markup: Option<serde::de::IgnoredAny>,
}

struct Image<'a> {
    id: Uuid,
    kind: &'static str,
    version: i64,
    digest: &'a str,
    markup: Option<&'a [u8]>,
}

#[derive(Serialize, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Issue {
    Deleted,
    Changed,
    Damaged,
    Offline { volumes: BTreeSet<i64> },
}

impl Image<'_> {
    fn check(&self, record: &BrowseRecord<'_>) -> Option<Issue> {
        let Ok(current) = serde_json::from_slice::<Version>(record.body) else {
            return Some(Issue::Damaged);
        };
        (current.id != self.id
            || current.kind != self.kind
            || current.version != self.version
            || current.image.as_deref() != Some(self.digest)
            || current.markup.is_some()
            || record.markup != self.markup)
            .then_some(Issue::Changed)
    }
}

#[derive(Serialize)]
struct Review {
    id: Uuid,
    issue: Option<Issue>,
}

fn availability(
    ids: Vec<[u8; 16]>,
    mut inspect: impl FnMut([u8; 16]) -> Option<(i64, bool)>,
) -> Option<Option<Issue>> {
    let mut volumes = BTreeSet::new();
    for id in ids {
        let (number, online) = inspect(id)?;
        if online {
            return Some(None);
        }
        volumes.insert(number);
    }
    Some(Some(Issue::Offline { volumes }))
}

fn review(port: &Adapter, images: &[Image<'_>]) -> Option<Vec<Review>> {
    let mut volumes = HashMap::<_, PageVolume>::new();
    let mut rows = Vec::with_capacity(images.len());
    // Lock only a bounded group of records. Never retain SQLite pointers
    // beyond a callback or probe an external disk inside the writer lease.
    for group in images.chunks(32) {
        if port.cancelled() {
            return None;
        }
        let start = rows.len();
        let ids = group
            .iter()
            .map(|v| v.id.to_string().to_ascii_uppercase())
            .collect::<Vec<_>>();
        rows.extend(group.iter().map(|v| Review {
            id: v.id,
            issue: Some(Issue::Deleted),
        }));
        if !port.catalog(|db| {
            db.browse(&ids, false, |offset, record| {
                let image = group.get(offset).ok_or(-2)?;
                rows[start + offset].issue = image.check(&record);
                Ok(())
            })
        }) {
            return None;
        }
        let pending = rows[start..]
            .iter_mut()
            .zip(group)
            .filter(|(row, _)| row.issue.is_none())
            .collect::<Vec<_>>();
        let digests = pending
            .iter()
            .map(|(_, v)| v.digest.to_owned())
            .collect::<Vec<_>>();
        if pending.is_empty() {
            continue;
        }
        let locations = port.locations(&digests, &mut volumes)?;
        if locations.len() != pending.len() {
            return None;
        }
        for ((row, _), ids) in pending.into_iter().zip(locations) {
            row.issue = availability(ids, |id| {
                if port.cancelled() {
                    return None;
                }
                let volume = volumes.get_mut(&id)?.inspect()?;
                Some((volume.number, volume.online))
            })?;
        }
    }
    Some(rows)
}

pub(super) fn check(
    port: &Adapter,
    cards: &[&crate::pages::Card],
    en: bool,
) -> Option<HashMap<String, String>> {
    let input = cards
        .iter()
        .map(|c| {
            Some(Image {
                id: Uuid::from_bytes(c.key),
                kind: KINDS.iter().find(|kind| **kind == c.kind)?,
                version: c.version,
                digest: c.payload.image.as_deref().filter(|s| !s.is_empty())?,
                markup: c.payload.markup.as_deref(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let mut issues = HashMap::new();
    for row in review(port, &input)? {
        let label = |cn: &str, us: &str| if en { us.to_owned() } else { cn.to_owned() };
        let message = match row.issue {
            None => continue,
            Some(Issue::Deleted) => label("记录已删除", "Record deleted"),
            Some(Issue::Changed) => label(
                "图片已修改，请重新选择后再处理。",
                "Image changed. Select it again.",
            ),
            Some(Issue::Damaged) => label("无法读取记录。", "Unreadable record."),
            Some(Issue::Offline { volumes }) if volumes.is_empty() => {
                label("原图缺失", "Original missing")
            }
            Some(Issue::Offline { volumes }) => {
                label("原图离线，请接回卷 ", "Reconnect volume ")
                    + &volumes
                        .into_iter()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
            }
        };
        issues.insert(row.id.to_string().to_ascii_uppercase(), message);
    }
    Some(issues)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_changes_cannot_reuse_a_shared_original() {
        let id = Uuid::new_v4();
        let body = serde_json::to_vec(
            &serde_json::json!({"id":id,"version":2,"kind":"capture","imageID":"same"}),
        )
        .unwrap();
        let mut item = Image {
            id,
            kind: "capture",
            version: 2,
            digest: "same",
            markup: Some(b"mask"),
        };
        let record = BrowseRecord {
            body: &body,
            markup: Some(b"mask"),
            metadata: None,
            thumbnail: None,
            used: 0.,
            pinned: None,
        };
        assert_eq!(item.check(&record), None);
        item.markup = None;
        assert_eq!(item.check(&record), Some(Issue::Changed));
        item.markup = record.markup;
        item.version = 1;
        assert_eq!(item.check(&record), Some(Issue::Changed));
    }

    #[test]
    fn one_online_replica_suffices_and_offline_numbers_are_unique() {
        let a = [1; 16];
        let b = [2; 16];
        assert_eq!(
            availability(vec![a, b, a], |id| Some((1, id == b))),
            Some(None)
        );
        assert_eq!(
            availability(vec![b, a, b], |id| Some((id[0].into(), false))),
            Some(Some(Issue::Offline {
                volumes: BTreeSet::from([1, 2])
            }))
        );
        assert_eq!(availability(vec![a], |_| None), None);
    }
}
