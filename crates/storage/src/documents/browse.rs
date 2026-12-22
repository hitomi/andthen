//! Frozen page hydration. Sort only the small index/ranking rows. The same
//! SQLite read snapshot stays pinned while each result borrows its payload.
use super::Catalog;
use crate::{
    DAMAGED_IMAGE, INCOMPATIBLE, catalog,
    sqlite::{INVALID_ARGUMENT, Result, Row, Value::*},
};

pub struct BrowseRecord<'a> {
    pub body: &'a [u8],
    pub used: f64,
    pub pinned: Option<f64>,
    pub thumbnail: Option<&'a [u8]>,
    pub markup: Option<&'a [u8]>,
    pub metadata: Option<&'a [u8]>,
}

const PAYLOAD: &std::ffi::CStr = c"SELECT r.body, t.bytes, m.bytes, d.bytes,
    t.item IS NOT NULL, m.item IS NOT NULL, d.item IS NOT NULL,
    EXISTS(SELECT 1 FROM attachments a WHERE a.item=r.id AND a.slot NOT IN (0,1,2))
    FROM records r
    LEFT JOIN attachments t ON t.item=r.id AND t.slot=0
    LEFT JOIN attachments m ON m.item=r.id AND m.slot=1
    LEFT JOIN attachments d ON d.item=r.id AND d.slot=2
    WHERE r.rowid=?";

fn unpack(row: &mut Row, used: f64, pinned: Option<f64>) -> Result<BrowseRecord<'_>> {
    if row.integer(7) != 0 {
        return Err(INCOMPATIBLE);
    }
    // A present zero-length BLOB is distinct from a missing attachment.
    let mut slots = [None; 3];
    for (i, slot) in slots.iter_mut().enumerate() {
        if row.integer(i as i32 + 4) != 0 {
            *slot = Some(row.bytes(i as i32 + 1)? as *const [u8]);
        }
    }
    let body = row.bytes(0)?;
    // SAFETY: each pointer came from a different SQLite result column.
    // No slot is converted a second time. The returned references borrow
    // the row exclusively, preventing conversion, stepping or finalization
    // until the visitor returns. This avoids a second copy of each BLOB.
    let [thumbnail, markup, metadata] = slots.map(|slot| slot.map(|ptr| unsafe { &*ptr }));
    Ok(BrowseRecord {
        body,
        used,
        pinned,
        thumbnail,
        markup,
        metadata,
    })
}

fn checked_id(row: &mut Row) -> Result<&str> {
    let bytes = row.bytes(0)?;
    if !andthen_core::storage::valid_uuid(bytes) {
        return Err(DAMAGED_IMAGE);
    }
    std::str::from_utf8(bytes).map_err(|_| DAMAGED_IMAGE)
}

impl Catalog<'_> {
    /// Freeze matching IDs before paging. The caller supplies the same
    /// normalized search key as the v1 index, including an empty key for all.
    pub fn matching_ids(
        &self,
        needle: &str,
        kind: Option<&str>,
        creation_order: bool,
        images: bool,
        mut visit: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        catalog::search_with(
            self.0,
            &[
                Text(needle),
                Text("ids"),
                kind.map_or(Null, Text),
                Integer(creation_order.into()),
                Integer(images.into()),
                Integer(-1),
                Integer(0),
            ],
            |row| visit(checked_id(row)?),
        )
    }

    /// Return only catalog locations. The caller probes each disk at most
    /// once per browse operation, independently of the number of images.
    pub fn volume_locations(&self, digest: &str) -> Result<Vec<String>> {
        let mut ids = Vec::<String>::new();
        self.0.query(
            c"SELECT volume FROM locations WHERE digest=? ORDER BY volume",
            &[Text(digest)],
            |row| {
                let id = checked_id(row)?;
                // The key is unique as TEXT. Foundation UUID equality also
                // collapses case variants left by older writers.
                if !ids.iter().any(|v| v.eq_ignore_ascii_case(id)) {
                    ids.push(id.to_owned());
                }
                Ok(())
            },
        )?;
        Ok(ids)
    }

    /// Visit original page indices, preserving repeated IDs. Missing,
    /// unranked or filtered records leave holes instead of renumbering.
    pub fn browse(
        &self,
        ids: &[String],
        images_only: bool,
        mut visit: impl FnMut(usize, BrowseRecord<'_>) -> Result<()>,
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let page = serde_json::to_string(ids).map_err(|_| INVALID_ARGUMENT)?;
        self.0.query(
            c"SELECT page.key,r.rowid,k.used,k.pinned,k.pinned IS NOT NULL
            FROM json_each(?) page
            CROSS JOIN records r ON r.id=page.value
            CROSS JOIN ranking k ON k.item=r.id
            WHERE ?=0 OR EXISTS(SELECT 1 FROM image_refs WHERE owner=r.id)
                OR EXISTS(SELECT 1 FROM events e JOIN occurrences o ON o.id=e.id
                    JOIN image_refs i ON i.owner=o.item WHERE e.item=r.id)
            ORDER BY page.key",
            &[Text(&page), Integer(images_only.into())],
            |row| {
                let index = usize::try_from(row.integer(0)).map_err(|_| INVALID_ARGUMENT)?;
                let used = row.real(2);
                let pinned = (row.integer(4) != 0).then(|| row.real(3));
                self.0
                    .query(PAYLOAD, &[Integer(row.integer(1))], |payload| {
                        visit(index, unpack(payload, used, pinned)?)
                    })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CANCELLED, Request,
        connection::{Connection, File, Mode},
        schema,
    };

    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn empty_catalog() -> (Directory, Connection) {
        let root =
            Directory(std::env::temp_dir().join(format!("AndThen-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&root.0).unwrap();
        let db =
            Connection::open(&root.0.join("AndThen.sqlite"), File::Catalog, Mode::Create).unwrap();
        schema::install(
            &db.0,
            &[Text("open"), Integer(1), Integer(1024)],
            &Request::silent(),
        )
        .unwrap();
        crate::content::authority::provision(&db.0, &root.0.join("AndThen.sqlite"), &root.0)
            .unwrap();
        (root, db)
    }

    fn fixture() -> (Directory, Connection) {
        let (root, db) = empty_catalog();
        db.0.run(
            c"INSERT INTO records(id,kind,created,body) VALUES
            ('note','note',1,X'410042'),('photo','capture',2,X'50'),('unranked','note',3,X'43')",
            &[],
        )
        .unwrap();
        db.0.run(
            c"INSERT INTO ranking(item,used,pinned) VALUES('note',4.5,NULL),('photo',3.25,0)",
            &[],
        )
        .unwrap();
        db.0.run(c"INSERT INTO attachments VALUES ('photo',0,X'ABCD'),('photo',1,X''),('photo',2,X'FF0011')",&[]).unwrap();
        db.0.run(
            c"INSERT INTO image_refs VALUES('photo','original'),('photo','composite')",
            &[],
        )
        .unwrap();
        (root, db)
    }

    #[test]
    fn frozen_indices_and_optional_payloads_survive_gaps_and_repeats() {
        let (_root, db) = fixture();
        let catalog = Catalog(&db.0);
        let ids = ["gone", "photo", "unranked", "note", "photo"].map(String::from);
        for (images_only, expected) in [(false, vec![1, 3, 4]), (true, vec![1, 4])] {
            let mut seen = vec![];
            catalog
                .browse(&ids, images_only, |index, row| {
                    seen.push(index);
                    if index == 3 {
                        assert_eq!(row.body, b"A\0B");
                        assert_eq!((row.used, row.pinned), (4.5, None));
                        assert_eq!(
                            (row.thumbnail, row.markup, row.metadata),
                            (None, None, None)
                        );
                    } else {
                        assert_eq!(row.body, b"P");
                        assert_eq!((row.used, row.pinned), (3.25, Some(0.)));
                        assert_eq!(row.thumbnail, Some(&[0xab, 0xcd][..]));
                        assert_eq!(row.markup, Some(&[][..]));
                        assert_eq!(row.metadata, Some(&[0xff, 0, 0x11][..]));
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(seen, expected);
        }
    }

    #[test]
    fn unknown_slot_fails_only_for_selected_rows_and_visitor_cancellation_stops() {
        let (_root, db) = fixture();
        let catalog = Catalog(&db.0);
        db.0.run(c"INSERT INTO attachments VALUES('note',3,X'01')", &[])
            .unwrap();
        let ids = ["photo", "note", "photo"].map(String::from);
        catalog
            .browse(&[], false, |_, _| panic!("empty page"))
            .unwrap();
        assert_eq!(catalog.browse(&ids, true, |_, _| Ok(())), Ok(()));
        assert_eq!(
            catalog.browse(&ids, false, |_, _| Err(CANCELLED)),
            Err(CANCELLED)
        );
        let mut seen = vec![];
        assert_eq!(
            catalog.browse(&ids, false, |i, _| {
                seen.push(i);
                Ok(())
            }),
            Err(INCOMPATIBLE)
        );
        assert_eq!(seen, [0]);
    }

    const PIN: &str = "00000000-0000-0000-0000-00000000000A";
    const RECENT: &str = "00000000-0000-0000-0000-00000000000b";
    const LAST: &str = "00000000-0000-0000-0000-00000000000C";

    #[test]
    fn matching_ids_preserves_order_filters_and_stops_at_visitor_failure() {
        let (_root, db) = empty_catalog();
        let catalog = Catalog(&db.0);
        db.0.run(
            c"INSERT INTO records(id,kind,created,body) VALUES
            (?,'clipboard',1,X''),(?,'clipboard',2,X''),(?,'clipboard',2,X'')",
            &[Text(PIN), Text(RECENT), Text(LAST)],
        )
        .unwrap();
        db.0.run(
            c"INSERT INTO ranking(item,used,pinned) VALUES(?,1,1),(?,4,NULL),(?,3,NULL)",
            &[Text(PIN), Text(RECENT), Text(LAST)],
        )
        .unwrap();
        db.0.run(
            c"INSERT INTO image_refs VALUES(?1,'one'),(?1,'two'),(?2,'three')",
            &[Text(PIN), Text(LAST)],
        )
        .unwrap();
        for (kind, creation, images, expected) in [
            (None, false, false, vec![LAST, RECENT, PIN]),
            (Some("clipboard"), false, false, vec![PIN, RECENT, LAST]),
            (Some("clipboard"), true, false, vec![LAST, RECENT, PIN]),
            (Some("clipboard"), false, true, vec![PIN, LAST]),
            (Some("note"), false, false, vec![]),
        ] {
            let mut actual = vec![];
            catalog
                .matching_ids("", kind, creation, images, |id| {
                    actual.push(id.to_owned());
                    Ok(())
                })
                .unwrap();
            assert_eq!(actual, expected);
        }
        let mut calls = 0;
        assert_eq!(
            catalog.matching_ids("", None, false, false, |_| {
                calls += 1;
                Err(CANCELLED)
            }),
            Err(CANCELLED)
        );
        assert_eq!(calls, 1);
        db.0.run(
            c"INSERT INTO records(id,kind,created,body) VALUES('bad id','note',9,X'')",
            &[],
        )
        .unwrap();
        assert_eq!(
            catalog.matching_ids("", None, false, false, |_| panic!(
                "invalid UUID was exposed"
            )),
            Err(DAMAGED_IMAGE)
        );
    }

    #[test]
    fn matching_ids_checks_chinese_substrings_after_fts_and_in_long_documents() {
        let (_root, db) = empty_catalog();
        let catalog = Catalog(&db.0);
        schema::index(
            &db.0,
            &[Text("rebuild"), Text("adjacent-1")],
            &Request::silent(),
        )
        .unwrap();
        let long = format!("{}江南岸", "x".repeat(andthen_core::storage::INDEXED_BYTES));
        for (id, fields) in [
            (PIN, "江南岸"),
            (RECENT, "江南 南岸"),
            (LAST, long.as_str()),
        ] {
            catalog
                .create_note(&id.to_ascii_uppercase(), 1., fields)
                .unwrap();
        }
        let mut actual = vec![];
        catalog
            .matching_ids("江南岸", Some("note"), false, false, |id| {
                actual.push(id.to_owned());
                Ok(())
            })
            .unwrap();
        assert_eq!(actual, [LAST, PIN]);
    }

    #[test]
    fn volume_locations_preserves_offline_ids_and_rejects_malformed_ones() {
        let (_root, db) = empty_catalog();
        let catalog = Catalog(&db.0);
        for (number, id) in [LAST, &PIN.to_ascii_lowercase(), PIN, "invalid"]
            .iter()
            .enumerate()
        {
            db.0.run(c"INSERT INTO volumes(id,number,path,created,modified,target) VALUES(?1,?2,?1,1,1,100000)",
                 &[Text(id),Integer(number as i64+1)]).unwrap();
            db.0.run(
                c"INSERT INTO locations VALUES(?,?)",
                &[
                    Text(if *id == "invalid" { "bad" } else { "original" }),
                    Text(id),
                ],
            )
            .unwrap();
        }
        assert_eq!(catalog.volume_locations("missing"), Ok(vec![]));
        assert_eq!(catalog.volume_locations("original").unwrap(), [PIN, LAST]);
        assert_eq!(catalog.volume_locations("bad"), Err(DAMAGED_IMAGE));
    }
}
