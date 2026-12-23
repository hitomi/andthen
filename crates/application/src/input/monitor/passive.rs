//! A platform snapshot remains on the owner thread until the last generation,
//! permission and attribution checks pass. Only then may it enter the FIFO.
use super::NativeSnapshot;
use crate::input::journal::Record;
use async_channel::Sender;

use super::{Effect, Monitor, Origin, Step, board};
use std::collections::BTreeSet;

#[derive(Clone, Default)]
pub(super) struct Source {
    pub(super) generation: i64,
    pub(super) name: Option<String>,
    pub(super) url: Option<String>,
}

#[derive(Default)]
pub struct Frontmost {
    pub name: Option<String>,
    pub bundle: Option<String>,
    pub secure: bool,
}
#[derive(Default)]
pub struct Header {
    pub empty: bool,
    pub markers: BTreeSet<String>,
    pub own_bundle: Option<String>,
}

/// Lives only for the lifetime of the visible copy hint. The source and
/// payload describe the same observed event even if a new copy arrives.
pub struct Hint {
    pub generation: i64,
    pub(in crate::input) session: u64,
    pub(in crate::input) event: Record,
    pub(in crate::input) material: NativeSnapshot,
    pub(in crate::input) app: Option<String>,
    pub(in crate::input) url: Option<String>,
}

pub trait Board {
    fn generation(&self) -> i64;
    fn changed(&mut self);
    fn source(&mut self) -> Frontmost;
    fn header(&self) -> Option<Header>;
    /// True for text. A missing result means unsupported, denied or sensitive.
    fn read(&mut self) -> Option<bool>;
    fn resolve(&self, marker: &str) -> Option<String>;
    fn matched_document(&mut self) -> Option<Option<String>>;
    fn readable(&self) -> bool;
    fn capture(&mut self) -> Option<NativeSnapshot>;
    /// A visible image hint may subscribe to the writer's reduced image.
    fn hint(&self, _hint: Hint) -> Option<Sender<Vec<u8>>> {
        None
    }
}

impl Monitor {
    pub(in crate::input) fn allowed(&self, id: Option<&str>) -> bool {
        crate::workspace::DesktopWorkspace::application()
            .and_then(|app| {
                app.preferences
                    .get()
                    .map(|profile| profile.allowed(false, id.unwrap_or_default()))
            })
            .unwrap_or(false)
    }
    pub fn leaving(&self, generation: i64, bundle: Option<String>) -> bool {
        let session = self.state.get();
        let excluded = !session.busy()
            && generation != session.observed()
            && bundle.as_deref().is_some_and(|id| !self.allowed(Some(id)));
        if self.change(board::LEAVE, generation, excluded).effect != Effect::Mark {
            return false;
        }
        self.remember(generation, bundle, None);
        true
    }
    pub(crate) fn remember(&self, generation: i64, name: Option<String>, url: Option<String>) {
        if generation == self.state.get().observed() || self.state.get().active_copy() {
            *self.source.borrow_mut() = Some(Source {
                generation,
                name,
                url,
            });
        }
    }
    pub(crate) fn identity(&self, generation: i64) -> (Option<String>, Option<String>) {
        self.source
            .borrow()
            .as_ref()
            .filter(|v| v.generation == generation && self.state.get().observed() == generation)
            .map(|v| (v.name.clone(), v.url.clone()))
            .unwrap_or_default()
    }
    /// Avoid querying any process or requesting content while history is off.
    /// Re-enabling observation cannot retroactively import the paused interval.
    pub fn pending(&self, generation: i64) -> bool {
        let state = self.state.get();
        if self.writing.get() || state.busy() || state.observed() == generation {
            return false;
        }
        if self.allowed(None) {
            return true;
        }
        self.resume(generation);
        false
    }

    /// Delayed-rendering platforms may fetch the payload on a worker. Reject
    /// unapproved owners before touching them and re-check on completion.
    pub fn permits_read(&self, generation: i64, owner: &str, front: &str) -> bool {
        let state = self.state.get();
        !self.writing.get()
            && !state.busy()
            && state.observed() != generation
            && !owner.is_empty()
            && !front.is_empty()
            && self.allowed(Some(front))
            && self.allowed(Some(owner))
    }

    pub async fn drain(&self) {
        let (send, done) = async_channel::bounded(1);
        self.journal.submit(move || {
            let _ = send.try_send(());
        });
        let _ = done.recv().await;
    }

    pub fn observe(&self, platform: &mut impl Board) {
        self.observe_when(platform, |id| self.allowed(id));
    }
    fn observe_when(&self, platform: &mut impl Board, allowed: impl Fn(Option<&str>) -> bool) {
        let mut front = Frontmost::default();
        let mut head = Header::default();
        let mut name = None;
        let mut url = None;
        let generation = platform.generation();
        self.tick(generation, |step, facts, owner| {
            let marker = |header: &Header| {
                if header.markers.len() == 1 {
                    header.markers.first().cloned().filter(|s| !s.is_empty())
                } else {
                    None
                }
            };
            match step {
                Step::Source | Step::Retry => {
                    self.source.take();
                    front = platform.source();
                    if step == Step::Source {
                        platform.changed();
                    }
                    *owner = front.bundle.as_ref().map(|v| v.as_bytes().to_vec());
                    facts.has_name = front.name.is_some();
                    facts.secure = front.secure;
                    facts.allowed = !front.secure && allowed(front.bundle.as_deref());
                    name = front.name.clone();
                }
                Step::Header => {
                    let Some(current) = platform.header() else {
                        return false;
                    };
                    head = current;
                    facts.empty = head.empty;
                    facts.marker_present = !head.markers.is_empty();
                    facts.marker_valid = marker(&head).is_some();
                    facts.same_bundle = facts.marker_valid && marker(&head) == front.bundle;
                    facts.internal = head.own_bundle.as_ref().is_some_and(|id| {
                        Some(id) == front.bundle.as_ref() || head.markers.contains(id)
                    });
                }
                Step::Payload => {
                    let Some(text) = platform.read() else {
                        return false;
                    };
                    facts.text = text;
                }
                Step::Resolve => {
                    let Some(id) = marker(&head) else {
                        return false;
                    };
                    name = platform.resolve(&id);
                }
                Step::Match => {
                    if let Some(document) = platform.matched_document() {
                        facts.matches = true;
                        url = document;
                    }
                }
                Step::Check => {
                    if !platform.readable() {
                        return false;
                    }
                }
                Step::Publish => {
                    let (app, document) = match facts.origin {
                        v if v == Origin::Excluded as i32 => (front.bundle.take(), None),
                        v if v == Origin::Marker as i32 => (marker(&head), None),
                        v if v == Origin::Name as i32 => (name.take(), None),
                        v if v == Origin::Document as i32 => (front.name.take(), url.take()),
                        _ => Default::default(),
                    };
                    self.remember(generation, app.clone(), document.clone());
                    if facts.save
                        && let Some(snapshot) = platform.capture()
                    {
                        let event = Record::now();
                        let target = if facts.hint
                            && let Some(session) =
                                crate::workspace::DesktopWorkspace::worker_token()
                        {
                            platform.hint(Hint {
                                generation,
                                session,
                                event,
                                material: snapshot.clone(),
                                app: app.clone(),
                                url: document.clone(),
                            })
                        } else {
                            None
                        };
                        snapshot.enqueue(self, event, (app, document), target);
                    }
                    return true;
                }
            }
            if matches!(step, Step::Header | Step::Payload | Step::Check) {
                facts.allowed = allowed(front.bundle.as_deref());
                facts.markers_allowed = head
                    .markers
                    .iter()
                    .all(|id| id.is_empty() || allowed(Some(id)));
            }
            facts.count = platform.generation();
            true
        });
    }
}
