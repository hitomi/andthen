//! Pin records keep the frequently updated layout separate from the markup
//! and the immutable, shared base. The host owns the lock and connection.
//! Direct commits join its transaction. Outbox calls open one per window.
use crate::{
    Request, catalog,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};

const STATE: &str = "pin-state";
const COPY: &str = "pin-document";
const BASE: &str = "pin-base";
const LINK: &str = "pin-base-ref";

fn write(
    db: &Database,
    namespace: &str,
    key: &str,
    value: Option<&[u8]>,
    request: &Request,
) -> Result<()> {
    if let Some(bytes) = value {
        db.run(c"INSERT INTO preferences(namespace,key,value) VALUES(?,?,?)
            ON CONFLICT(namespace,key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value",
               &[Text(namespace),Text(key),Blob(bytes)])?;
    } else {
        db.run(
            c"DELETE FROM preferences WHERE namespace=? AND key=?",
            &[Text(namespace), Text(key)],
        )?;
    }
    // Preserve LibraryStore.setValues' owner cleanup for older databases.
    let owner = format!("kv:{}:{namespace}:{key}", namespace.len());
    catalog::references(db, &[Text(&owner)], request)
}

fn set_base(
    db: &Database,
    key: &str,
    next: Option<(&str, &[u8])>,
    request: &Request,
) -> Result<()> {
    let mut previous = None;
    db.query(
        c"SELECT value FROM preferences WHERE namespace=? AND key=?",
        &[Text(LINK), Text(key)],
        |row| {
            previous = Some(row.bytes(0)?.to_vec());
            Ok(())
        },
    )?;
    if let Some((hash, bytes)) = next {
        // Do not materialize a second full-resolution copy on the host.
        // An existing but damaged base is repaired by a fresh document save.
        let mut identical = false;
        db.query(
            c"SELECT value FROM preferences WHERE namespace=? AND key=?",
            &[Text(BASE), Text(hash)],
            |row| {
                identical = row.bytes(0)? == bytes;
                Ok(())
            },
        )?;
        if !identical {
            write(db, BASE, hash, Some(bytes), request)?;
        }
    }
    let digest = next.map(|(hash, _)| hash.as_bytes());
    if previous.as_deref() == digest {
        return Ok(());
    }
    write(db, LINK, key, digest, request)?;
    let Some(old) = previous else { return Ok(()) };
    let Ok(hash) = std::str::from_utf8(&old) else {
        return Ok(());
    };
    let mut shared = false;
    db.query(
        c"SELECT 1 FROM preferences WHERE namespace=? AND value=? LIMIT 1",
        &[Text(LINK), Blob(&old)],
        |_| {
            shared = true;
            Ok(())
        },
    )?;
    if !shared {
        write(db, BASE, hash, None, request)?;
    }
    Ok(())
}

fn commit(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    match args {
        [Text(key), Blob(state)] => write(db, STATE, key, Some(state), request),
        [Text(key), Blob(state), Blob(copy), Text(hash), Blob(base)] => {
            write(db, STATE, key, Some(state), request)?;
            write(db, COPY, key, Some(copy), request)?;
            set_base(db, key, Some((hash, base)), request)
        }
        [Text(key), Null] => {
            write(db, STATE, key, None, request)?;
            write(db, COPY, key, None, request)?;
            set_base(db, key, None, request)
        }
        _ => Err(INVALID_ARGUMENT),
    }
}

// Successful writes borrow the host's encoded bytes. Only a failed commit
// materialises an owned retry. The outbox is scoped to one recovery owner,
// never persisted and never shared between libraries.
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub struct Outbox(BTreeMap<String, Change<'static>>);

struct Document<'a> {
    copy: Cow<'a, [u8]>,
    hash: Cow<'a, str>,
    base: Cow<'a, [u8]>,
}

enum Change<'a> {
    Save {
        source: Option<Cow<'a, str>>,
        state: Cow<'a, [u8]>,
        document: Option<Document<'a>>,
    },
    Remove,
}

impl Change<'_> {
    fn persist(&self, db: &Database, key: &str, request: &Request) -> Result<()> {
        db.transaction(|| match self {
            Self::Save {
                state,
                document: Some(d),
                ..
            } => commit(
                db,
                &[
                    Text(key),
                    Blob(state),
                    Blob(&d.copy),
                    Text(&d.hash),
                    Blob(&d.base),
                ],
                request,
            ),
            Self::Save { state, .. } => commit(db, &[Text(key), Blob(state)], request),
            Self::Remove => commit(db, &[Text(key), Null], request),
        })
    }

    fn into_owned(self) -> Change<'static> {
        match self {
            Self::Save {
                source,
                state,
                document,
            } => Change::Save {
                source: source.map(|x| Cow::Owned(x.into_owned())),
                state: Cow::Owned(state.into_owned()),
                document: document.map(|d| Document {
                    copy: Cow::Owned(d.copy.into_owned()),
                    hash: Cow::Owned(d.hash.into_owned()),
                    base: Cow::Owned(d.base.into_owned()),
                }),
            },
            Self::Remove => Change::Remove,
        }
    }
}

impl Outbox {
    fn submit(&mut self, db: &Database, args: &[Value], request: &Request) -> Result<()> {
        let (key, change) = match args {
            [Text(key), Null] => (*key, Change::Remove),
            [Text(key), source, Blob(state), tail @ ..] => {
                let source = match source {
                    Text(id) => Some(Cow::Borrowed(*id)),
                    Null => None,
                    _ => return Err(INVALID_ARGUMENT),
                };
                let document = match tail {
                    [Blob(copy), Text(hash), Blob(base)] => Some(Document {
                        copy: Cow::Borrowed(*copy),
                        hash: Cow::Borrowed(*hash),
                        base: Cow::Borrowed(*base),
                    }),
                    // Moving a window after a failed edit must still publish
                    // the latest edited document with the new layout.
                    [] => match self.0.remove(*key) {
                        Some(Change::Save { document, .. }) => document,
                        _ => None,
                    },
                    _ => return Err(INVALID_ARGUMENT),
                };
                (
                    *key,
                    Change::Save {
                        source,
                        state: Cow::Borrowed(*state),
                        document,
                    },
                )
            }
            _ => return Err(INVALID_ARGUMENT),
        };
        let result = change.persist(db, key, request);
        if result.is_err() {
            self.0.insert(key.to_owned(), change.into_owned());
        } else {
            self.0.remove(key);
        }
        result
    }

    fn retry(
        &mut self,
        db: &Database,
        filtered: bool,
        args: &[Value],
        request: &Request,
    ) -> Result<()> {
        let ids = args
            .iter()
            .map(|arg| match arg {
                Text(id) => Ok(*id),
                _ => Err(INVALID_ARGUMENT),
            })
            .collect::<Result<HashSet<_>>>()?;
        let mut first_error = None;
        self.0.retain(|key, change| {
            if filtered && !matches!(change, Change::Save { source: Some(id), .. } if ids.contains(id.as_ref())) {
                return true;
            }
            // One transaction per pin. A corrupted sibling cannot prevent a
            // successful close or a checkpoint of unrelated content.
            if let Err(status) = change.persist(db, key, request) {
                first_error.get_or_insert(status);
                return true;
            }
            false
        });
        first_error.map_or(Ok(()), Err)
    }
}

use crate::documents::Catalog;

pub fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    crate::media::hex(&Sha256::digest(bytes))
}

pub struct Attachment<'a> {
    pub encoded: &'a [u8],
    pub digest: &'a str,
    pub original: &'a [u8],
}

impl Outbox {
    pub fn forget(&mut self, catalog: &Catalog<'_>, id: &str) -> Result<()> {
        self.submit(catalog.0, &[Text(id), Null], &Request::silent())
    }

    pub fn drain(&mut self, catalog: &Catalog<'_>, sources: Option<&[String]>) -> Result<()> {
        let filter = sources
            .unwrap_or_default()
            .iter()
            .map(|s| Text(s))
            .collect::<Vec<_>>();
        self.retry(catalog.0, sources.is_some(), &filter, &Request::silent())
    }

    pub fn save(
        &mut self,
        catalog: &Catalog<'_>,
        id: &str,
        source: Option<&str>,
        state: &[u8],
        image: Option<Attachment<'_>>,
    ) -> Result<()> {
        let mut fields = vec![Text(id), source.map_or(Null, Text), Blob(state)];
        if let Some(image) = image {
            fields.extend([
                Blob(image.encoded),
                Text(image.digest),
                Blob(image.original),
            ]);
        }
        self.submit(catalog.0, &fields, &Request::silent())
    }
}

pub struct Instance {
    pub key: Vec<u8>,
    pub state: Vec<u8>,
    pub copy: Vec<u8>,
    pub link: Vec<u8>,
}

#[derive(Default)]
pub struct Snapshot {
    pub bases: BTreeMap<Vec<u8>, Vec<u8>>,
    pub instances: Vec<Instance>,
}

impl Catalog<'_> {
    /// Read shared pixels once, independently of the number of instances.
    /// Hashes, decoding and window creation all happen after releasing SQLite.
    pub fn pin_snapshot(&self) -> Result<Snapshot> {
        let mut saved = Snapshot::default();
        self.0.query(
            c"SELECT b.key,b.value FROM preferences b WHERE b.namespace=? AND b.key IN (
            SELECT CAST(r.value AS TEXT) FROM preferences r
            JOIN preferences s ON s.namespace=? AND s.key=r.key
            JOIN preferences c ON c.namespace=? AND c.key=r.key WHERE r.namespace=?)",
            &[Text(BASE), Text(STATE), Text(COPY), Text(LINK)],
            |row| {
                saved
                    .bases
                    .insert(row.bytes(0)?.to_vec(), row.bytes(1)?.to_vec());
                Ok(())
            },
        )?;
        self.0.query(
            c"SELECT s.key,s.value,c.value,r.value FROM preferences s
             LEFT JOIN preferences c ON c.namespace=? AND c.key=s.key
             LEFT JOIN preferences r ON r.namespace=? AND r.key=s.key
             WHERE s.namespace=? ORDER BY s.key",
            &[Text(COPY), Text(LINK), Text(STATE)],
            |row| {
                saved.instances.push(Instance {
                    key: row.bytes(0)?.to_vec(),
                    state: row.bytes(1)?.to_vec(),
                    copy: row.bytes(2)?.to_vec(),
                    link: row.bytes(3)?.to_vec(),
                });
                Ok(())
            },
        )?;
        Ok(saved)
    }
}
