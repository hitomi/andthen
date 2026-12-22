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
    fn composite(base: &Arc<[u8]>, value: &[u8]) -> Arc<[u8]> {
        if value == base.as_ref() {
            base.clone()
        } else {
            value.into()
        }
    }
}

pub fn image(bytes: Arc<[u8]>) -> bool {
    image_with_markup(bytes, None)
}

/// Only a flattened, normalized exclusion envelope may accompany a
/// pasteboard image. It cannot supply an editable original or text layer.
pub fn image_with_markup(bytes: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> bool {
    from_clipboard(bytes, markup, None)
}

pub(crate) fn from_clipboard(
    bytes: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
    done: Option<MountReceipt>,
) -> bool {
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
    launch(image, None, false, false, None, done)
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

/// Only prepare this on the worker if the user requested a pin. The main
/// thread publishes the pin after the very same layers have been committed.
#[derive(Clone)]
pub(crate) struct PreparedPin(Picture, Uuid);
impl PreparedPin {
    pub(crate) fn composite(&self) -> &Arc<[u8]> {
        &self.0.composite
    }
    pub(crate) fn original(&self) -> &[u8] {
        &self.0.base
    }
    pub(crate) fn markup(&self) -> Option<&Arc<[u8]>> {
        self.0.markup.as_ref()
    }
    pub(crate) fn from_capture(
        data: &crate::capture::delivery::Rendered<'_>,
        source: Uuid,
        capture: Option<Rect>,
    ) -> Option<Self> {
        if data.base.is_empty() || data.composite.is_empty() {
            return None;
        }
        let base: Arc<[u8]> = data.base.into();
        let picture = Picture {
            document: Key {
                bytes: source.into_bytes(),
            },
            composite: Picture::composite(&base, data.composite),
            base,
            markup: data.markup.map(Arc::from),
            capture,
        };
        Some(Self(picture, source))
    }
    pub(crate) fn present(self, receipt: impl FnOnce(bool) + 'static) -> bool {
        launch(
            self.0,
            Some(self.1),
            false,
            false,
            None,
            Some(Box::new(receipt)),
        )
    }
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
    initial: ImageSource,
}

impl ImageSession {
    pub fn begin(owner: &str) -> Option<Rc<Self>> {
        let app = DesktopWorkspace::application()?;
        let key = Key::parse(owner)?;
        let initial = original(owner)?;
        let mut registry = app.pins.borrow_mut();
        let pin = registry.managed.rows.get_mut(&key)?;
        if pin.picture_editor.upgrade().is_some() {
            return None;
        }
        let editor = Rc::new(Self {
            app: Rc::downgrade(&app),
            key,
            initial,
        });
        pin.picture_editor = Rc::downgrade(&editor);
        Some(editor)
    }

    pub fn source(&self) -> &ImageSource {
        &self.initial
    }

    pub fn original(&self) -> Arc<[u8]> {
        self.initial.0.base.clone()
    }

    pub fn markup(&self) -> Option<Arc<[u8]>> {
        self.initial.markup()
    }

    pub fn commit(&self, composite: &[u8], markup: Option<&[u8]>) -> bool {
        self.commit_shared(
            Picture::composite(&self.initial.0.base, composite),
            markup.map(Arc::from),
        )
    }

    /// Worker-produced PNGs and layer archives cross to the foreground by
    /// reference. A reset still reuses the original backing storage.
    pub fn commit_shared(&self, composite: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> bool {
        let mut pic = self.initial.0.clone();
        if composite.as_ref() != pic.base.as_ref() {
            pic.composite = composite;
        } else {
            pic.composite = pic.base.clone();
        }
        pic.markup = markup;
        self.replace(pic, false)
    }

    pub fn revert(&self) -> bool {
        self.replace(self.initial.0.clone(), true)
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

    fn replace(&self, pic: Picture, release: bool) -> bool {
        // Application teardown may already have removed its global binding.
        let Some(app) = self.app.upgrade() else {
            return false;
        };
        let mut registry = app.pins.borrow_mut();
        let Some(pin) = registry.managed.rows.get_mut(&self.key) else {
            return false;
        };
        if !std::ptr::eq(self, pin.picture_editor.as_ptr()) {
            return false;
        }
        let Some(size) = pic.size() else { return false };
        if release {
            pin.picture_editor = Default::default();
        }
        pin.image = Some(size);
        pin.picture = Some(pic);
        pin.picture_dirty = true;
        apply(&mut registry, self.key, Command::Document);
        true
    }
}

/// Immutable layers of the current edit. Display filters never mutate the stored copy.
#[derive(Clone)]
pub struct ImageSource(Picture, bool);

pub fn original(owner: &str) -> Option<ImageSource> {
    let app = DesktopWorkspace::application()?;
    let registry = app.pins.borrow();
    let pin = registry.managed.rows.get(&Key::parse(owner)?)?;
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
    if let Some(row) = app.pins.borrow_mut().views.get_mut(&key) {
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
