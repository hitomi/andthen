//! The decoder returns a file receipt, never a mutable catalog row. Re-read
//! clipboard paths before delivery. On relink, derive title and version from
//! the current row and replace cover and search fields in one transaction.
use super::*;
#[cfg(test)]
use crate::recording::register::register;
use andthen_core::recording::movie::{Identity, evaluate};
use andthen_storage::{documents::Catalog, live::Live};
use std::path::Path;
use uuid::Uuid;

type Result<T> = std::result::Result<T, i32>;
const INVALID: i32 = -2;
pub(in crate::recording) const BUSY: i32 = -203;

struct Stored {
    id: String,
    previous: Vec<u8>,
    body: serde_json::Value,
}

fn basename(path: &str) -> Result<&str> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(INVALID);
    }
    path.file_name().and_then(|s| s.to_str()).ok_or(INVALID)
}

fn inspect(
    db: Catalog<'_>,
    expected: Identity<'_>,
    capture: &mut Option<Stored>,
    edit: bool,
) -> Result<Evidence> {
    let id = Uuid::from_bytes(expected.id).to_string().to_uppercase();
    let mut result = Evidence::Absent;
    let ids = std::slice::from_ref(&id);
    db.browse(ids, false, |_, row| {
        let doc: serde_json::Value = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
        if doc["id"] != id {
            return Err(INVALID);
        }
        let recording = doc["kind"] == "recording";
        let path = if recording {
            doc["text"].as_str()
        } else if doc["kind"] == "clipboard" {
            doc["filePaths"]
                .as_array()
                .filter(|files| files.len() == 1)
                .and_then(|files| files[0].as_str())
        } else {
            None
        };
        let Some(path) = path else {
            return Ok(());
        };
        let actual = Identity {
            path,
            recording,
            id: expected.id,
            version: doc["version"].as_i64().ok_or(INVALID)?,
            created: doc["created"].as_f64().ok_or(INVALID)?,
        };
        let names = if edit {
            Some((doc["title"].as_str().ok_or(INVALID)?, basename(path)?))
        } else {
            None
        };
        let plan = evaluate(Identity { ..expected }, actual, names);
        result = Evidence::Row(plan);
        if edit {
            *capture = Some(Stored {
                id: id.clone(),
                previous: row.body.to_vec(),
                body: doc,
            });
        }
        Ok(())
    })?;
    Ok(result)
}

impl Stored {
    fn relink(
        self,
        db: Catalog<'_>,
        path: &str,
        cover: &[u8],
        version: i64,
        rename: bool,
        stamp: playback::MovieStamp,
    ) -> Result<()> {
        let name = basename(path)?;
        if cover.is_empty() || path.contains('\0') {
            return Err(INVALID);
        }
        let title = if rename {
            name
        } else {
            self.body["title"].as_str().ok_or(INVALID)?
        };
        db.relink_recording(
            &self.id,
            &self.previous,
            andthen_storage::documents::Recording {
                path,
                title,
                version,
                stamp: serde_json::to_value(stamp).map_err(|_| INVALID)?,
            },
            cover,
        )
    }
}

pub(in crate::recording) struct Facts<'a> {
    pub stamp: Option<playback::MovieStamp>,
    pub registration_id: Option<&'a str>,
    pub store: Option<&'a std::sync::Arc<Live>>,
    pub target: Option<&'a playback::Lease>,
    pub path: &'a str,
    pub artwork: &'a [u8],
}

pub(in crate::recording) fn run(
    review: &mut Review,
    input: Input,
    facts: Facts<'_>,
    mut native: impl FnMut(Step) -> Evidence,
) -> Result<()> {
    let Facts {
        stamp,
        registration_id,
        store,
        target,
        path,
        artwork,
    } = facts;
    if let Some(target) = target
        && !store.is_some_and(|live| target.belongs(live))
    {
        return Err(INVALID);
    }
    let input = Input {
        recording: target.is_some_and(|t| t.source.recording),
        ..input
    };
    if Phase::try_from(review.phase) != Ok(Phase::Commit) {
        let mut error = None;
        review.advance(input, |step, _| {
            if step != Step::Catalog {
                return native(step);
            }
            let Some(store) = store else {
                return Evidence::Absent;
            };
            let Some(expected) = target.map(|t| t.source.identity()) else {
                return Evidence::Absent;
            };
            store
                .read(|db, _| inspect(db, expected, &mut None, false))
                .unwrap_or_else(|code| {
                    error = Some(code);
                    Evidence::Failed
                })
        });
        return error.map_or(Ok(()), Err);
    }
    let live: &Live = store.ok_or(INVALID)?;
    let committed = live.try_movie_commit(|repo| {
        let mut snapshot = None;
        let mut error = None;
        let phase = review.advance(input, |step, version| {
            let mut action = || match step {
                Step::Edit => {
                    let expected = target.ok_or(INVALID)?.source.identity();
                    inspect(repo.catalog(), expected, &mut snapshot, true)
                }
                Step::Insert => crate::recording::register::register_take(
                    repo.catalog(),
                    registration_id.ok_or(INVALID)?,
                    path,
                    (!artwork.is_empty()).then_some(artwork),
                    Some(stamp.ok_or(INVALID)?),
                )
                .map(|()| Evidence::Present),
                Step::Replace | Step::Rename => snapshot
                    .take()
                    .ok_or(INVALID)?
                    .relink(
                        repo.catalog(),
                        path,
                        artwork,
                        version,
                        step == Step::Rename,
                        stamp.ok_or(INVALID)?,
                    )
                    .map(|()| Evidence::Present),
                _ => Ok(native(step)),
            };
            action().unwrap_or_else(|code| {
                error = Some(code);
                Evidence::Failed
            })
        });
        if let Some(code) = error {
            return Err(code);
        }
        Ok(phase == Phase::Ready)
    })?;
    committed.map(|_| ()).ok_or(BUSY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_or_stale_relink_cannot_change_the_cover_path_or_index() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let live = Live::open(&root, false, 1 << 20).unwrap();
        let initial = root.join("片段.mp4");
        let original = initial.to_str().unwrap();
        let destination = root.join("接回.mov");
        let path = destination.to_str().unwrap();
        live.write(|db| register(db, original, Some(b"old")))
            .unwrap();
        let mut keys = vec![];
        let mut date = 0.;
        live.read(|db, _| {
            db.matching_ids("片段", Some("recording"), false, false, |id| {
                keys.push(id.to_string());
                Ok(())
            })?;
            db.browse(&keys, false, |_, row| {
                date = serde_json::from_slice::<serde_json::Value>(row.body).unwrap()["created"]
                    .as_f64()
                    .unwrap();
                Ok(())
            })
        })
        .unwrap();
        let expected = || Identity {
            id: Uuid::parse_str(&keys[0]).unwrap().into_bytes(),
            version: 1,
            created: date,
            path: original,
            recording: true,
        };
        let revision = live.revision();
        live.read(|_, _| {
            assert_eq!(
                live.try_movie_commit(|_| panic!("overlapping write")),
                Ok(None)
            );
            Ok(())
        })
        .unwrap();
        let stamp = playback::MovieStamp {
            object: crate::recording::movie::Object::new(1, 11),
            length: 1234,
            modified: (42, 1),
        };
        let accepted = live.try_movie_commit(|repo| {
            let mut old = None;
            assert_eq!(
                inspect(repo.catalog(), expected(), &mut old, true)?,
                Evidence::Row(Plan {
                    version: 2,
                    action: Action::Rename
                })
            );
            old.unwrap()
                .relink(repo.catalog(), path, b"cover", 2, true, stamp)?;
            Ok(true)
        });
        assert_eq!(accepted, Ok(Some(true)));
        assert_eq!(live.revision(), revision + 1);
        live.read(|db, _| {
            assert_eq!(
                inspect(db, expected(), &mut None, false)?,
                Evidence::Row(Plan {
                    version: 2,
                    action: Action::Stale
                })
            );
            Ok(())
        })
        .unwrap();
        live.read(|db, _| {
            db.matching_ids("片段", Some("recording"), false, false, |_| {
                panic!("stale title still indexed")
            })?;
            let mut found = vec![];
            db.matching_ids("接回", Some("recording"), false, false, |id| {
                found.push(id.to_string());
                Ok(())
            })?;
            assert_eq!(found, keys);
            db.browse(&found, false, |_, row| {
                assert_eq!(row.thumbnail, Some(b"cover".as_slice()));
                let body: serde_json::Value = serde_json::from_slice(row.body).unwrap();
                assert_eq!(body["title"], "接回.mov");
                assert_eq!(body["text"], path);
                assert_eq!(body["movieStamp"], serde_json::to_value(stamp).unwrap());
                Ok(())
            })
        })
        .unwrap();
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
    }
}
