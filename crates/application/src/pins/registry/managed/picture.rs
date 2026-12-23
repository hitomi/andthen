use super::*;
use image::ImageReader;
use std::{io::Cursor, rc::Rc};

#[derive(Clone)]
pub(in crate::pins) struct Picture {
    pub document: Key,
    pub base: Arc<[u8]>,
    pub composite: Arc<[u8]>,
    pub markup: Option<Arc<[u8]>>,
    pub capture: Option<Rect>,
}
impl Picture {
    pub(super) fn size(&self) -> Option<Point> {
        let (w, h) = ImageReader::new(Cursor::new(&self.composite))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        (w > 0 && h > 0 && w <= 16384 && h <= 16384 && u64::from(w) * u64::from(h) <= 134217728)
            .then_some(Point::new(w.into(), h.into()))
    }
}

#[cfg(test)]
pub(in crate::pins) fn fixture_image(bytes: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> bool {
    if markup
        .as_deref()
        .is_some_and(|data| crate::input::archive::validate_seal(data).is_err())
    {
        return false;
    }
    let image = Picture {
        document: Key {
            bytes: Uuid::new_v4().into_bytes(),
        },
        base: bytes.clone(),
        composite: bytes,
        markup,
        capture: None,
    };
    launch(image, None, false, false, None, None)
}

pub(super) fn defaults() -> plist::Dictionary {
    use plist::Value as V;
    let mut s = plist::Dictionary::new();
    for (k, v) in [
        ("points", V::Array(vec![])),
        ("selected", 0i64.into()),
        ("visible", true.into()),
        ("original", false.into()),
        ("automatic", false.into()),
        ("labelPalette", false.into()),
        ("effect", "original".into()),
        ("format", "HEX".into()),
    ] {
        s.insert(k.into(), v);
    }
    s
}

fn launch(
    image: Picture,
    source: Option<Uuid>,
    hidden: bool,
    sample: bool,
    beside: Option<Rect>,
    receipt: Option<MountReceipt>,
) -> bool {
    let Some(size) = image.size() else {
        return false;
    };
    open_content(
        Content::Image(image, sample),
        source,
        beside,
        hidden,
        size,
        receipt.unwrap_or_else(|| Box::new(report_mount)),
    )
}

pub(crate) fn present_capture(
    photo: &crate::markup::portable::Picture,
    source: Uuid,
    capture: Option<Rect>,
    receipt: impl FnOnce(bool) + 'static,
) -> bool {
    let picture = Picture {
        document: Key {
            bytes: source.into_bytes(),
        },
        base: photo.original.clone().unwrap_or_else(|| photo.png.clone()),
        composite: photo.png.clone(),
        markup: photo.markup.clone(),
        capture,
    };
    open_content(
        Content::Image(picture, false),
        Some(source),
        None,
        false,
        Point::new(photo.width.into(), photo.height.into()),
        Box::new(receipt),
    )
}

pub fn colors(owner: &str) -> Option<crate::pins::colors::Inspector> {
    let app = DesktopWorkspace::application()?;
    let registry = app.pins.borrow();
    let pin = registry.managed.rows.get(&Key::parse(owner)?)?;
    Some(crate::pins::colors::Inspector::restore(&pin.sheet.sampling))
}
pub fn store_colors(owner: &str, model: &crate::pins::colors::Inspector) {
    let (Some(app), Some(key)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    let mut r = app.pins.borrow_mut();
    if let Some(pin) = r.managed.rows.get_mut(&key).filter(|p| p.image.is_some())
        && model.update(&mut pin.sheet.sampling).is_some()
    {
        changed(&mut r, key)
    }
}
/// A lease belongs to an instance, not a document. Closing and then restoring
/// the same instance identifier cannot revive an old editor's callbacks.
pub struct ImageSession {
    app: std::rc::Weak<Application>,
    key: Key,
    initial: Picture,
}

impl ImageSession {
    pub fn begin(owner: &str) -> Option<Rc<Self>> {
        let app = DesktopWorkspace::application()?;
        let key = Key::parse(owner)?;
        let mut registry = app.pins.borrow_mut();
        let pin = registry.managed.rows.get_mut(&key)?;
        if pin.turning.is_some() || pin.picture_editor.upgrade().is_some() {
            return None;
        }
        let editor = Rc::new(Self {
            app: Rc::downgrade(&app),
            key,
            initial: pin.picture.clone()?,
        });
        pin.picture_editor = Rc::downgrade(&editor);
        Some(editor)
    }

    pub fn original(&self) -> Arc<[u8]> {
        self.initial.base.clone()
    }

    pub fn markup(&self) -> Option<Arc<[u8]>> {
        self.initial.markup.clone()
    }

    /// Display immediately. The same recovery timer as layout changes
    /// coalesces successive previews, including a pending crop or undo.
    pub fn preview(&self, composite: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> bool {
        let mut pic = self.initial.clone();
        pic.composite = if composite.as_ref() == pic.base.as_ref() {
            pic.base.clone()
        } else {
            composite
        };
        pic.markup = markup;
        let Some(size) = pic.size() else {
            return false;
        };
        let Some(app) = self.app.upgrade() else {
            return false;
        };
        let mut registry = app.pins.borrow_mut();
        let Some(pin) = self.target(&mut registry) else {
            return false;
        };
        pin.image = Some(size);
        pin.picture = Some(pic);
        pin.picture_dirty = true;
        changed(&mut registry, self.key);
        true
    }

    /// Confirmation flushes the latest preview. Cancellation also restores
    /// the original layers when an intermediate preview was checkpointed.
    pub fn finish(&self, commit: bool) -> bool {
        let Some(app) = self.app.upgrade() else {
            return false;
        };
        let mut registry = app.pins.borrow_mut();
        let Some(pin) = self.target(&mut registry) else {
            return false;
        };
        if !commit
            && pin.picture.as_ref().is_some_and(|current| {
                !Arc::ptr_eq(&current.composite, &self.initial.composite)
                    || current.markup != self.initial.markup
            })
        {
            pin.image = self.initial.size();
            pin.picture = Some(self.initial.clone());
            pin.picture_dirty = true;
        }
        pin.picture_editor = Default::default();
        if pin.picture_dirty {
            save(&mut registry, self.key);
        }
        true
    }

    fn target<'a>(&self, registry: &'a mut Registry) -> Option<&'a mut Instance> {
        registry
            .managed
            .rows
            .get_mut(&self.key)
            .filter(|pin| std::ptr::eq(self, pin.picture_editor.as_ptr()))
    }

    pub fn active(&self) -> bool {
        self.app.upgrade().is_some_and(|app| {
            app.pins
                .borrow()
                .managed
                .rows
                .get(&self.key)
                .is_some_and(|pin| std::ptr::eq(self, pin.picture_editor.as_ptr()))
        })
    }
}

/// Immutable layers of the current edit. Display filters never mutate the stored copy.
#[derive(Clone)]
pub struct ImageSource(Picture, bool);

pub fn original(owner: &str) -> Option<ImageSource> {
    let app = DesktopWorkspace::application()?;
    let registry = app.pins.borrow();
    let pin = registry.managed.rows.get(&Key::parse(owner)?)?;
    if pin.turning.is_some() {
        return None;
    }
    Some(ImageSource(
        pin.picture.clone()?,
        pin.sheet
            .sampling
            .get("effect")
            .and_then(plist::Value::as_string)
            == Some("gray"),
    ))
}
pub fn set_grayscale(owner: &str, gray: bool) {
    set_effect(owner, gray.then_some("gray"))
}

pub fn effect(owner: &str) -> Option<String> {
    let app = DesktopWorkspace::application()?;
    let registry = app.pins.borrow();
    let settings = &registry
        .managed
        .rows
        .get(&Key::parse(owner)?)?
        .sheet
        .sampling;
    match settings.get("effect")?.as_string()? {
        "proof" => settings.get("profile")?.as_string().map(str::to_owned),
        "gray" => Some("gray".into()),
        _ => None,
    }
}
pub fn set_effect(owner: &str, profile: Option<&str>) {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    let mut registry = app.pins.borrow_mut();
    let Some(pin) = registry
        .managed
        .rows
        .get_mut(&id)
        .filter(|p| p.image.is_some())
    else {
        return;
    };
    let s = &mut pin.sheet.sampling;
    s.remove("profile");
    let effect = match profile {
        None => "original",
        Some("gray") => "gray",
        Some(path) => {
            s.insert("profile".into(), path.into());
            "proof"
        }
    };
    s.insert("effect".into(), effect.into());
    changed(&mut registry, id);
}

impl ImageSource {
    /// The original is reserved for editing. Copy, color sampling and AI use the composite.
    pub fn editable_layers(&self) -> (&[u8], Option<&[u8]>) {
        (&self.0.base, self.0.markup.as_deref())
    }

    pub fn grayscale(&self) -> bool {
        self.1
    }
    /// Resolve the edit exactly once on the foreground thread. The worker
    /// cannot follow a changed selection or look up another workspace.
    pub fn save_copy(
        &self,
        prepare: impl FnOnce(&[u8], &[u8], Option<&[u8]>) -> Option<RasterInfo> + Send + 'static,
        recognize: impl FnOnce(Uuid, i64, &str, Option<&[u8]>) + 'static,
        finished: impl FnOnce() + 'static,
    ) -> bool {
        super::publication::save(self.0.clone(), prepare, recognize, finished)
    }
    pub fn ask(&self, reader: crate::images::vision::Reader) -> bool {
        crate::ai::runner::document::pin(self.pixels(), self.0.markup.clone(), reader, english())
    }
    pub fn markup(&self) -> Option<Arc<[u8]>> {
        self.0.markup.clone()
    }
    pub fn pixels(&self) -> Arc<[u8]> {
        self.0.composite.clone()
    }
    pub fn duplicate(&self, owner: &str) -> bool {
        duplicate(owner, self.0.clone())
    }
}

fn duplicate(owner: &str, mut pic: Picture) -> bool {
    let (Some(app), Some(key)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return false;
    };
    let mut r = app.pins.borrow_mut();
    let Some(pin) = r.managed.rows.get_mut(&key).filter(|p| p.image.is_some()) else {
        return false;
    };
    let source = pin
        .sheet
        .source
        .as_deref()
        .and_then(Key::parse)
        .map(|key| Uuid::from_bytes(key.bytes));
    let (frame, hidden) = (pin.frame, pin.sheet.hidden);
    drop(r);
    pic.document = Key {
        bytes: Uuid::new_v4().into_bytes(),
    };
    pic.capture = None;
    launch(pic, source, hidden, false, Some(frame), None)
}

pub fn thumbnail(owner: &str, data: &[u8]) {
    let (Some(app), Some(key)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    if let Some(row) = app.pins.borrow_mut().managed.rows.get_mut(&key) {
        row.thumbnail = (!data.is_empty()).then(|| Arc::from(data))
    }
}

pub(crate) fn from_library(
    source: Uuid,
    composite: Arc<[u8]>,
    base: Option<Arc<[u8]>>,
    markup: Option<Arc<[u8]>>,
    sample: bool,
    on_mount: MountReceipt,
) -> bool {
    let picture = Picture {
        document: Key {
            bytes: source.into_bytes(),
        },
        base: base.unwrap_or_else(|| composite.clone()),
        composite,
        markup,
        capture: None,
    };
    launch(picture, Some(source), false, sample, None, Some(on_mount))
}
