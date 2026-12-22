//! Persist layout separately from the potentially large image. Hash/encode
//! before entering SQLite, keep no database handles, and only decode a
//! snapshot after the store lock has been released.
use super::{layout::Placement, registry::Key};
pub(super) mod journal;
use andthen_core::{Rect, pins::session::verified_base};
use andthen_storage::pins::{Attachment, Outbox, Snapshot, digest};
use serde::{Deserialize, Serialize};
use serde_bytes::{ByteBuf, Bytes};
use std::collections::HashMap;
use uuid::Uuid;

impl Key {
    pub(in crate::pins) fn name(self) -> String {
        Uuid::from_bytes(self.bytes)
            .hyphenated()
            .to_string()
            .to_ascii_uppercase()
    }
    pub(in crate::pins) fn parse(s: &str) -> Option<Self> {
        let key = Self {
            bytes: *Uuid::parse_str(s).ok()?.as_bytes(),
        };
        (key.name() == s).then_some(key)
    }
}

pub(super) type BoxRect = [[f64; 2]; 2];
pub(super) fn bounds(r: BoxRect) -> Rect {
    Rect::new(r[0][0], r[0][1], r[1][0], r[1][1])
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Contents {
    #[serde(rename = "pinID")]
    owner: String,
    original: usize,
    composite: Option<usize>,
    markup: Option<usize>,
    hashes: Vec<String>,
}

impl Contents {
    fn new(
        owner: &str,
        size: usize,
        hash: &str,
        composite: Option<&[u8]>,
        markup: Option<&[u8]>,
    ) -> Self {
        let mut hashes = vec![hash.to_owned()];
        hashes.extend([composite, markup].into_iter().flatten().map(digest));
        Self {
            owner: owner.into(),
            original: size,
            composite: composite.map(<[u8]>::len),
            markup: markup.map(<[u8]>::len),
            hashes,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document<B> {
    id: String,
    contents: Option<Contents>,
    #[serde(default = "absent", skip_serializing_if = "Option::is_none")]
    original: Option<B>,
    composite: Option<B>,
    markup: Option<B>,
    screen_rect: Option<BoxRect>,
}
fn absent<T>() -> Option<T> {
    None
}

struct Prepared<'a> {
    key: String,
    source: Option<String>,
    state: &'a [u8],
    image: Option<(Vec<u8>, String, &'a [u8])>,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct BytesRef {
    data: *const u8,
    len: usize,
}
impl BytesRef {
    pub fn of(value: &[u8]) -> Self {
        Self {
            data: value.as_ptr(),
            len: value.len(),
        }
    }
    /// A zero-length optional attachment may have a null pointer.
    ///
    /// # Safety
    /// A non-null pointer must be readable for the declared length and
    /// immutable while borrowed. Callback spans expire on return.
    pub unsafe fn optional(&self) -> Option<&[u8]> {
        if self.len == 0 {
            Some(&[])
        } else {
            unsafe { self.read() }
        }
    }

    /// # Safety
    /// The caller must provide a readable, immutable buffer for this borrow.
    pub unsafe fn read(&self) -> Option<&[u8]> {
        if self.data.is_null() || self.len > isize::MAX as usize {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(self.data, self.len) })
    }
}

#[cfg(test)]
#[repr(C)]
pub struct Payload {
    pub(super) id: Key,
    pub(super) source: Key,
    pub(super) document: Key,
    pub(super) state: BytesRef,
    pub(super) base: BytesRef,
    pub(super) composite: BytesRef,
    pub(super) markup: BytesRef,
    pub(super) rect: Rect,
    pub(super) has_source: bool,
    pub(super) image: bool,
    pub(super) has_rect: bool,
    pub(super) has_markup: bool,
}

struct Layers<'a> {
    document: Key,
    original: &'a [u8],
    composite: &'a [u8],
    markup: Option<&'a [u8]>,
    screen: Option<Rect>,
}
impl<'a> Prepared<'a> {
    fn picture(id: Key, source: Option<Key>, state: &'a [u8], photo: Layers<'a>) -> Option<Self> {
        let Layers {
            document,
            original,
            composite,
            markup,
            screen,
        } = photo;
        let key = id.name();
        let composite = (composite != original).then_some(composite);
        let hash = digest(original);
        let doc = Document {
            id: document.name(),
            contents: Some(Contents::new(
                &key,
                original.len(),
                &hash,
                composite,
                markup,
            )),
            original: None,
            composite: composite.map(Bytes::new),
            markup: markup.map(Bytes::new),
            screen_rect: screen.map(|r| [[r.x, r.y], [r.width, r.height]]),
        };
        let mut encoded = Vec::new();
        plist::to_writer_binary(&mut encoded, &doc).ok()?;
        Some(Self {
            key,
            source: source.map(Key::name),
            state,
            image: Some((encoded, hash, original)),
        })
    }
}
#[cfg(test)]
impl Payload {
    unsafe fn prepare(&self) -> Option<Prepared<'_>> {
        let state = unsafe { self.state.read()? };
        let source = self.has_source.then_some(self.source);
        if !self.image {
            return Some(Prepared {
                key: self.id.name(),
                source: source.map(Key::name),
                state,
                image: None,
            });
        }
        let photo = Layers {
            document: self.document,
            original: unsafe { self.base.read()? },
            composite: unsafe { self.composite.read()? },
            markup: if self.has_markup {
                Some(unsafe { self.markup.optional()? })
            } else {
                None
            },
            screen: self.has_rect.then_some(self.rect),
        };
        Prepared::picture(self.id, source, state, photo)
    }
}

impl Prepared<'_> {
    fn commit(
        &self,
        outbox: &mut Outbox,
        db: &andthen_storage::documents::Catalog<'_>,
    ) -> Result<(), i32> {
        let image = self
            .image
            .as_ref()
            .map(|(encoded, digest, original)| Attachment {
                encoded,
                digest,
                original,
            });
        outbox.save(db, &self.key, self.source.as_deref(), self.state, image)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Layout {
    id: String,
    created: plist::Date,
    text: Option<serde::de::IgnoredAny>,
    video: Option<Video>,
    placement: Placement,
    icon: Option<Placement>,
    font_size: f64,
    opacity: f64,
    sampling: Sampling,
}

#[derive(Deserialize)]
struct Video {
    path: String,
    seconds: f64,
}

#[derive(Deserialize)]
struct Sampling {
    points: Vec<Pixel>,
    region: Option<BoxRect>,
}
#[derive(Deserialize)]
struct Pixel {
    x: i64,
    y: i64,
}

pub(super) fn visible_coordinates(value: BoxRect) -> bool {
    let r = bounds(value);
    [r.x, r.y, r.right(), r.top()]
        .iter()
        .all(|n| n.abs() <= i32::MAX as f64)
}

impl Layout {
    fn valid(&self) -> bool {
        self.placement.valid()
            && self.icon.as_ref().is_none_or(Placement::valid)
            && self.video.as_ref().is_none_or(|v| {
                self.text.is_none()
                    && !v.path.as_bytes().contains(&0)
                    && std::path::Path::new(&v.path).is_absolute()
                    && v.seconds.is_finite()
                    && v.seconds >= 0.
            })
            && self.sampling.region.is_none_or(visible_coordinates)
            && self
                .sampling
                .points
                .iter()
                .all(|p| u32::try_from(p.x).is_ok() && u32::try_from(p.y).is_ok())
    }
}
#[derive(Default)]
pub(in crate::pins) struct Replay<'a> {
    kind: u8,
    state: &'a [u8],
    pixels: Option<&'a [u8]>,
    markup: Option<&'a [u8]>,
    base: usize,
    document: Key,
    screen: Option<Rect>,
    #[cfg(test)]
    controls: (f64, f64, f64),
}

const BASE: u8 = 0;
const WINDOW: u8 = 1;
const IMAGE: u8 = 2;
const INVALID: u8 = 3;
const MISSING: u8 = 4;
const DAMAGED: u8 = 5;
const NO_IMAGE: u8 = 6;
const INVALID_LAYOUT: u8 = 7;

struct Playback<F> {
    send: F,
    next: usize,
    bases: HashMap<Vec<u8>, (usize, usize)>,
}

impl<F: FnMut(Replay)> Playback<F> {
    fn base(&mut self, bytes: &[u8]) -> usize {
        let base = self.next;
        self.next += 1;
        (self.send)(Replay {
            kind: BASE,
            base,
            pixels: Some(bytes),
            ..Default::default()
        });
        base
    }
    fn restore(&mut self, layout: Layout, row: andthen_storage::pins::Instance) -> Result<(), u8> {
        let controls =
            andthen_core::pins::session::andthen_pin_restore(layout.font_size, layout.opacity);
        if !controls.valid || !layout.valid() {
            return Err(INVALID_LAYOUT);
        }
        let window = Replay {
            kind: WINDOW,
            state: &row.state,
            #[cfg(test)]
            controls: (controls.font, controls.opacity, controls.icon_side),
            ..Default::default()
        };
        if layout.text.is_some() || layout.video.is_some() {
            (self.send)(window);
            return Ok(());
        }
        if row.copy.is_empty() {
            return Err(NO_IMAGE);
        }
        let doc: Document<ByteBuf> = plist::from_bytes(&row.copy).map_err(|_| DAMAGED)?;
        let document = Key::parse(&doc.id).ok_or(DAMAGED)?;
        let (base, size, hash) = match (row.link.is_empty(), doc.original.as_ref()) {
            (true, Some(bytes)) => (self.base(bytes), bytes.len(), digest(bytes)),
            (false, None) => {
                let &(base, size) = self.bases.get(&row.link).ok_or(MISSING)?;
                (
                    base,
                    size,
                    String::from_utf8(row.link).map_err(|_| MISSING)?,
                )
            }
            _ => return Err(MISSING),
        };
        let pixels = doc.composite.as_ref().map(AsRef::<[u8]>::as_ref);
        let markup = doc.markup.as_ref().map(AsRef::<[u8]>::as_ref);
        // Losing the composite must never reveal an editable redaction.
        if let Some(manifest) = doc.contents {
            if manifest != Contents::new(&layout.id, size, &hash, pixels, markup) {
                return Err(DAMAGED);
            }
        } else if markup.is_some() || pixels.is_some() {
            return Err(DAMAGED);
        }
        (self.send)(Replay {
            kind: IMAGE,
            base,
            document,
            screen: doc.screen_rect.map(bounds),
            pixels,
            markup,
            ..window
        });
        Ok(())
    }

    fn replay(data: Snapshot, send: F) {
        let mut this = Self {
            send,
            next: 0,
            bases: HashMap::new(),
        };
        for (hash, pixels) in data.bases {
            if verified_base(&hash, &pixels) {
                let index = this.base(&pixels);
                this.bases.insert(hash, (index, pixels.len()));
            }
        }
        let mut rows = Vec::new();
        for row in data.instances {
            if let Ok(header) = plist::from_bytes::<Layout>(&row.state)
                && header.id.as_bytes() == row.key
                && Key::parse(&header.id).is_some()
            {
                rows.push((header, row));
            } else {
                (this.send)(Replay {
                    kind: INVALID,
                    ..Default::default()
                });
            }
        }
        rows.sort_by_key(|(layout, _)| std::time::SystemTime::from(layout.created));
        for (header, row) in rows {
            if let Err(kind) = this.restore(header, row) {
                (this.send)(Replay {
                    kind,
                    ..Default::default()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::repository::Repository;

    #[test]
    fn clearing_the_last_annotation_can_return_an_empty_span_but_not_a_broken_span() {
        let mut attachment = BytesRef::default();
        // SAFETY: neither case has a backing pointer; both must return before
        // attempting to construct a borrowed slice from one.
        assert!(matches!(unsafe { attachment.optional() }, Some([])));
        attachment.len = 1;
        assert_eq!(unsafe { attachment.optional() }, None);
    }

    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    pub(super) fn layout(key: Key, date: u64, text: bool) -> Vec<u8> {
        use plist::{Dictionary, Value};
        let fields = serde_json::json!({
            "id":key.name(),"placement":{"frame":[[-400.,4.],[500.,800.]], "relativeCenter":[0.2,0.7]},
            "sampling":{"points":[{"x":2,"y":3}]},"fontSize":5.,"opacity":0.01
        });
        let mut m: Dictionary = plist::to_value(&fields).unwrap().into_dictionary().unwrap();
        m.insert(
            "created".into(),
            Value::Date((std::time::UNIX_EPOCH + std::time::Duration::from_secs(date)).into()),
        );
        if text {
            m.insert("text".into(), Value::String("内容".into()));
        }
        let mut data = vec![];
        Value::Dictionary(m).to_writer_binary(&mut data).unwrap();
        data
    }

    #[test]
    fn shared_pixels_restore_by_creation_time_and_isolate_tampering() {
        let temp = Temp(std::env::temp_dir().join(Uuid::new_v4().to_string()));
        let store = Repository::open(&temp.0).unwrap();
        let db = store.catalog();
        let mut outbox = Outbox::default();
        let key = |n| Key { bytes: [n; 16] };
        for i in 1..=3 {
            let state = layout(key(i), u64::from(5 - i), i == 3);
            let input = Payload {
                id: key(i),
                source: key(0),
                document: key(5),
                state: BytesRef::of(&state),
                base: BytesRef::of(b"shared"),
                composite: BytesRef::of(b"masked"),
                markup: BytesRef::of(b"marks"),
                rect: Rect::new(-20., 3., 40., 50.),
                has_source: false,
                image: i != 3,
                has_rect: true,
                has_markup: true,
            };
            let p = unsafe { input.prepare() }.unwrap();
            let image = p
                .image
                .as_ref()
                .map(|(encoded, digest, original)| Attachment {
                    encoded,
                    digest,
                    original,
                });
            outbox.save(&db, &p.key, None, p.state, image).unwrap();
        }
        let mut data = db.pin_snapshot().unwrap();
        assert_eq!(data.bases.len(), 1);
        let d = &mut data.instances[0].copy;
        let mut swapped: Document<ByteBuf> = plist::from_bytes(d).unwrap();
        swapped.composite = Some(ByteBuf::from(b"shared".to_vec()));
        d.clear();
        plist::to_writer_binary(d, &swapped).unwrap();
        let mut events = Vec::new();
        Playback::replay(data, |e: Replay| {
            events.push(e.kind);
            if e.kind == IMAGE {
                assert_eq!(e.pixels.unwrap(), b"masked");
                assert_eq!(e.base, 0);
                assert_eq!(e.screen.unwrap(), Rect::new(-20., 3., 40., 50.));
                assert_eq!((e.controls.0, e.controls.1), (10., 0.15));
            }
        });
        assert_eq!(events, vec![BASE, WINDOW, IMAGE, DAMAGED]);
    }
}
