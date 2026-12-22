//! One frozen composite and its native capabilities. Only the composite
//! reaches AI. The editable original remains on the capture output path.
use super::*;
use crate::images::vision::Reader;
use crate::{capture::delivery::Prompt, images::vision};
use std::cell::Cell;

type Reply = Rc<Cell<Option<Result<String, String>>>>;
type Complete = Box<dyn FnOnce(Result<String, String>)>;
type Submit = Box<dyn Fn(Complete)>;
type Scan = Box<dyn Fn(Vec<u8>, vision::Completion) -> vision::Cancel>;

struct Pending {
    requested: Requested,
    read: Box<dyn FnOnce() -> Option<Clipboard>>,
}

pub(crate) struct Document {
    pixels: Option<Arc<[u8]>>,
    scan: Scan,
    cancel: Option<vision::Cancel>,
    pub(in crate::ai) recognize_on_open: bool,
    ocr: Option<Reply>,
    pending: Option<Pending>,
    saving: Option<Reply>,
    prompt: Option<Submit>,
}

impl Drop for Document {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

impl Document {
    pub(in crate::ai) fn captures(&self) -> bool {
        self.prompt.is_some()
    }
    pub(super) fn waiting(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn cancel_request(&mut self) {
        if self.pending.take().is_some() {
            self.ocr.take();
            if let Some(cancel) = self.cancel.take() {
                cancel();
            }
        }
    }
    fn recognize(&mut self, pixels: &[u8], system: &Arc<dyn System>) {
        if self.ocr.is_some() {
            return;
        }
        let reply = Rc::new(Cell::new(None));
        self.ocr = Some(reply.clone());
        let system = system.clone();
        self.cancel = Some((self.scan)(
            pixels.to_vec(),
            Box::new(move |result| {
                reply.set(Some(
                    result.map(|v| v.to_string()).map_err(|_| String::new()),
                ));
                system.wake();
            }),
        ));
    }

    pub(crate) fn title(&self, en: bool) -> String {
        match (self.prompt.is_some(), en) {
            (true, true) => "Selection",
            (true, false) => "选区",
            (false, true) => "Image",
            (false, false) => "图片",
        }
        .to_owned()
    }
}
impl Runner {
    pub(super) fn load_document(&mut self) {
        self.document = self.session.document.take();
        if let Some(doc) = self.document.as_mut() {
            if let Some(bytes) = doc.pixels.take() {
                if doc.recognize_on_open {
                    doc.recognize(&bytes, &self.system);
                }
                self.uploads.push(bytes);
            }
            if doc.ocr.is_none() && doc.prompt.is_none() {
                self.document.take();
            }
        }
    }

    pub(super) fn captures(&self) -> bool {
        self.document.as_ref().is_some_and(Document::captures)
    }

    pub(super) fn await_recognition(
        &mut self,
        requested: Requested,
        read: impl FnOnce() -> Option<Clipboard> + 'static,
    ) {
        let (Some(doc), [pixels]) = (self.document.as_mut(), self.uploads.as_slice()) else {
            self.state.changed();
            return;
        };
        self.state.error.clear();
        doc.pending = Some(Pending {
            requested,
            read: Box::new(read),
        });
        doc.recognize(pixels, &self.system);
    }

    pub(super) fn save_capture(&mut self) {
        let Some(doc) = self.document.as_mut() else {
            self.advance(Advance::Abort(""));
            return;
        };
        let Some(prompt) = doc.prompt.as_ref() else {
            self.advance(Advance::Abort(""));
            return;
        };
        // A stop or retry joins the pending save for this frozen revision.
        if doc.saving.is_some() {
            return;
        }
        let wait = Rc::new(Cell::new(None));
        doc.saving = Some(wait.clone());
        let system = self.system.clone();
        prompt(Box::new(move |outcome| {
            wait.set(Some(outcome));
            system.wake();
        }));
    }

    pub(super) fn receive_document(&mut self) {
        let Some(doc) = self.document.as_mut() else {
            return;
        };
        if let Some(text) = doc.ocr.as_ref().and_then(|reply| reply.take()) {
            doc.cancel.take();
            doc.ocr = None;
            if let Some(pending) = doc.pending.take() {
                if !self.current_request(pending.requested) {
                    self.state.changed();
                } else if let Ok(value) = text
                    && composer::nonblank(&value)
                    && composer::install(&self.session, 2, &value, None)
                {
                    self.submit(None, pending.read);
                } else {
                    self.state.fail(
                        "未识别到可用文字。未发送图片，请重试。",
                        "No usable text was recognized. No image was sent. Try again.",
                    );
                }
            } else if let Ok(text) = text
                && composer::nonblank(&text)
                && self.session.requested.get().is_none()
            {
                // install rechecks idle, unpublished and OCR still absent.
                composer::install(&self.session, 2, &text, None);
            }
        }
        // A stopped request can still be finishing the one capture save.
        // Its reply and a new OCR result may arrive in the same wake.
        let Some(doc) = self.document.as_mut() else {
            return;
        };
        let saved = doc.saving.as_ref().and_then(|reply| reply.take());
        if saved.is_some() {
            doc.saving = None;
            if matches!(saved, Some(Ok(_))) {
                doc.prompt.take();
                self.state.refresh = true;
            }
        }
        if doc.prompt.is_none() && doc.ocr.is_none() {
            self.document.take();
        }
        match saved {
            Some(Ok(_)) => self.advance(Advance::Captured),
            Some(Err(reason)) => self.advance(Advance::Abort(&reason)),
            None => {}
        }
    }
}

pub(crate) fn capture(
    pixels: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
    reader: Reader,
    name: Option<String>,
    english: bool,
    prompt: Prompt,
    template: Option<crate::editor::menu::Selection>,
) -> bool {
    let mut image = Document::from_composite(pixels, markup, reader, false);
    image.prompt = Some(Box::new(move |done| prompt.submit(done)));
    open_document(image, name, english, template)
}

/// The pin's immutable composite is shared directly with the composer.
/// Editable originals never enter either the upload or recognition request.
pub(crate) fn pin(
    pixels: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
    reader: vision::Reader,
    english: bool,
) -> bool {
    if pixels.is_empty() {
        return false;
    }
    open_document(
        Document::from_composite(pixels, markup, reader, false),
        None,
        english,
        None,
    )
}

impl Document {
    pub(crate) fn from_composite(
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        reader: impl Fn(Vec<u8>, Option<Arc<[u8]>>, vision::Completion) -> vision::Cancel + 'static,
        recognize: bool,
    ) -> Self {
        Self {
            scan: Box::new(move |pixels, done| reader(pixels, markup.clone(), done)),
            cancel: None,
            pixels: Some(pixels),
            recognize_on_open: recognize,
            ocr: None,
            pending: None,
            saving: None,
            prompt: None,
        }
    }
}

fn open_document(
    mut image: Document,
    name: Option<String>,
    english: bool,
    template: Option<crate::editor::menu::Selection>,
) -> bool {
    use crate::{
        ai::{
            presenter,
            session::{LibraryInput, Origin},
        },
        workspace::DesktopWorkspace,
    };
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    crate::editor::pad::dismiss_tips();
    presenter::dismiss();
    if !DesktopWorkspace::application().is_some_and(|current| Rc::ptr_eq(&app, &current)) {
        return false;
    }
    let (template, arguments) = if let Some(selected) = template {
        let Some(params) = app.editor().invocation(false, &selected) else {
            return false;
        };
        let Ok(arguments) = params.plan(false, english) else {
            return false;
        };
        (Some(selected.id), arguments)
    } else {
        image.recognize_on_open = app.editor().supports_ocr();
        (None, None)
    };
    let origin = match (image.prompt.is_some(), english) {
        (true, true) => "Capture",
        (true, false) => "截图",
        (false, true) => "Pin",
        (false, false) => "贴图",
    };
    let mut input = LibraryInput {
        app: name,
        origin: Origin::Native(origin.into()),
        ..Default::default()
    };
    input.append(vec![image.title(english)]);
    let ticket = app.conversations.stage_document(input, Some(image));
    if presenter::open(ticket, template, arguments, false) {
        return true;
    }
    app.conversations.take_images(ticket);
    false
}

#[cfg(test)]
pub(super) mod mock {
    use super::*;

    #[derive(Default)]
    pub(in super::super) struct Platform {
        ocr: Cell<Option<vision::Completion>>,
        save: Cell<Option<Complete>>,
    }

    impl Platform {
        pub(in super::super) fn reply(&self, save: bool, ok: bool, text: &str) {
            if save {
                let done = self.save.take().unwrap();
                done(if ok {
                    Ok(text.into())
                } else {
                    Err(text.into())
                });
            } else {
                let done = self.ocr.take().unwrap();
                done(if ok {
                    Ok(text.into())
                } else {
                    Err(vision::Failure::Reader(text.into()))
                });
            }
        }

        pub(in super::super) fn open(
            self: &Rc<Self>,
            capture: bool,
            system: Arc<dyn System>,
        ) -> Runner {
            let image = b"\x89PNG\r\n\x1a\n";
            let reader = self.clone();
            let mut doc = Document::from_composite(
                Arc::from(image.as_slice()),
                None,
                move |pixels, _, done| {
                    let reader = reader.clone();
                    assert_eq!(pixels.as_slice(), image.as_slice());
                    assert!(reader.ocr.replace(Some(done)).is_none());
                    // A cancelled native request may still deliver a late reply.
                    Box::new(move || drop(reader))
                },
                true,
            );
            if capture {
                let publisher = self.clone();
                doc.prompt = Some(Box::new(move |done| {
                    assert!(publisher.save.replace(Some(done)).is_none());
                }));
            }
            attach(doc, system)
        }
    }
    fn attach(doc: Document, system: Arc<dyn System>) -> Runner {
        let mut batch = crate::ai::session::LibraryInput::default();
        batch.append(vec![doc.title(false)]);
        let directory = DesktopWorkspace::conversations().unwrap();
        let ticket = directory.stage_document(batch, Some(doc));
        let scene =
            crate::ai::directory::launch(2, &ticket.to_string(), false, None, None, false).unwrap();
        Runner::attach(&scene.id, false, scene.tip, system).unwrap()
    }

    pub(in super::super) fn pin(
        bytes: Arc<[u8]>,
        read: vision::Reader,
        system: Arc<dyn System>,
    ) -> Runner {
        let doc =
            Document::from_composite(bytes, Some(Arc::from(b"excluded".as_slice())), read, true);
        attach(doc, system)
    }
}
