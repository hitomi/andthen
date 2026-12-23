//! Resolve a frozen page, a specific timeline preview, or an exact paste.
//! No host callback can change the record between ownership checks and
//! payload resolution. All returned buffers are independent of SQLite.
use super::{INVALID, Result};
#[path = "frame.rs"]
mod frame;
use andthen_core::input::clipboard::control::Entry;
use andthen_storage::{documents::Catalog, live::Live};
pub use frame::ClipboardFrame;
use frame::Moment;
use serde::Deserialize;
use uuid::Uuid;

const UNAVAILABLE: i32 = -601;
const BAD_FORMAT: i32 = -602;
pub(in crate::input) const EVENT_PAGE: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Cards,
    Preview,
    Caption,
    Paste,
    Peek,
}

#[derive(Deserialize)]
struct Identity<'a> {
    id: &'a str,
    kind: &'a str,
    version: i64,
    #[serde(rename = "imageID")]
    image: Option<&'a str>,
    created: f64,
    text: String,
    favorite: bool,
    source: Option<String>,
    ocr: Option<String>,
    #[serde(rename = "filePaths")]
    files: Vec<String>,
    #[serde(rename = "searchTerms")]
    terms: Vec<String>,
}

#[derive(Default)]
struct Output {
    id: [u8; 16],
    version: i64,
    created: f64,
    text: String,
    favorite: bool,
    source: Option<String>,
    ocr: Option<String>,
    digest: Option<String>,
    files: Vec<String>,
    dimensions: Option<String>,
    used: f64,
    pinned: Option<f64>,
    thumbnail: Option<Vec<u8>>,
    metadata: Option<Vec<u8>>,
    markup: Option<Vec<u8>>,
    events: Vec<Moment>,
    total: usize,
    offset: usize,
    chosen: Option<usize>,
    rich: Option<Vec<u8>>,
    missing: bool,
    image: Option<Vec<u8>>,
}

/// Read only metadata until the chosen event is known. A request for a
/// particular event must never fall back to another copy.
fn events(
    db: &Catalog<'_>,
    id: &str,
    mode: Mode,
    entry: Entry,
    output: &mut Output,
) -> Result<bool> {
    let specific = entry.has_event.then(|| {
        Uuid::from_bytes(entry.event)
            .to_string()
            .to_ascii_uppercase()
    });
    if specific.is_none() && mode == Mode::Caption {
        return Ok(true);
    }
    let mut chosen = None;
    let mut rich = false;
    let mut accept = |key: &[u8], data: &[u8]| {
        let event: Moment = serde_json::from_slice(data).map_err(|_| INVALID)?;
        if event.id.as_bytes() != key {
            return Err(INVALID);
        }
        if chosen.is_none()
            && event.action == "copy"
            && specific.as_deref().is_none_or(|s| s == event.id)
        {
            chosen = Some(event.id.to_owned());
            rich = event.format.as_deref() == Some("原格式");
            output.chosen = Some(output.events.len());
        }
        if event.action != "copy" && event.action != "paste" {
            return Err(INVALID);
        }
        output.events.push(event);
        Ok(())
    };
    if mode == Mode::Preview {
        output.total = db.history_timeline(id, output.offset, EVENT_PAGE, &mut accept)?;
        if chosen.is_none() {
            // Keep at most one off-page anchor. It is never projected as a
            // row of the current timeline and never changes the page count.
            db.copy_metadata(id, specific.as_deref(), |key, data| {
                let event: Moment = serde_json::from_slice(data).map_err(|_| INVALID)?;
                if event.id.as_bytes() != key || event.action != "copy" {
                    return Err(INVALID);
                }
                chosen = Some(event.id.to_owned());
                rich = event.format.as_deref() == Some("原格式");
                output.chosen = Some(output.events.len());
                output.events.push(event);
                Ok(())
            })?;
        }
    } else {
        db.copy_metadata(id, specific.as_deref(), &mut accept)?;
    }
    let Some(event) = chosen else {
        return Ok(false);
    };
    if matches!(mode, Mode::Caption | Mode::Cards) || (mode == Mode::Paste && entry.plain) {
        return Ok(true);
    }
    let payload = db.copy_payload(id, &event)?;
    output.missing =
        matches!(payload, Some(None)) || ((rich || entry.original) && payload.is_none());
    if output.missing && mode != Mode::Preview {
        return Err(BAD_FORMAT);
    }
    output.rich = payload.flatten();
    Ok(true)
}

fn load(live: &Live, mode: Mode, entries: &[Entry]) -> Result<Vec<Output>> {
    load_at(live, mode, entries, 0)
}
fn load_at(live: &Live, mode: Mode, entries: &[Entry], offset: usize) -> Result<Vec<Output>> {
    let ids = entries
        .iter()
        .map(|e| Uuid::from_bytes(e.id).to_string().to_ascii_uppercase())
        .collect::<Vec<_>>();
    let mut results = Vec::with_capacity(entries.len());
    live.check()?;
    live.read(|db, reserved| {
        db.browse(&ids, false, |index, row| {
            let key = &ids[index];
            let entry = entries[index];
            let identity: Identity = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            if identity.id != key || identity.kind != "clipboard" {
                return Err(INVALID);
            }
            if !matches!(mode, Mode::Cards | Mode::Peek) && entry.version != identity.version {
                return Ok(());
            }
            let mut output = Output {
                offset,
                ..Default::default()
            };
            if !events(&db, key, mode, entry, &mut output)? {
                return Ok(());
            }
            let selected = output.chosen.and_then(|idx| output.events.get(idx));
            let mut current = true;
            if matches!(mode, Mode::Preview | Mode::Paste | Mode::Peek)
                && let Some(digest) = identity.image
            {
                // The card only projects the latest observation. A selected
                // copy must use its own protection, even if it had no seal.
                output.markup = if let Some(event) = selected {
                    let members =
                        db.history_event(Uuid::parse_str(&event.id).map_err(|_| INVALID)?)?;
                    let [reference] = members.as_slice() else {
                        return Err(INVALID);
                    };
                    if db.clipboard_owner(&event.id)? != Some(entry.id) {
                        return Err(INVALID);
                    }
                    let revision = db.read_revision(*reference)?.ok_or(INVALID)?;
                    if revision.rendered.as_deref() != Some(digest) {
                        return Err(INVALID);
                    }
                    current = revision.current
                        && db.history_latest(Uuid::from_bytes(entry.id))?
                            == Some(Uuid::parse_str(&event.id).map_err(|_| INVALID)?);
                    revision.markup
                } else {
                    row.markup.map(<[u8]>::to_vec)
                };
                if let Some(mask) = output.markup.as_deref() {
                    super::masks::validate(mask)?
                }
                if mode != Mode::Preview {
                    output.image = Some(
                        db.original_for_paste(live.root(), digest, reserved)?
                            .ok_or(UNAVAILABLE)?,
                    );
                }
            }
            output.id = entry.id;
            output.version = identity.version;
            output.created = identity.created;
            output.favorite = identity.favorite;
            output.digest = identity.image.map(str::to_owned);
            output.files = identity.files;
            output.dimensions = identity.terms.into_iter().next();
            output.source = selected.map_or(identity.source, |event| event.app.clone());
            output.text =
                if matches!(mode, Mode::Cards | Mode::Caption) && identity.text.len() > 1024 {
                    identity.text.chars().take(1025).collect()
                } else {
                    identity.text
                };
            if current && matches!(mode, Mode::Preview | Mode::Peek) {
                output.ocr = identity.ocr;
            }
            output.used = row.used;
            output.pinned = row.pinned;
            if matches!(mode, Mode::Cards | Mode::Preview | Mode::Peek) {
                output.thumbnail = row.thumbnail.map(<[u8]>::to_vec);
            }
            if mode == Mode::Preview && !output.files.is_empty() {
                output.metadata = row.metadata.map(<[u8]>::to_vec);
            }
            results.push(output);
            Ok(())
        })
    })?;
    Ok(results)
}

pub(in crate::input) fn timeline(
    session: u64,
    entry: Entry,
    offset: usize,
) -> Result<(Entry, std::sync::Arc<ClipboardFrame>)> {
    let live = crate::workspace::CatalogSession::resolve(session).ok_or(INVALID)?;
    let row = load_at(&live, Mode::Preview, &[entry], offset)?
        .pop()
        .ok_or(-14)?;
    Ok((row.descriptor()?, row.project(session, true)))
}

pub(in crate::input) fn display(
    session: u64,
    entries: &[Entry],
    detail: bool,
) -> Result<Vec<(Entry, std::sync::Arc<ClipboardFrame>)>> {
    let live = crate::workspace::CatalogSession::resolve(session).ok_or(INVALID)?;
    load(
        &live,
        if detail { Mode::Preview } else { Mode::Cards },
        entries,
    )?
    .into_iter()
    .map(|row| Ok((row.descriptor()?, row.project(session, detail))))
    .collect()
}

pub(in crate::input) fn caption(
    session: u64,
    entry: Entry,
) -> Result<std::sync::Arc<ClipboardFrame>> {
    let live = crate::workspace::CatalogSession::resolve(session).ok_or(INVALID)?;
    let row = load(&live, Mode::Caption, &[entry])?.pop().ok_or(-14)?;
    Ok(row.project(session, false))
}

pub(in crate::input) fn peek(
    session: u64,
    observation: andthen_storage::clipboard::index::Observation,
) -> Result<std::sync::Arc<ClipboardFrame>> {
    let live = crate::workspace::CatalogSession::resolve(session).ok_or(INVALID)?;
    let entry = Entry {
        id: observation.entry,
        version: 0,
        event: observation.event,
        has_event: true,
        plain: false,
        original: false,
    };
    let row = load(&live, Mode::Peek, &[entry])?.pop().ok_or(-14)?;
    Ok(row.project(session, true))
}

/// A deferred image request borrows only its own immutable lease. Explicit
/// paste and caption requests otherwise use the active owner on the UI thread.
pub(in crate::input) fn delivery(
    session: u64,
    entry: Entry,
    encode: fn(&[u8]) -> Option<Vec<u8>>,
) -> Result<crate::pages::delivery::media::Output> {
    let live = crate::workspace::CatalogSession::resolve(session).ok_or(-14)?;
    let row = load(&live, Mode::Paste, &[entry])?.pop().ok_or(-14)?;
    if row
        .chosen
        .and_then(|n| row.events.get(n))
        .and_then(|v| v.format.as_deref())
        == Some("多项")
    {
        return Err(BAD_FORMAT);
    }
    let mut value = crate::pages::delivery::media::Output {
        id: Uuid::from_bytes(row.id),
        version: row.version,
        rich: row.rich,
        text: Some(row.text),
        composite: row.image.unwrap_or_default(),
        files: row.files,
        markup: row.markup,
        log_copy: true,
        history_event: row
            .chosen
            .and_then(|i| Uuid::parse_str(&row.events[i].id).ok()),
        ..Default::default()
    };
    normalize(&mut value, encode)?;
    Ok(value)
}

/// Keep original encodings in the archive. The protected fingerprint must
/// identify the actual bytes sent to the clipboard, including converted TIFF.
pub(in crate::input) fn normalize(
    value: &mut crate::pages::delivery::media::Output,
    encode: fn(&[u8]) -> Option<Vec<u8>>,
) -> Result<Option<Vec<u8>>> {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if value.composite.is_empty() {
        return if value.files.is_empty() && value.text.as_ref().is_none_or(String::is_empty) {
            Err(BAD_FORMAT)
        } else {
            Ok(None)
        };
    }
    let original = if value.composite.starts_with(PNG) {
        None
    } else {
        let converted = encode(&value.composite)
            .filter(|buf| buf.starts_with(PNG))
            .ok_or(UNAVAILABLE)?;
        Some(std::mem::replace(&mut value.composite, converted))
    };
    if let Some(masks) = &value.markup {
        super::masks::validate(masks)?;
        value.protected_key = Some(andthen_storage::clipboard::index::match_key(
            "",
            Some(&value.composite),
            None,
        )?);
    }
    Ok(original)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::archive::{Content, Delivery, Details, tests::setup};
    fn entry(owner: &str, event: Option<&str>) -> Entry {
        Entry {
            id: Uuid::parse_str(owner).unwrap().into_bytes(),
            event: event.map_or([0; 16], |id| Uuid::parse_str(id).unwrap().into_bytes()),
            version: 1,
            has_event: event.is_some(),
            plain: false,
            original: false,
        }
    }

    #[test]
    fn a_page_lists_only_requested_copy_and_preview_materializes_one_payload() {
        let (_root, db) = setup();
        let first = crate::library::new_record_id();
        let content = Content {
            text: "同一内容",
            rich: Some(b"old"),
            details: Details {
                source: Some("甲".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let owner = content.save(&db, first.clone(), 100.).unwrap();
        let next = Content {
            text: content.text,
            rich: Some(b"new"),
            details: Details {
                source: Some("乙".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(next.publish(&db).unwrap(), owner);
        Delivery {
            owner: &owner,
            event: Some(Uuid::parse_str(&first).unwrap()),
            version: 1,
            pasted: true,
            target: Some("丙"),
            format: "原格式",
            rich: None,
        }
        .publish(&db)
        .unwrap();
        let plan = entry(&owner, Some(&first));
        let latest = entry(&owner, None);
        let cards = load(&db, Mode::Cards, &[plan, latest]).unwrap();
        assert_eq!(cards.len(), 2);
        for (row, source) in cards.iter().zip(["甲", "乙"]) {
            assert_eq!(row.events.len(), 1);
            assert_eq!(row.events[0].app.as_deref(), Some(source));
            assert!(row.rich.is_none());
        }
        let preview = load(&db, Mode::Preview, &[plan]).unwrap().pop().unwrap();
        assert_eq!(preview.events.len(), 3);
        assert_eq!(preview.chosen, Some(2));
        assert_eq!(preview.rich.as_deref(), Some(b"old".as_slice()));
        assert_eq!(
            load(&db, Mode::Peek, &[latest]).unwrap()[0].rich.as_deref(),
            Some(b"new".as_slice())
        );
        assert_eq!(
            load(&db, Mode::Paste, &[plan]).unwrap()[0].rich.as_deref(),
            Some(b"old".as_slice())
        );
        assert!(
            load(
                &db,
                Mode::Paste,
                &[Entry {
                    plain: true,
                    ..plan
                }]
            )
            .unwrap()[0]
                .rich
                .is_none()
        );
        for invalid in [
            Entry { version: 2, ..plan },
            Entry {
                event: [7; 16],
                ..plan
            },
        ] {
            for mode in [Mode::Paste, Mode::Preview, Mode::Caption] {
                assert!(load(&db, mode, &[invalid]).unwrap().is_empty());
            }
        }
    }

    #[test]
    fn a_missing_volume_blocks_delivery_but_not_selection_or_skip_validation() {
        let (root, db) = setup();
        let bytes = b"synthetic pixels";
        let owner = Content {
            image: Some(bytes),
            ..Default::default()
        }
        .publish(&db)
        .unwrap();
        let request = entry(&owner, None);
        assert_eq!(
            load(&db, Mode::Paste, &[request]).unwrap()[0]
                .image
                .as_deref(),
            Some(bytes.as_slice())
        );
        std::fs::rename(root.0.join("Images-0001.sqlite"), root.0.join("offline")).unwrap();
        assert!(matches!(
            load(&db, Mode::Peek, &[request]),
            Err(UNAVAILABLE)
        ));
        for mode in [Mode::Caption, Mode::Cards, Mode::Preview] {
            assert_eq!(load(&db, mode, &[request]).unwrap().len(), 1);
        }
    }

    #[test]
    fn choosing_an_older_image_uses_only_its_own_seal() {
        use crate::input::archive::{REFERENCE, encode_seal};
        use crate::workspace::DesktopWorkspace;
        let (_root, db) = setup();
        let _workspace = DesktopWorkspace::isolated(db.clone());
        let left = encode_seal(&[andthen_core::Rect::new(0., 0., 0.3, 0.4)]).unwrap();
        let right = encode_seal(&[andthen_core::Rect::new(0.6, 0., 0.3, 0.4)]).unwrap();
        let mut events = vec![];
        for (stamp, mask) in [(1., Some(left)), (2., Some(right)), (3., None)] {
            let id = crate::library::new_record_id();
            let owner = Content {
                image: Some(b"same"),
                masks: mask.as_deref(),
                ..Default::default()
            }
            .save(&db, id.clone(), stamp + REFERENCE)
            .unwrap();
            events.push((owner, id, mask));
        }
        for (owner, id, mask) in &events {
            assert_eq!(owner, &events[0].0);
            let plan = Entry {
                version: 3,
                ..entry(owner, Some(id))
            };
            for mode in [Mode::Preview, Mode::Paste] {
                let value = load(&db, mode, &[plan]).unwrap().pop().unwrap();
                assert_eq!(&value.markup, mask);
            }
            let (_, frame) = timeline(DesktopWorkspace::worker_token().unwrap(), plan, 0).unwrap();
            let token = frame.retain();
            let shot = ClipboardFrame::picture_job(token).unwrap()().unwrap();
            ClipboardFrame::retire(token);
            for _ in 0..2 {
                shot.recognize(|pixels, seal| {
                    assert_eq!(pixels.as_ref(), b"same");
                    assert_eq!(seal.as_deref(), mask.as_deref());
                })
                .unwrap();
            }
        }
    }
}
