//! New copies and receipts share the normal ranking and event writes. A
//! duplicate never hydrates the timeline or rewrites unchanged image bytes.
use crate::{
    Request, VOLUME_STALE, catalog,
    media::hex,
    repository::Repository,
    sqlite::{Database, Result, Value::*},
};
use sha2::{Digest, Sha256};

pub struct Usage<'a> {
    pub source: uuid::Uuid,
    pub id: &'a str,
    pub stamp: f64,
    pub body: &'a [u8],
    pub payload: Option<&'a [u8]>,
}

impl Usage<'_> {
    fn append(&self, db: &Database, owner: &str) -> Result<()> {
        let hash = self.payload.map(|data| hex(&Sha256::digest(data)));
        let args = [
            Text(self.id),
            Text(owner),
            Real(self.stamp),
            Blob(self.body),
            hash.as_deref().map_or(Null, Text),
            self.payload.map_or(Null, Blob),
        ];
        let silent = Request::silent();
        catalog::event(db, &args, &silent)
    }
}

impl Repository {
    pub fn log_delivery(&self, id: &str, version: i64, event: Usage<'_>) -> Result<()> {
        let db = &self.db.0;
        db.transaction(|| {
            if db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM records WHERE id=?
                        AND json_extract(CAST(body AS TEXT),'$.version')=?)",
                &[Text(id), Integer(version)],
            )? == 0
            {
                return Err(VOLUME_STALE);
            }
            let source=crate::content::key(event.source);
            let owner=uuid::Uuid::parse_str(id).map_err(|_|VOLUME_STALE)?;
            let catalog=self.catalog();
            if catalog.clipboard_owner(&source)?!=Some(owner.into_bytes()) {return Err(VOLUME_STALE)}
            let members=catalog.history_event(event.source)?;
            if members.is_empty(){return Err(VOLUME_STALE)}
            let data:serde_json::Value=serde_json::from_slice(event.body).map_err(|_|VOLUME_STALE)?;
            if data["id"]!=event.id || !matches!(data["action"].as_str(), Some("paste"|"copy")){return Err(VOLUME_STALE)}
            let previous = if data["action"] == "copy" {
                let latest = catalog.history_latest(owner)?.ok_or(VOLUME_STALE)?;
                catalog.history_event(latest)?.first().copied()
            } else {
                None
            };
            event.append(db,id)?;
            db.run(c"INSERT INTO usage_members(usage,source,item,version,member)
                SELECT ?1,id,item,version,member FROM occurrences WHERE id=?2",
                &[Text(event.id),Text(&source)])?;
            if data["action"]=="copy" {
                let [member]=members.as_slice() else{return Err(VOLUME_STALE)};
                if let Some(bytes)=event.payload && catalog.rich_text(*member,event.source,0)?.as_deref()!=Some(bytes){
                    return Err(VOLUME_STALE)
                }
                let app=data["app"].as_str().ok_or(VOLUME_STALE)?;
                db.run(c"INSERT INTO occurrences(id,item,version,stamp,representation,app,fields,member,witnesses)
                    SELECT ?1,item,version,?2,CASE WHEN representation='rich_text' AND ?3 THEN 'plain_text' ELSE representation END,
                    ?4,?5,member,witnesses FROM occurrences WHERE id=?6",
                    &[Text(event.id), Real(event.stamp), Integer(event.payload.is_none().into()), Text(app),
                       Blob(andthen_core::search::normalize(app).as_bytes()),Text(&source)])?;
                db.run(c"INSERT INTO copy_details SELECT ?,dimensions,caption,summary,thumbnail FROM copy_details WHERE event=?",
                      &[Text(event.id),Text(&source)])?;
                self.project_history(owner, previous)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{HistoryInfo, HistoryMember, Material};
    use crate::live::Live;
    use andthen_core::content::{
        Origin,
        access::{Access, History, Intent, Policy},
    };
    use uuid::Uuid;

    #[test]
    fn timeline_identity_format_sharing_and_deferred_media_lock() {
        let root = std::env::temp_dir().join(format!("AndThen-copy-{}", Uuid::new_v4()));
        let live = Live::open(&root, false, 4096).unwrap();
        let write = |text: &str, event: &str| {
            let policy = Policy {
                authorized: true,
                same_library: true,
                focused: true,
                current: true,
                history: History::Enabled,
                ..Policy::default()
            };
            let grant = Access::begin(Origin::Clipboard, Intent::Observe, policy)
                .unwrap()
                .grant(policy)
                .unwrap();
            let member = HistoryMember {
                material: Material::Text(text),
                rich: Some(b"format"),
                markup: None,
            };
            live.save_history(
                Uuid::parse_str(event).unwrap(),
                1.,
                HistoryInfo::default(),
                &[member],
                grant,
                || false,
            )
            .map(|result| crate::content::key(result.entry))
        };
        live.reserve_for_test([7; 16]);
        assert!(live.publish::<(), i32>(|_| Ok(())).is_err());
        let first = Uuid::new_v4().to_string();
        let owner = write("same", &first).unwrap();
        assert_eq!(write("same", &first).unwrap(), owner);
        assert_eq!(write("same", &Uuid::new_v4().to_string()).unwrap(), owner);
        assert_eq!(write("other", &first), Err(VOLUME_STALE));
        live.repository(|repo|{
            let db=&repo.db.0;
            assert_eq!(db.scalar(c"SELECT count(*) FROM events",&[])?,2);
            assert_eq!(db.scalar(c"SELECT count(*) FROM records WHERE kind='clipboard'",&[])?,1);
            assert_eq!(db.scalar(c"SELECT count(*) FROM records WHERE kind='member'",&[])?,1);
            assert_eq!(db.scalar(c"SELECT count(*) FROM searchable",&[])?,2);
            assert_eq!(db.scalar(c"SELECT count(*) FROM formats",&[])?,1);
            assert_eq!(db.scalar(c"SELECT count(*) FROM events e JOIN formats f ON f.hash=e.format_hash WHERE e.item=? AND f.bytes=?",&[Text(&owner),Blob(b"format")])?,2);
            Ok(())
        }).unwrap();
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
    }
}
