//! The page owns action payloads as well as cards. The reader uses its own
//! date formatter and media probe. No SQL pointer escapes a row.
use super::{Id, Query, Read};
use andthen_core::browse::query::{Decision, Row, Stamp};
use andthen_storage::content::{Boundary, Chapter, HitPage, Query as Search, Scope};
use andthen_storage::documents::{BrowseRecord, Catalog};
use andthen_storage::media::overview::{Availability, VolumeProbe};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

pub(super) type Matches = HashMap<Id, Vec<andthen_storage::content::Hit>>;
#[derive(Default, Clone)]
pub struct Frame {
    pub(super) matches: Arc<Matches>,
    pub(super) positions: HashMap<Id, usize>,
    pub(super) more: bool,
    pub(super) newer: bool,
    pub(super) expanded: Vec<Expanded>,
    pub(super) volumes: HashMap<Id, bool>,
    pub cards: Vec<Arc<Card>>,
}

#[derive(Clone)]
pub(super) struct Expanded {
    pub key: Id,
    pub offset: usize,
    pub more: bool,
    pub hits: Vec<andthen_storage::content::Hit>,
}

impl Frame {
    pub fn hits(&self, id: &Id) -> &[andthen_storage::content::Hit] {
        self.expanded
            .iter()
            .find(|e| e.key == *id)
            .map(|e| e.hits.as_slice())
            .or_else(|| self.matches.get(id).map(Vec::as_slice))
            .unwrap_or_default()
    }
    pub fn contains(&self, id: &Uuid) -> bool {
        self.positions.contains_key(id.as_bytes())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Title {
    Text(String),
    Image,
    Untitled,
}
impl Title {
    pub fn note(text: &str, title: &str) -> Self {
        if text.is_empty() && title.is_empty() {
            Self::Untitled
        } else {
            Self::text(if text.is_empty() { title } else { text })
        }
    }
    fn text(value: &str) -> Self {
        Self::Text(value.graphemes(true).take(360).collect())
    }
}

pub struct Card {
    pub key: [u8; 16],
    pub id: String,
    pub kind: String,
    pub title: Title,
    pub subtitle: String,
    pub favorite: bool,
    pub version: i64,
    pub picture: bool,
    pub files: bool,
    pub offline: bool,
    pub video: bool,
    pub day: String,
    pub time: String,
    pub thumbnail: Option<Arc<Vec<u8>>>,
    pub payload: Payload,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body<'a> {
    id: String,
    kind: String,
    #[serde(borrow)]
    title: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    text: std::borrow::Cow<'a, str>,
    source: Option<String>,
    created: f64,
    #[serde(rename = "originalID")]
    original: Option<String>,
    tags: Vec<String>,
    attachments: Vec<String>,
    favorite: bool,
    version: i64,
    #[serde(rename = "imageID")]
    image: Option<String>,
    file_paths: Vec<String>,
    search_terms: Vec<String>,
    #[serde(borrow)]
    ocr: Option<std::borrow::Cow<'a, str>>,
}

impl Body<'_> {
    fn preview(&self) -> Title {
        if !self.file_paths.is_empty() {
            // A file clipboard can carry an absolute path as fallback text.
            let names = self
                .file_paths
                .iter()
                .take(3)
                .map(|p| {
                    p.trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join("、");
            return Title::text(&names);
        }
        if self.image.is_some() || self.kind == "recording" {
            if self.kind == "clipboard" {
                return self
                    .search_terms
                    .first()
                    .map_or(Title::Image, |v| Title::text(v));
            }
            if !self.title.is_empty() {
                return Title::text(&self.title);
            }
            if self.text.is_empty() {
                return Title::Untitled;
            }
            return Title::Text(self.text.graphemes(true).take(75).collect());
        }
        if self.kind == "clipboard" {
            Title::text(&self.text)
        } else {
            Title::note(&self.text, &self.title)
        }
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(crate) struct Volume {
    pub(crate) number: i64,
    pub(crate) online: bool,
}

pub(crate) enum PageVolume {
    Native(VolumeProbe),
    Checked(Volume),
}

impl PageVolume {
    pub(crate) fn inspect(&mut self) -> Option<Volume> {
        let status = match self {
            Self::Checked(volume) => return Some(*volume),
            Self::Native(probe) => {
                let (number, state) = probe.inspect();
                Volume {
                    number,
                    online: state == Availability::Online,
                }
            }
        };
        *self = Self::Checked(status);
        Some(status)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LocalizeDate {
    pub(super) format: fn(f64) -> (String, String),
    pub(super) movie: fn(&str) -> bool,
}

type Result<T> = std::result::Result<T, i32>;
const DAMAGED: i32 = -2;
const INTERRUPTED: i32 = 9;
const REFERENCE_EPOCH: f64 = 978_307_200.;
pub(crate) const KINDS: [&str; 7] = [
    "",
    "capture",
    "clipboard",
    "note",
    "recording",
    "conversation",
    "content",
];

/// The image section contains every image. The "Screenshots" filter and
/// deletion scope refer only to direct captures, never to the row encoding.
pub(crate) fn filter_kind(scope: i32) -> Option<&'static str> {
    match *KINDS.get(usize::try_from(scope).ok()?)? {
        "capture" => Some("screenshot"),
        other => Some(other),
    }
}

/// Each read owns its store until the worker releases it.
pub(crate) struct Adapter {
    pub(crate) store: Arc<andthen_storage::live::Live>,
    pub(crate) cancelled: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) source: String,
    pub(crate) tag: String,
    pub(crate) localize: Option<LocalizeDate>,
}

impl Adapter {
    pub(super) fn current_volumes(&self, frame: &Frame) -> bool {
        frame.volumes.iter().all(|(key, online)| {
            let id = Uuid::from_bytes(*key).to_string().to_ascii_uppercase();
            self.store
                .read(|db, reserved| db.volume_probe(&id, reserved.contains(key)))
                .is_ok_and(|probe| (probe.inspect().1 == Availability::Online) == *online)
        })
    }
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn catalog(&self, visit: impl FnOnce(Catalog<'_>) -> Result<()>) -> bool {
        self.store.read(|catalog, _| visit(catalog)).is_ok()
    }

    pub(crate) fn locations(
        &self,
        digests: &[String],
        volumes: &mut HashMap<Id, PageVolume>,
    ) -> Option<Vec<Vec<Id>>> {
        use std::collections::hash_map::Entry;
        let mut copies = Vec::with_capacity(digests.len());
        self.store
            .read(|db, reserved| {
                for digest in digests {
                    if self.cancelled() {
                        return Err(INTERRUPTED);
                    }
                    let mut keys = Vec::new();
                    for id in db.volume_locations(digest)? {
                        let key = parse(&id)?;
                        let status = match volumes.entry(key) {
                            Entry::Occupied(entry) => entry.into_mut(),
                            Entry::Vacant(entry) => entry.insert(PageVolume::Native(
                                db.volume_probe(&id, reserved.contains(&key))?,
                            )),
                        };
                        keys.push(key);
                        if matches!(status, PageVolume::Checked(v) if v.online) {
                            break;
                        }
                    }
                    copies.push(keys);
                }
                Ok(())
            })
            .ok()?;
        Some(copies)
    }

    fn search<'a>(&'a self, read: &'a Read) -> Option<(Search<'a>, Chapter<'a>)> {
        let query = read.query;
        let kind = filter_kind(query.expected)?;
        let verify = !andthen_core::search::normalize(&read.needle).is_empty();
        let search = Search {
            text: &read.needle,
            scope: if read.retained {
                Scope::Retained
            } else {
                Scope::Current
            },
            app: (verify && query.source).then_some(self.source.as_str()),
            from: (verify && query.by_date).then_some(query.lower + REFERENCE_EPOCH),
            until: (verify && query.by_date).then_some(query.upper + REFERENCE_EPOCH),
            ..Default::default()
        };
        Some((
            search,
            Chapter {
                category: kind,
                recent: read.conversations && matches!(kind, "conversation" | "clipboard"),
                images: query.images_only || query.online != 0,
            },
        ))
    }
    fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(INTERRUPTED)
        } else {
            Ok(())
        }
    }
    pub(super) fn page(
        &self,
        read: &Read,
        edge: Boundary,
        limit: usize,
    ) -> Option<(Vec<Id>, Matches)> {
        let (search, chapter) = self.search(read)?;
        let mut keys = vec![];
        let mut hits = Matches::new();
        self.catalog(|db| {
            for group in db.chapter_page(&search, chapter, edge, limit, || self.check())? {
                let key = group.owner.into_bytes();
                keys.push(key);
                if let Some(first) = group.first {
                    hits.insert(key, vec![first]);
                }
            }
            Ok(())
        })
        .then_some((keys, hits))
    }
    pub(super) fn group(&self, read: &Read, key: Id, offset: usize) -> Option<HitPage> {
        let (search, chapter) = self.search(read)?;
        let mut page = None;
        self.catalog(|db| {
            page = Some(db.group_hits(
                &search,
                chapter,
                Uuid::from_bytes(key),
                offset,
                super::HITS,
                || self.check(),
            )?);
            Ok(())
        });
        page
    }
    fn source_matches(&self, app: Option<&str>) -> bool {
        app.is_some_and(|v| andthen_core::search::normalize(v).contains(self.source.as_str()))
    }
}

fn parse(id: &str) -> Result<Id> {
    Uuid::parse_str(id)
        .map(Uuid::into_bytes)
        .map_err(|_| DAMAGED)
}

#[derive(Deserialize)]
struct CopyMetadata {
    id: Uuid,
    date: f64,
    app: Option<String>,
}
#[derive(Deserialize)]
struct Chat {
    id: String,
    turns: Vec<Turn>,
}
#[derive(Deserialize)]
struct Turn {
    status: String,
}

#[derive(Default)]
pub struct Payload {
    pub(crate) body: Vec<u8>,
    pub(crate) created: f64,
    pub(crate) image: Option<String>,
    pub(crate) recognized: Option<bool>,
    pub(crate) markup: Option<Vec<u8>>,
    metadata: Option<Vec<u8>>,
    pub(super) used: f64,
    pub(crate) copy: Option<Vec<u8>>,
    pub(crate) missing: Vec<i64>,
}

impl Payload {
    pub fn missing(&self) -> &[i64] {
        &self.missing
    }
}

struct Pending {
    card: Card,
    created: f64,
    file: Option<String>,
    tags: Vec<String>,
    digests: Vec<String>,
}

impl Pending {
    fn load(
        record: BrowseRecord<'_>,
        id: &str,
        port: &Adapter,
        query: Query,
    ) -> Result<(Self, Row)> {
        let body: Body = serde_json::from_slice(record.body).map_err(|_| DAMAGED)?;
        if body.id != id {
            return Err(DAMAGED);
        }
        let kind = KINDS
            .iter()
            .position(|&k| k == body.kind && !k.is_empty())
            .ok_or(DAMAGED)?;
        let row = Row {
            stamp: Stamp {
                time: body.created,
                copy: false,
                source_match: query.source && port.source_matches(body.source.as_deref()),
            },
            kind: kind as i32,
            favorite: body.favorite,
            image: body.image.is_some(),
            attachments: body.original.is_some() || !body.attachments.is_empty(),
            ..Row::default()
        };
        let file = if body.kind == "clipboard" && body.file_paths.len() == 1 {
            body.file_paths.first().cloned()
        } else {
            None
        };
        let card = Card {
            payload: Payload {
                body: record.body.to_vec(),
                created: body.created,
                image: body.image.clone(),
                recognized: body.ocr.as_deref().map(|s| !s.is_empty()),
                markup: record.markup.map(<[u8]>::to_vec),
                metadata: record.metadata.map(<[u8]>::to_vec),
                used: record.used,
                ..Default::default()
            },
            key: parse(&body.id)?,
            title: body.preview(),
            id: body.id,
            kind: body.kind,
            subtitle: body.source.unwrap_or_default(),
            picture: row.image,
            files: !body.file_paths.is_empty(),
            favorite: row.favorite,
            version: body.version,
            video: false,
            offline: false,
            day: String::new(),
            time: String::new(),
            thumbnail: record
                .thumbnail
                .filter(|v| !v.is_empty())
                .map(|v| Arc::new(v.to_vec())),
        };
        let mut digests = body.attachments;
        digests.extend(body.image);
        digests.extend(body.original);
        digests.sort_unstable();
        digests.dedup();
        Ok((
            Self {
                card,
                created: body.created,
                file,
                tags: body.tags,
                digests,
            },
            row,
        ))
    }
    fn details(&self, row: &mut Row, port: &Adapter, query: Query, status: &str) {
        row.details_loaded = true;
        row.tag_match = query.tag
            && self
                .tags
                .iter()
                .any(|name| andthen_core::search::normalize(name).contains(port.tag.as_str()));
        if query.status && self.card.kind == "conversation" {
            row.status_match = self
                .card
                .payload
                .metadata
                .as_deref()
                .and_then(|data| serde_json::from_slice::<Chat>(data).ok())
                .is_some_and(|chat| {
                    parse(&chat.id) == Ok(self.card.key)
                        && chat.turns.iter().any(|t| t.status == status)
                });
        }
    }
    fn timeline(
        &mut self,
        port: &Adapter,
        query: Query,
        row: &mut Row,
        matched: Option<Uuid>,
    ) -> bool {
        // The JSON body is relative to 2001. The indexed stamp is UNIX.
        let dates = query
            .by_date
            .then_some((query.lower + REFERENCE_EPOCH, query.upper + REFERENCE_EPOCH));
        port.catalog(|db| {
            let mut stamp = None;
            let history = db.page_copy(&self.card.id, dates, |bytes| {
                if port.cancelled() {
                    return Err(INTERRUPTED);
                }
                let event: CopyMetadata = serde_json::from_slice(bytes).map_err(|_| DAMAGED)?;
                if matched.is_some_and(|id| id != event.id)
                    || query.source && !port.source_matches(event.app.as_deref())
                {
                    return Ok(false);
                }
                self.card.subtitle = event.app.unwrap_or_default();
                self.card.payload.copy = Some(bytes.to_vec());
                stamp = Some(Stamp {
                    time: event.date,
                    copy: true,
                    source_match: true,
                });
                Ok(true)
            })?;
            // Paste-only timelines are still visible when no event filter
            // was requested. A restricted view cannot infer a copy.
            row.set_copy(stamp, history && (query.source || query.by_date));
            Ok(())
        })
    }
    fn availability(
        &mut self,
        port: &Adapter,
        volumes: &mut HashMap<Id, PageVolume>,
        row: &mut Row,
    ) -> bool {
        let mut missing = BTreeSet::new();
        // A conversation may have thousands of attachments. Bound each
        // lease and release the writer before touching a removable disk.
        for digests in self.digests.chunks(32) {
            let Some(copies) = port.locations(digests, volumes) else {
                return false;
            };
            for ids in copies {
                let mut absent = Vec::new();
                let mut found = false;
                for key in ids {
                    if port.cancelled() {
                        return false;
                    }
                    let Some(volume) = volumes.get_mut(&key).and_then(PageVolume::inspect) else {
                        return false;
                    };
                    if volume.online {
                        found = true;
                        break;
                    }
                    absent.push(volume.number);
                }
                if !found {
                    self.card.offline = true;
                    missing.extend(absent);
                }
            }
        }
        self.card.payload.missing = missing.into_iter().collect();
        row.set_missing(self.card.offline);
        true
    }
    fn localize(&mut self, port: &Adapter, conversations: bool) -> bool {
        let date = if conversations {
            self.card.payload.used - REFERENCE_EPOCH
        } else {
            self.created
        };
        let Some(labels) = port.localize.filter(|_| date.is_finite()) else {
            return false;
        };
        self.card.video = self.card.kind == "recording"
            || (self.card.files && self.file.as_deref().is_some_and(labels.movie));
        (self.card.day, self.card.time) = (labels.format)(date);
        true
    }
}

impl Card {
    pub(super) fn metadata_bytes(&self) -> usize {
        let p = &self.payload;
        std::mem::size_of::<Self>()
            + self.id.capacity()
            + self.kind.capacity()
            + self.subtitle.capacity()
            + self.day.capacity()
            + self.time.capacity()
            + if let Title::Text(s) = &self.title {
                s.capacity()
            } else {
                0
            }
            + p.body.capacity()
            + p.missing.capacity() * 8
            + p.image.as_ref().map_or(0, String::capacity)
            + [&p.markup, &p.metadata, &p.copy]
                .into_iter()
                .map(|v| v.as_ref().map_or(0, Vec::capacity))
                .sum::<usize>()
    }

    pub(crate) fn dates(&self) -> (f64, f64) {
        (self.payload.created, self.payload.used)
    }

    pub(crate) fn timeline_key(&self) -> (u64, String) {
        #[derive(Deserialize)]
        struct Latest {
            id: String,
        }
        (
            self.payload.used.to_bits(),
            self.payload
                .copy
                .as_deref()
                .and_then(|bytes| serde_json::from_slice::<Latest>(bytes).ok())
                .map(|event| event.id)
                .unwrap_or_default(),
        )
    }

    // A shared composite is not an identity: the record may own a different
    // editable base, attachment list, markup, or offline-volume set.
    pub(super) fn same_picture(&self, other: &Self) -> bool {
        self.key == other.key
            && self.version == other.version
            && self.offline == other.offline
            && self.payload.missing == other.payload.missing
            && self.payload.body == other.payload.body
            && self.payload.markup == other.payload.markup
    }
}

impl Adapter {
    pub(super) fn cards(
        &self,
        read: &Read,
        keys: &[Id],
        hits: &Matches,
        observed: &mut HashMap<Id, bool>,
    ) -> Option<(Vec<Arc<Card>>, usize)> {
        self.check().ok()?;
        let ids: Vec<_> = keys
            .iter()
            .map(|key| Uuid::from_bytes(*key).to_string().to_ascii_uppercase())
            .collect();
        // Browse emits rows in key order, skipping missing records. Release
        // the catalog lock before any timeline or removable-volume lookup.
        let mut batch = Vec::with_capacity(keys.len());
        let mut budget = super::PAGE_BYTES;
        let mut consumed = ids.len();
        self.store
            .read(|db, _| {
                db.browse(&ids, false, |slot, record| {
                    self.check()?;
                    // Bound the temporary batch too. The caller resumes at
                    // the first omitted key even if every prior row was filtered.
                    if consumed < ids.len() || (!batch.is_empty() && record.body.len() > budget) {
                        consumed = consumed.min(slot);
                        return Ok(());
                    }
                    let id = ids.get(slot).ok_or(DAMAGED)?;
                    let (pending, row) = Pending::load(record, id, self, read.query)?;
                    if pending.card.kind == "clipboard"
                        && !read.needle.is_empty()
                        && !hits.contains_key(&pending.card.key)
                    {
                        // The card label can belong to a different occurrence.
                        return Ok(());
                    }
                    budget = budget.saturating_sub(pending.card.metadata_bytes());
                    batch.push((pending, row));
                    Ok(())
                })
            })
            .ok()?;
        let mut volumes = HashMap::new();
        let mut cards = Vec::new();
        for (mut record, row) in batch {
            if !self.matches(read.query, row, |need, row| match need {
                Decision::Details => {
                    record.details(row, self, read.query, &read.status);
                    true
                }
                Decision::Matching | Decision::Latest => record.timeline(
                    self,
                    read.query,
                    row,
                    hits.get(&record.card.key)
                        .and_then(|matches| matches.first())
                        .and_then(|hit| hit.event()),
                ),
                Decision::Volumes => record.availability(self, &mut volumes, row),
                _ => false,
            })? {
                continue;
            }
            if !record.localize(self, read.conversations) {
                return None;
            }
            cards.push(Arc::new(record.card));
        }
        for (key, volume) in volumes {
            if let PageVolume::Checked(v) = volume {
                observed.insert(key, v.online);
            }
        }
        Some((cards, consumed))
    }

    pub(super) fn matches(
        &self,
        query: Query,
        mut row: Row,
        mut detail: impl FnMut(Decision, &mut Row) -> bool,
    ) -> Option<bool> {
        // At most one detail, timeline and volume lookup, then a final decision.
        for _ in 0..4 {
            self.check().ok()?;
            match query.evaluate(row) {
                Decision::Keep => return Some(true),
                Decision::Skip => return Some(false),
                need => detail(need, &mut row).then_some(())?,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn previews_hide_file_paths_and_preserve_grapheme_boundaries() {
        let mut row = json!({
            "id":"id","kind":"clipboard","title":"","text":"/private/doc.txt","version":1,
            "created":0,"tags":[],"attachments":[], "filePaths":["/private/doc.txt","/a/图/","/tmp/c","/tmp/d"],
            "searchTerms":[],"favorite":false
        });
        let preview = |body: &serde_json::Value| {
            let raw = body.to_string();
            serde_json::from_str::<Body<'_>>(&raw).unwrap().preview()
        };
        assert_eq!(preview(&row), Title::Text("doc.txt、图、c".into()));
        row["filePaths"] = json!([]);
        row["imageID"] = json!("image");
        assert_eq!(preview(&row), Title::Image);
        row["searchTerms"] = json!(["1920 × 1080"]);
        assert_eq!(preview(&row), Title::Text("1920 × 1080".into()));
        row["imageID"] = json!(null);
        row["text"] = json!("e\u{301}".repeat(361));
        assert_eq!(preview(&row), Title::Text("e\u{301}".repeat(360)));
    }
}
