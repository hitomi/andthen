//! Called after the media job has rechecked its writer under the catalog
//! lease. No filesystem work or platform callback inside this transaction.
#[cfg(test)]
use crate::library::new_record_id;
use andthen_storage::documents::Catalog;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// An MP4 header can become visible after the output-finished callback.
/// Each delay is followed by a fresh native decoder, never a reused asset.
#[derive(Default)]
pub struct Finalization(super::movie::Probe);
impl Finalization {
    pub fn retry_after(&mut self) -> Option<u16> {
        self.0.retry_after()
    }
}
pub struct Availability(String);
impl super::control::Active {
    pub fn output_check(&self) -> Availability {
        Availability(self.update(|session| session.report.path.clone()))
    }
}
impl Availability {
    /// Inspect removable storage away from the UI thread and session lock.
    pub fn failure(self, changed: bool) -> (super::run::Signal, u8) {
        use super::run::Signal;
        if !super::media::playback::review::directory(&self.0) {
            (Signal::Unverified, 2)
        } else if !Path::new(&self.0).exists() {
            (Signal::Missing, 1)
        } else {
            (Signal::Unverified, if changed { 4 } else { 0 })
        }
    }
}

#[cfg(test)]
pub fn register(db: Catalog<'_>, path: &str, cover: Option<&[u8]>) -> Result<(), i32> {
    register_take(
        db,
        &new_record_id(),
        path,
        cover,
        super::media::playback::review::fixture_stamp(path),
    )
}

pub(super) fn register_take(
    db: Catalog<'_>,
    id: &str,
    path: &str,
    cover: Option<&[u8]>,
    stamp: Option<super::media::playback::MovieStamp>,
) -> Result<(), i32> {
    let location = Path::new(path);
    if !location.is_absolute() || path.contains('\0') {
        return Err(-2);
    }
    let title = location.file_name().and_then(|s| s.to_str()).ok_or(-2)?;
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| -2)?
        .as_secs_f64();
    db.insert_recording(
        id,
        created,
        andthen_storage::documents::Recording {
            path,
            title,
            version: 1,
            stamp: serde_json::to_value(stamp).map_err(|_| -2)?,
        },
        cover,
    )
}

pub mod take;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_indexed_row_and_cover_without_a_movie_copy() {
        let root =
            std::env::temp_dir().join(format!("AndThen-registration-{}", uuid::Uuid::new_v4()));
        let live = andthen_storage::live::Live::open(&root, false, 4096).unwrap();
        let path = root.join("演示ＤＥＭＯ").join("验证.mp4");
        let path = path.to_str().unwrap();
        live.write(|db| register(db, path, Some(b"cover"))).unwrap();
        live.read(|db, _| {
            let mut keys = Vec::new();
            db.matching_ids("验证", Some("recording"), false, false, |id| {
                keys.push(id.to_string());
                Ok(())
            })?;
            assert_eq!(keys.len(), 1);
            // The directory appears only in the path, not in the title.
            let mut folder = Vec::new();
            db.matching_ids("演示demo", Some("recording"), false, false, |id| {
                folder.push(id.to_string());
                Ok(())
            })?;
            assert_eq!(folder, keys);
            db.browse(&keys, false, |_, row| {
                let body: serde_json::Value = serde_json::from_slice(row.body).unwrap();
                assert_eq!(body["text"], path);
                assert_eq!(body["title"], "验证.mp4");
                assert_eq!(row.thumbnail, Some(b"cover".as_slice()));
                assert!(row.metadata.is_none());
                Ok(())
            })
        })
        .unwrap();
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
    }
}
