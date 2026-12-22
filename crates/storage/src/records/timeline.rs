//! Borrow one event at a time from the v1 event_order index.
use crate::{
    CANCELLED,
    documents::Catalog,
    sqlite::{Result, Row, Value::*},
};

impl Catalog<'_> {
    /// A page never joins the archived clipboard format payload. The pair
    /// (stamp, serial) is both the indexed sort key and an exclusive cursor.
    pub fn usage_page(
        &self,
        item: &str,
        before: Option<(f64, i64)>,
        limit: usize,
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<Option<(f64, i64)>> {
        let count = i64::try_from(limit)
            .ok()
            .filter(|n| *n > 0 && *n < i64::MAX)
            .ok_or(crate::sqlite::INVALID_ARGUMENT)?;
        let mut seen = 0;
        let mut last = None;
        let read = |row: &mut Row| {
            seen += 1;
            if seen <= count {
                last = Some((row.real(0), row.integer(1)));
                let key = row.bytes(2)?.to_owned();
                visit(&key, row.bytes(3)?)?;
            }
            Ok(())
        };
        match before {
            Some((stamp, serial)) => self.0.query(
                c"SELECT stamp,serial,id,body FROM events WHERE item=? AND (stamp,serial)<(?,?)
                  ORDER BY stamp DESC,serial DESC LIMIT ?",
                &[Text(item), Real(stamp), Integer(serial), Integer(count + 1)],
                read,
            )?,
            None => self.0.query(
                c"SELECT stamp,serial,id,body FROM events WHERE item=?
                  ORDER BY stamp DESC,serial DESC LIMIT ?",
                &[Text(item), Integer(count + 1)],
                read,
            )?,
        }
        Ok(if seen > count { last } else { None })
    }

    /// The history detail binds the exact total for subsequent edits. Its
    /// page ordinal is valid only under the caller's checked live revision.
    pub fn history_timeline(
        &self,
        item: &str,
        offset: usize,
        limit: usize,
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<usize> {
        let limit = i64::try_from(limit)
            .ok()
            .filter(|v| *v > 0)
            .ok_or(crate::sqlite::INVALID_ARGUMENT)?;
        let offset = i64::try_from(offset).map_err(|_| crate::sqlite::INVALID_ARGUMENT)?;
        let total = self
            .0
            .scalar(c"SELECT count(*) FROM events WHERE item=?", &[Text(item)])?;
        self.0.query(c"SELECT id,body FROM events WHERE item=? ORDER BY stamp DESC,serial DESC LIMIT ? OFFSET ?",
            &[Text(item),Integer(limit),Integer(offset)],|row|{
                let key=row.bytes(0)?.to_vec();
                visit(&key,row.bytes(1)?)
            })?;
        Ok(total as usize)
    }

    /// Borrow copy payloads newest first within [start, end) Unix seconds.
    /// The callback stops at a match. The returned flag means *any* history
    /// exists, including paste-only or out-of-range events. Only a legacy
    /// item without history may fall back to creation metadata.
    pub fn page_copy(
        &self,
        id: &str,
        dates: Option<(f64, f64)>,
        mut accept: impl FnMut(&[u8]) -> Result<bool>,
    ) -> Result<bool> {
        let mut seen = false;
        let mut matched = false;
        let read = |row: &mut Row| {
            seen = true;
            if accept(row.bytes(0)?)? {
                // End sqlite3_step immediately. A caller cancellation must
                // still propagate, even when it has the same status code.
                matched = true;
                return Err(CANCELLED);
            }
            Ok(())
        };
        // Keep date bounds on stamp itself so both forms seek straight into
        // the ordered index, with serial breaking equal-stamp ties.
        let result = match dates {
            Some((start, end)) => self.0.query(
                c"SELECT body FROM events WHERE item=? AND stamp>=? AND stamp<?
                AND json_extract(CAST(body AS TEXT),'$.action')='copy'
                ORDER BY stamp DESC,serial DESC",
                &[Text(id), Real(start), Real(end)],
                read,
            ),
            None => self.0.query(
                c"SELECT body FROM events WHERE item=?
                AND json_extract(CAST(body AS TEXT),'$.action')='copy'
                ORDER BY stamp DESC,serial DESC",
                &[Text(id)],
                read,
            ),
        };
        if matched {
            return Ok(true);
        }
        result?;
        Ok(seen
            || self.0.scalar(
                c"SELECT EXISTS(SELECT 1 FROM events WHERE item=?)",
                &[Text(id)],
            )? != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Request,
        connection::{Connection, File, Mode},
        schema,
        sqlite::INVALID_ARGUMENT,
    };

    fn fixture(check: impl FnOnce(Catalog<'_>)) {
        let path = std::env::temp_dir().join(format!("AndThen-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let db =
            Connection::open(&path.join("AndThen.sqlite"), File::Catalog, Mode::Create).unwrap();
        schema::install(
            &db.0,
            &[Text("open"), Integer(1), Integer(1024)],
            &Request::silent(),
        )
        .unwrap();
        db.0.run(
            c"INSERT INTO records(id,kind,created,body) VALUES
            ('a','clipboard',0,X'00'),('b','clipboard',0,X'00')",
            &[],
        )
        .unwrap();
        check(Catalog(&db.0));
        drop(db);
        std::fs::remove_dir_all(path).unwrap();
    }

    fn insert(c: &Catalog<'_>, item: &str, serial: i64, stamp: f64, body: &[u8]) {
        c.0.run(
            c"INSERT INTO events(serial,id,item,stamp,body) VALUES(?1,?1,?2,?3,?4)",
            &[Integer(serial), Text(item), Real(stamp), Blob(body)],
        )
        .unwrap();
    }

    const COPY: &[u8] = br#"{"action":"copy"}"#;
    const PASTE: &[u8] = br#"{"action":"paste"}"#;

    #[test]
    fn inspector_pages_keep_equal_stamps_and_ignore_newer_inserts() {
        fixture(|c| {
            for n in 1..=4 {
                insert(&c, "a", n, 10., if n % 2 == 0 { COPY } else { PASTE });
            }
            let mut seen = Vec::new();
            let mut read = |key: &[u8], body: &[u8]| {
                seen.push((key.to_owned(), body.to_owned()));
                Ok(())
            };
            let cursor = c.usage_page("a", None, 2, &mut read).unwrap();
            assert_eq!(cursor, Some((10., 3)));
            insert(&c, "a", 5, 10., COPY);
            assert_eq!(c.usage_page("a", cursor, 2, &mut read), Ok(None));
            assert_eq!(
                seen,
                [("4", COPY), ("3", PASTE), ("2", COPY), ("1", PASTE)]
                    .map(|(key, body)| (key.as_bytes().to_vec(), body.to_vec()))
            );
        });
    }

    #[test]
    fn history_is_independent_of_copy_matches() {
        fixture(|c| {
            insert(&c, "b", 1, 3., COPY);
            assert_eq!(c.page_copy("a", None, |_| unreachable!()), Ok(false));
            insert(&c, "a", 2, 3., PASTE);
            assert_eq!(c.page_copy("a", None, |_| unreachable!()), Ok(true));
            insert(&c, "a", 3, 2., COPY);
            insert(&c, "a", 4, 4., COPY);
            assert_eq!(
                c.page_copy("a", Some((2.5, 4.)), |_| unreachable!()),
                Ok(true)
            );
            let mut count = 0;
            let history = c.page_copy("a", Some((2., 4.)), |bytes| {
                count += 1;
                assert_eq!(bytes, COPY);
                Ok(false)
            });
            assert_eq!((history, count), (Ok(true), 1));
        });
    }

    #[test]
    fn same_stamp_records_stream_in_reverse_serial_order() {
        fixture(|c| {
            for n in 1..=51 {
                let body = format!(r#"{{"action":"copy","index":{n}}}"#);
                insert(&c, "a", n, 1_700_000_000.25, body.as_bytes());
            }
            insert(&c, "a", 52, 1_700_000_000., COPY);
            let range = Some((1_700_000_000., 1_700_000_001.));
            let mut seen = vec![];
            let history = c.page_copy("a", range, |bytes| {
                let json: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                let n = json["index"].as_i64().unwrap();
                seen.push(n);
                Ok(n == 2)
            });
            assert_eq!(history, Ok(true));
            assert_eq!(seen, (2..=51).rev().collect::<Vec<_>>());
        });
    }

    #[test]
    fn stops_before_an_older_corrupt_event_and_propagates_errors() {
        fixture(|c| {
            insert(&c, "a", 1, 1., b"invalid JSON");
            insert(&c, "a", 2, 2., COPY);
            assert_eq!(c.page_copy("a", None, |_| Ok(true)), Ok(true));
            assert_eq!(c.page_copy("a", None, |_| Err(CANCELLED)), Err(CANCELLED));
            assert_eq!(
                c.page_copy("a", None, |_| Err(INVALID_ARGUMENT)),
                Err(INVALID_ARGUMENT)
            );
            assert!(c.page_copy("a", None, |_| Ok(false)).is_err());
        });
    }
}
