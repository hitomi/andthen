//! Registration receives a verified movie path and its cover, never the
//! movie itself. A collision is a failure, not an update of an existing row.
use super::Catalog;
use crate::{
    Request, catalog,
    sqlite::{INVALID_ARGUMENT, Result, Value::*},
};

use andthen_core::content::{Kind, Origin};
use serde_json::{Value as Json, json};

pub struct Recording<'a> {
    pub path: &'a str,
    pub title: &'a str,
    pub stamp: Json,
    pub version: i64,
}
impl Recording<'_> {
    fn snapshot(&self) -> crate::content::Snapshot<'_> {
        crate::content::Snapshot {
            kind: Kind::Video,
            origin: Origin::Recording,
            version: self.version,
            title: self.title,
            material: json!({"filePaths":[self.path],"movieStamp":self.stamp}),
        }
    }
    fn encode(&self, mut card: Json) -> Result<Vec<u8>> {
        if self.version < 1
            || self.path.is_empty()
            || self.path.contains('\0')
            || (!self.stamp.is_object() && !self.stamp.is_null())
        {
            return Err(INVALID_ARGUMENT);
        }
        card["version"] = self.version.into();
        card["text"] = self.path.into();
        card["title"] = self.title.into();
        card["movieStamp"] = self.stamp.clone();
        serde_json::to_vec(&card).map_err(|_| INVALID_ARGUMENT)
    }
}

impl Catalog<'_> {
    pub fn insert_recording(
        &self,
        id: &str,
        created: f64,
        movie: Recording<'_>,
        cover: Option<&[u8]>,
    ) -> Result<()> {
        if movie.version != 1 {
            return Err(INVALID_ARGUMENT);
        }
        let date = created - 978_307_200.;
        let body=movie.encode(json!({"id":id,"kind":"recording","created":date,"lastUsed":date,"tags":[],"comment":"","favorite":false,"events":[],"filePaths":[],"attachments":[],"searchTerms":[]}))?;
        let fields = andthen_core::search::fields(&body)?;
        let db = self.0;
        db.transaction(|| {
            let key = Text(id);
            if db.scalar(c"SELECT EXISTS(SELECT 1 FROM records WHERE id=?)", &[key])? != 0 {
                return Err(INVALID_ARGUMENT);
            }
            let mut args = vec![
                key,
                Text("recording"),
                Real(created),
                Null,
                Null,
                Blob(&body),
                Real(created),
                Null,
                Integer(1),
                Blob(&fields),
                Integer(0),
                Integer(i64::from(cover.is_some())),
            ];
            if let Some(bytes) = cover {
                args.extend([Integer(0), Blob(bytes)]);
            }
            catalog::record(db, &args, Some(movie.snapshot()), &Request::silent())?;
            self.finish_record(id, &body)
        })
    }
}

impl Catalog<'_> {
    /// Keep use history, pinning, inspector edits and image references. Only
    /// the verified body, search projection and two media slots can change.
    pub fn relink_recording(
        &self,
        id: &str,
        expected: &[u8],
        movie: Recording<'_>,
        cover: &[u8],
    ) -> Result<()> {
        let card: Json = serde_json::from_slice(expected).map_err(|_| INVALID_ARGUMENT)?;
        if card["version"].as_i64().and_then(|v| v.checked_add(1)) != Some(movie.version) {
            return Err(INVALID_ARGUMENT);
        }
        let body = movie.encode(card)?;
        let fields = andthen_core::search::fields(&body)?;
        let db = self.0;
        db.transaction(|| {
            db.run(
                c"UPDATE records SET body=? WHERE id=? AND kind='recording' AND body=?",
                &[Blob(&body), Text(id), Blob(expected)],
            )?;
            if db.changes() != 1 {
                return Err(INVALID_ARGUMENT);
            }
            let row = db.scalar(c"SELECT rowid FROM records WHERE id=?", &[Text(id)])?;
            db.run(
                c"INSERT OR REPLACE INTO attachments VALUES(?,0,?)",
                &[Text(id), Blob(cover)],
            )?;
            db.run(
                c"DELETE FROM attachments WHERE item=? AND slot=2",
                &[Text(id)],
            )?;
            crate::content::record(db, id, movie.snapshot(), &Json::Null, false)?;
            self.finish_record(id, &body)?;
            catalog::set_fields(db, row, Some(&fields))
        })
    }
}
