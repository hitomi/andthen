//! Inline image originals live until the first successful publication.
//! All following turns and retries refer to the published image hashes.
use super::*;
use crate::ai::delivery::Attachment;

pub struct Image {
    pub title: String,
    pub bytes: Arc<[u8]>,
    pub thumbnail: Option<Arc<[u8]>>,
}

struct Inline {
    system: Arc<dyn System>,
    originals: std::sync::Mutex<Vec<Option<Arc<[u8]>>>>,
}
impl System for Inline {
    fn inline(&self, index: usize) -> Option<Vec<u8>> {
        let original = self.originals.lock().unwrap().get_mut(index)?.take()?;
        Some(original.to_vec())
    }
    fn convert(&self, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
        self.system.convert(bytes)
    }
    fn time_label(&self, created: f64) -> String {
        self.system.time_label(created)
    }
    fn key(&self, service: Uuid, endpoint: &str) -> Result<String, String> {
        self.system.key(service, endpoint)
    }
    fn wake(&self) {
        self.system.wake()
    }
}

impl Runner {
    pub(super) fn platform(&self) -> Arc<dyn System> {
        if self.uploads.is_empty() {
            return self.system.clone();
        }
        Arc::new(Inline {
            system: self.system.clone(),
            originals: std::sync::Mutex::new(self.uploads.iter().cloned().map(Some).collect()),
        })
    }

    pub fn add_images(&mut self, items: Vec<Image>) -> bool {
        if !self.live()
            || self.captures()
            || self.active().is_some()
            || self.session.journal.borrow().is_some()
            || items.is_empty()
            || items.iter().any(|i| i.bytes.is_empty())
        {
            return false;
        }
        self.document.take();
        {
            let mut source = self.session.batch.borrow_mut();
            let Some(batch) = source.as_mut() else {
                return false;
            };
            batch.append(items.iter().map(|i| i.title.clone()).collect());
            batch.changed_images();
        }
        for image in items {
            self.uploads.push(image.bytes);
            self.previews
                .push(Picture::new(image.title, image.thumbnail));
        }
        self.session.images_changed();
        self.state.error.clear();
        true
    }

    pub(super) fn edit_images(&mut self, value: &str) -> bool {
        if self.captures() {
            return false;
        }
        let s = &self.session;
        {
            let mut batch = s.batch.borrow_mut();
            let Some(b) = batch.as_mut() else {
                return false;
            };
            if b.rows.len() != self.previews.len() {
                return false;
            }
            let mut command = s.draft.borrow_mut().command(
                s.id,
                Facts {
                    images: b.rows.len(),
                    ..Default::default()
                },
                &[],
                "chat.images",
                value,
            );
            match command.action {
                Action::Remove => {
                    if let Some(Attachment::Native(slot)) = b.rows[command.index].attachment {
                        if slot >= self.uploads.len() {
                            return false;
                        }
                        self.uploads.remove(slot);
                    }
                    self.previews.remove(command.index);
                }
                Action::Swap => self.previews.swap(command.index, command.other),
                _ => return false,
            }
            b.edit(&mut command);
        }
        self.document.take();
        s.images_changed();
        self.state.error.clear();
        true
    }

    pub(super) fn published(&mut self) {
        self.draft_retry = None;
        self.uploads.clear();
        self.document.take();
        let journal = self.session.journal.borrow();
        let Some(journal) = journal.as_ref() else {
            return;
        };
        let mut old = self.previews.iter();
        let mut known = std::collections::HashMap::new();
        self.previews = journal
            .turns
            .iter()
            .flat_map(|r| &r.prompt.images)
            .map(|image| {
                let preview = old
                    .next()
                    .filter(|p| p.png.is_some() || !known.contains_key(&image.id))
                    .cloned()
                    .or_else(|| known.get(&image.id).cloned())
                    .unwrap_or_else(|| Picture::new(image.title.clone(), None));
                if image.id.is_some() {
                    known.insert(image.id.clone(), preview.clone());
                }
                preview
            })
            .collect();
    }
}

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub(super) struct Loading {
    cancel: Arc<AtomicBool>,
    ready: mpsc::Receiver<Vec<Picture>>,
    keys: Vec<u64>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Runner {
    pub(super) fn restore_previews(&mut self) {
        let batch =
            chat::media::Batch::freeze(&self.session, self.store.clone(), self.state.english);
        self.previews = batch.labels();
        if self.previews.is_empty() {
            return;
        }
        let Some(runtime) = crate::workspace::jobs::runtime() else {
            return;
        };
        let (tx, ready) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending = Some(Loading {
            keys: self.previews.iter().map(|p| p.key).collect(),
            cancel: cancel.clone(),
            ready,
        });
        let system = self.system.clone();
        let inline = self.uploads.clone();
        runtime.spawn_blocking(move || {
            let Some(items) = batch.render(|slot, bytes| {
                if cancel.load(Ordering::Acquire) {
                    return None;
                }
                Some(
                    bytes
                        .or_else(|| inline.get(slot).map(AsRef::as_ref))
                        .and_then(|b| system.thumbnail(b)),
                )
            }) else {
                return;
            };
            if tx.send(items.0).is_ok() {
                system.wake();
            }
        });
    }

    pub(super) fn receive_previews(&mut self) {
        let Some(task) = self.pending.as_ref() else {
            return;
        };
        match task.ready.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {}
            Ok(images) => {
                // Source order can change while thumbnails decode. Only
                // update placeholders that still belong to this draft.
                let mut decoded: std::collections::HashMap<_, _> =
                    task.keys.iter().copied().zip(images).collect();
                for preview in &mut self.previews {
                    if let Some(image) = decoded.remove(&preview.key) {
                        *preview = image;
                    }
                }
                if self.session.journal.borrow().is_some() {
                    self.published();
                }
            }
        }
        self.pending.take();
    }
}
