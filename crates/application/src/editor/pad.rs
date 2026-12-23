//! A tip and its expanded script editor share one Rust draft, one worker
//! ticket and one output generation. Only native actions leave this scope.
mod bridge;
mod execution;
use crate::{content::Origin, content::Selection};
pub(super) use execution::Execution;
pub use execution::Watch;
mod windows;
pub(crate) use self::bridge::{Request, open};
pub(crate) use windows::cancel_all;
pub use windows::confirm_exit;
pub(crate) use windows::invalidate;

pub(crate) fn dismiss_tips() {
    windows::dismiss_tips(None);
}
use super::*;
use andthen_core::intelligence::launch::{TipMetrics, andthen_script_launch, andthen_tip_height};
use std::{cell::RefCell, rc::Rc};
pub use windows::{
    Host, Window, anchor, attach, changed, close, closed, confirm_close, expand, present,
    presented, refresh,
};

thread_local! {
    static WINDOWS:RefCell<HashMap<u64,Pad>>=RefCell::new(HashMap::new());
}

#[derive(Default)]
struct Pad {
    prepared: Option<(Uuid, crate::operations::Choice)>,
    session: Option<Rc<Session>>,
    input: Option<Selection>,
    original: Option<Selection>,
    editor: Editor,
    choices: Vec<(String, String, bool)>,
    menu: u64,
    generation: u64,
    token: u64,
    anchor: Option<[f64; 4]>,
    owner: u64,
    // The tip remains the owner until the new window displays this draft.
    opening: Option<u64>,
    mounted: Option<async_channel::Sender<()>>,
    initial_run: Option<Values>,
    current: Option<Box<dyn FnOnce() -> bool>>,
    document: u64,
    change: u64,
    pending: Option<PendingCommand>,
    composing: bool,
    choosing: bool,
    expanded: bool,
    full_input: bool,
    full_output: Option<Uuid>,
    publish_input: bool,
    publish_source: bool,
    waiting: Option<Watch>,
    note_saved: bool,
    note: Option<execution::Note>,
    saved_result: Option<(Uuid, Option<Range<usize>>)>,
}

pub enum Resolution {
    Save,
    Discard,
    Cancel,
}

pub enum Command {
    Close,
    New,
    Save,
    Remove,
    Resolve(Resolution),
    Choose {
        next: String,
        output: Option<String>,
    },
    Expand(Values),
    Run(Values),
    Stop(String),
    Retry(String),
    Checkpoint(String),
    Reread(String),
    Note(String),
    Ai(String),
    Qr(String),
    Pin(String),
    Full(String),
    Use(String),
    Restore,
    EditInput,
    Composition(bool),
    Input(Arc<str>),
    Name(String),
    Code(String),
    Enable(bool),
    Definitions(Vec<ActionParameter>),
}

struct PendingCommand {
    change: u64,
    command: Command,
    range: Option<Range<usize>>,
}

pub struct Presentation {
    pub document: String,
    pub title: String,
    pub choosing: bool,
    pub choices: Vec<(String, String, bool)>,
    pub name: Option<String>,
    pub code: Option<String>,
    pub input: Option<String>,
    pub trimmed: bool,
    pub output: Option<String>,
    pub shortened: bool,
    pub inline: bool,
    pub issue: String,
    pub revision: String,
    pub enabled: bool,
    pub busy: bool,
    pub unsaved: bool,
    pub reread: bool,
    pub note_saved: bool,
    pub pending: bool,
    pub dirty: bool,
    pub saved: bool,
    pub restore: bool,
    pub fields: Vec<view::Field>,
    pub definitions: Vec<ActionParameter>,
    pub watch: Option<Watch>,
}

pub enum Effect {
    Update,
    Confirm,
    Close,
    SavedClose,
    Persisted,
    Expand,
    Pin(Selection),
    AI(Selection),
    Qr(Selection),
}

const PREVIEW_LIMIT: usize = 16 * 1024;
fn preview(text: &str, all: bool) -> &str {
    if all || text.len() <= PREVIEW_LIMIT {
        return text;
    }
    text.char_indices()
        .nth(4096)
        .map_or(text, |(end, _)| &text[..end])
}
fn inline(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() < 110
        && !text.contains(['\n', '\r'])
        && text
            .chars()
            .map(|ch| if ch.is_ascii() { 8 } else { 15 })
            .sum::<usize>()
            <= 116
}

impl Pad {
    fn open(session: Rc<Session>, token: u64, request: Request, input: Selection) -> Option<Self> {
        if !session.tasks.owns(&input) {
            return None;
        }
        let text = input.single()?.text()?.to_owned();
        let mut pad = Pad {
            session: Some(session),
            input: Some(input),
            token,
            owner: token,
            anchor: request.anchor,
            mounted: request.mounted,
            current: request.current,
            choosing: request.script.is_none(),
            editor: Editor {
                catalog: Catalog {
                    english: request.english,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        pad.refresh(true)?;
        let scripts = &pad.editor.catalog.scripts;
        let selection = if let Some(selected) = &request.script {
            scripts.iter().find(|s| {
                s.enabled_as(selected.id) && s.revision("").as_ref() == Some(&selected.revision)
            })
        } else {
            scripts
                .iter()
                .find(|s| s.enabled_as(s.id))
                .or_else(|| scripts.first())
        }
        .cloned();
        let saved = selection.is_some();
        if !pad.choosing && !saved {
            return None;
        }
        let entry = selection.unwrap_or_else(|| Entry::blank(true, Uuid::new_v4()));
        pad.select(entry, saved);
        let draft = pad.editor.draft.as_mut()?;
        draft.input = text;
        let arguments = request.script.and_then(|s| s.overrides);
        if andthen_script_launch(
            !pad.choosing,
            saved,
            !draft.entry.fields().is_empty(),
            arguments.is_some(),
        )
        .run
        {
            pad.initial_run = Some(arguments.unwrap_or_default());
        }
        Some(pad)
    }

    fn refresh(&mut self, force: bool) -> Option<()> {
        self.sync_execution();
        let menu = menu::Projection::active_scripts();
        let session = self.session.as_ref()?;
        if crate::workspace::DesktopWorkspace::editor()
            .is_some_and(|active| !Rc::ptr_eq(&active, session))
        {
            return None;
        }
        let directory = session.directory.as_ref()?.try_borrow().ok()?;
        if !force && self.menu == menu.lease && self.generation == directory.script_generation {
            return Some(());
        }
        self.generation = directory.script_generation;
        let catalog = &mut self.editor.catalog;
        catalog.scripts = directory.scripts().to_owned();
        catalog.titles = menu::Projection::active_shortcuts(catalog.english)
            .into_iter()
            .collect();
        self.choices = menu.chooser(catalog.english);
        self.menu = menu.lease;
        if let Some(draft) = &mut self.editor.draft
            && draft.stale(catalog)
        {
            draft.invalidate();
            self.waiting = None;
            self.editor.issue = catalog.stale(true).into();
        }
        Some(())
    }

    fn document(&self) -> String {
        format!("pad:{}:{}", self.token, self.document)
    }
    fn select(&mut self, entry: Entry, saved: bool) {
        self.prepared = None;
        let input = self
            .editor
            .draft
            .as_mut()
            .map(|d| (std::mem::take(&mut d.input), d.original_input.take()));
        self.waiting = None;
        self.editor.load(Some(entry), saved);
        if let Some((text, original)) = input
            && let Some(d) = self.editor.draft.as_mut()
        {
            d.input = text;
            d.original_input = original;
        }
        self.document += 1;
        self.change += 1;
        self.publish_source = true;
        self.publish_input = true;
    }

    fn commit(&mut self, delete: bool) -> bool {
        if self.composing {
            return false;
        }
        let Some(draft) = &self.editor.draft else {
            return false;
        };
        let Some(directory) = self.session.as_ref().and_then(|s| s.directory.as_ref()) else {
            return false;
        };
        let Ok(mut directory) = directory.try_borrow_mut() else {
            return false;
        };
        let result = directory.edit(directory::ScriptEdit {
            draft: draft.entry.clone(),
            original: draft.original.clone(),
            delete,
            english: self.editor.catalog.english,
        });
        drop(directory);
        let entry = match result {
            Ok(entry) => entry,
            Err(err) => {
                self.editor.issue = err;
                return false;
            }
        };
        if delete {
            let saved = entry.is_some();
            self.select(
                entry.unwrap_or_else(|| Entry::blank(true, Uuid::new_v4())),
                saved,
            );
        } else if let Some(next) = entry
            && let Some(draft) = self.editor.draft.as_mut()
        {
            draft.entry = next.clone();
            draft.original = Some(next);
            self.editor.issue.clear();
            self.publish_source = true;
        }
        self.refresh(true).is_some()
    }

    fn fields(&self, d: &Draft, expanded: bool) -> bool {
        expanded || !self.choosing && !d.running() && d.produced.is_none()
    }

    fn presentation(&mut self, owner: u64) -> Option<Presentation> {
        self.refresh(false)?;
        if self.owner != owner && self.opening != Some(owner) {
            return None;
        }
        let expanded = self.expanded && self.opening.is_none_or(|next| next == owner);
        let d = self.editor.draft.as_ref()?;
        let Body::Script { code, enabled } = &d.entry.body else {
            return None;
        };
        let source = expanded && std::mem::take(&mut self.publish_source);
        let input = expanded && std::mem::take(&mut self.publish_input);
        let issue = if !self.editor.parameter_issue.is_empty() {
            &self.editor.parameter_issue
        } else {
            &self.editor.issue
        };
        let output = d
            .output()
            .map(|text| preview(text, self.full_output == Some(d.revision)).to_owned());
        let choices = if self.choosing || expanded {
            self.choices
                .iter()
                .filter(|(_, _, enabled)| expanded || *enabled)
                .cloned()
                .collect()
        } else {
            vec![]
        };
        let unsaved = self.pending_save();
        let reread = self.unread().is_some();
        let busy = d.running() || self.note.is_some() && !unsaved && !reread;
        Some(Presentation {
            document: self.document(),
            title: self.editor.catalog.title(&d.entry).into(),
            choosing: self.choosing && !expanded,
            choices,
            name: source.then(|| d.entry.name.clone()),
            code: source.then(|| code.clone()),
            input: input.then(|| preview(&d.input, self.full_input).to_owned()),
            trimmed: !self.full_input && d.input.len() > PREVIEW_LIMIT,
            inline: !expanded
                && !d.running()
                && issue.is_empty()
                && output.as_deref().is_some_and(inline),
            output,
            shortened: d.output().is_some_and(|s| s.len() > PREVIEW_LIMIT),
            issue: issue.clone(),
            revision: d.revision.to_string(),
            enabled: *enabled,
            busy,
            unsaved,
            reread,
            note_saved: std::mem::take(&mut self.note_saved),
            pending: self.pending.is_some(),
            dirty: d.dirty(),
            saved: d.original.is_some(),
            restore: d.original_input.is_some(),
            fields: if self.fields(d, expanded) {
                self.editor.catalog.fields(d)
            } else {
                vec![]
            },
            definitions: if expanded {
                d.entry.fields().to_owned()
            } else {
                vec![]
            },
            watch: self.waiting.take(),
        })
    }

    fn command(
        &mut self,
        command: Command,
        range: Option<Range<usize>>,
        approved: bool,
    ) -> Option<Effect> {
        use Command::*;
        self.refresh(false)?;
        let draft = self.editor.draft.as_ref()?;
        let current =
            |value: &str| value.len() == 36 && Uuid::parse_str(value).ok() == Some(draft.revision);
        let busy = draft.running();
        if let Retry(revision) | Checkpoint(revision) = &command
            && self.pending_save()
        {
            if !current(revision) {
                return None;
            }
            self.resume_save(None)?;
            return Some(Effect::Update);
        }
        if self.expanded
            && let Composition(active) = command
        {
            self.composing = active;
            if self.composing {
                self.editor.draft.as_mut()?.invalidate();
                self.waiting = None;
            }
            return Some(Effect::Update);
        }
        if self.composing {
            return None;
        }
        if let Resolve(resolution) = command {
            let pending = self.pending.take()?;
            if pending.change != self.change || matches!(resolution, Resolution::Cancel) {
                return Some(Effect::Update);
            }
            let saved = matches!(resolution, Resolution::Save);
            if saved && !self.commit(false) {
                return Some(Effect::Update);
            }
            let effect = self
                .command(pending.command, pending.range, true)
                .unwrap_or(Effect::Update);
            return Some(if saved {
                if matches!(effect, Effect::Close) {
                    Effect::SavedClose
                } else {
                    Effect::Persisted
                }
            } else {
                effect
            });
        }
        if self.expanded
            && !approved
            && draft.dirty()
            && matches!(command, Choose { .. } | New | Close)
        {
            if self.pending.is_some() {
                return None;
            }
            self.pending = Some(PendingCommand {
                change: self.change,
                command,
                range,
            });
            return Some(Effect::Confirm);
        }
        match command {
            Close => return Some(Effect::Close),
            Expand(values) if !self.expanded => {
                if !busy && draft.produced.is_none() {
                    self.editor.draft.as_mut()?.arguments = values;
                }
                self.expanded = true;
                self.publish_input = true;
                self.publish_source = true;
                return Some(Effect::Expand);
            }
            Stop(revision) if current(&revision) && busy && draft.produced.is_none() => {
                self.editor.clear_output("stop", &revision);
                self.waiting = None;
                self.editor.issue = self.editor.catalog.text("已停止。", "Stopped.").into();
            }
            Run(values)
                if !busy && !self.choosing && !self.pending_save() && self.unread().is_none() =>
            {
                self.run(values)
            }
            Reread(revision) if current(&revision) => {
                let result = self.unread()?.reread();
                self.editor.issue = result
                    .err()
                    .map_or_else(String::new, |e| e.message(self.editor.catalog.english));
            }
            Retry(revision)
                if !busy
                    && current(&revision)
                    && self.unread().is_none()
                    && draft.produced.is_none()
                    && !self.editor.issue.is_empty() =>
            {
                self.retry()
            }
            Choose { next: key, output } if self.expanded || self.choosing => {
                if let Some(revision) = &output
                    && (!self.expanded
                        || !current(revision)
                        || draft.produced.is_none()
                        || draft.stale(&self.editor.catalog))
                {
                    return None;
                }
                let auto = self.choosing || output.is_some();
                let Some(next) = self
                    .editor
                    .catalog
                    .scripts
                    .iter()
                    .find(|e| {
                        e.revision("").as_deref() == Some(&key) && (!auto || e.enabled_as(e.id))
                    })
                    .cloned()
                else {
                    self.editor.issue = self.editor.catalog.stale(true).into();
                    return Some(Effect::Update);
                };
                if let Some(revision) = output {
                    self.apply_output(&revision, range)?;
                }
                let run = auto && next.fields().is_empty();
                self.choosing = false;
                self.select(next, true);
                if run {
                    self.run(Values::new())
                }
            }
            Note(revision) if !busy && !self.pending_save() && self.unread().is_none() => {
                self.save_note(self.editor.result(&revision, range)?)?
            }
            Ai(revision) => return Some(Effect::AI(self.editor.result(&revision, range)?)),
            Qr(revision) => return Some(Effect::Qr(self.editor.result(&revision, range)?)),
            Pin(revision) => return Some(Effect::Pin(self.editor.result(&revision, range)?)),
            Full(revision) if current(&revision) => {
                self.full_output =
                    (self.full_output != Some(draft.revision)).then_some(draft.revision);
            }
            Use(revision) => self.apply_output(&revision, range)?,
            _ if !self.expanded => return None,
            Save | Remove => {
                if self.commit(matches!(command, Remove)) {
                    return Some(Effect::Persisted);
                }
            }
            New => self.select(Entry::blank(true, Uuid::new_v4()), false),
            Restore => {
                self.input = Some(self.original.take()?);
                self.editor
                    .clear_output("restore", &draft.revision.to_string());
                self.publish_input = true;
                self.full_input = false;
            }
            EditInput => {
                self.publish_input = true;
                self.full_input = true;
            }
            Input(value) => {
                // An explicit edit always starts a local draft. Undoing to
                // identical bytes cannot recover the previous source.
                self.input = Some(
                    self.session
                        .as_ref()?
                        .tasks
                        .temporary(value.clone(), Origin::Authored),
                );
                self.full_input = true;
                self.editor.edit("input", &value);
                self.waiting = None;
            }
            Name(_) | Code(_) | Enable(_) | Definitions(_) => {
                let edited = match command {
                    Name(value) => self.editor.edit("name", &value),
                    Code(value) => self.editor.edit("body", &value),
                    Enable(on) if matches!(&draft.entry.body,Body::Script{enabled,..} if *enabled != on) => {
                        self.editor.edit("toggle", "")
                    }
                    Definitions(fields) => self.editor.define_parameters(fields),
                    _ => return None,
                };
                if edited {
                    self.change += 1;
                }
                if self.editor.draft.as_ref().is_none_or(|d| !d.running()) {
                    self.waiting = None;
                }
            }
            _ => return None,
        }
        Some(Effect::Update)
    }
}

pub fn has_windows() -> bool {
    WINDOWS.with_borrow(|all| !all.is_empty())
}

pub fn presentation(token: u64, owner: u64) -> Option<Presentation> {
    WINDOWS.with_borrow_mut(|all| all.get_mut(&token)?.presentation(owner))
}
/// Approval belongs to the exact failed attempt displayed by this window.
/// Dropping the callback cancels the prompt without touching the save.
pub fn request_discard(
    owner: u64,
    document: &str,
    revision: &str,
) -> Option<impl FnOnce() -> Option<u64> + use<>> {
    let revision = Uuid::parse_str(revision).ok()?;
    let document = document.to_owned();
    let eligible = move |pad: &Pad| {
        pad.owner == owner
            && pad.opening.is_none()
            && pad.document() == document
            && pad
                .editor
                .draft
                .as_ref()
                .is_some_and(|d| d.revision == revision)
    };
    let (token, pending) = WINDOWS.with_borrow(|all| {
        let pad = all.values().find(|p| eligible(p))?;
        Some((pad.token, pad.save_ticket()?))
    })?;
    Some(move || {
        WINDOWS.with_borrow_mut(|all| {
            let pad = all.get_mut(&token)?;
            pad.refresh(false)?;
            if !eligible(pad) {
                return None;
            }
            pad.resume_save(Some(pending))?;
            Some(token)
        })
    })
}

/// Resolve the originating window and map byte offsets only within its exact preview.
/// A stale or unmappable fragment must never become the entire result.
fn with_pad<T>(
    owner: u64,
    id: &str,
    fragment: Option<(&str, Range<usize>)>,
    read: impl FnOnce(&mut Pad, Option<Range<usize>>) -> Option<T>,
) -> Option<T> {
    let (token, _) = id.strip_prefix("pad:")?.split_once(':')?;
    WINDOWS.with_borrow_mut(|all| {
        let pad = all.get_mut(&token.parse::<u64>().ok()?)?;
        if pad.owner != owner || pad.document() != id {
            return None;
        }
        let range = if let Some((displayed, range)) = fragment {
            let draft = pad.editor.draft.as_ref()?;
            if range.is_empty()
                || displayed.get(range.clone()).is_none()
                || displayed != preview(draft.output()?, pad.full_output == Some(draft.revision))
            {
                return None;
            }
            Some(range)
        } else {
            None
        };
        read(pad, range)
    })
}

pub fn dispatch(
    owner: u64,
    id: &str,
    command: Command,
    fragment: Option<(&str, Range<usize>)>,
) -> Option<(u64, Effect)> {
    use Command::*;
    with_pad(owner, id, fragment, |pad, range| {
        if (pad.initial_run.is_some() || pad.mounted.is_some()) && !matches!(command, Close)
            || pad.opening.is_some() && !matches!(command, Close | Stop(_))
            || range.is_some()
                && !matches!(
                    command,
                    Note(_)
                        | Ai(_)
                        | Qr(_)
                        | Use(_)
                        | Choose {
                            output: Some(_),
                            ..
                        }
                )
        {
            return None;
        }
        Some((pad.token, pad.command(command, range, false)?))
    })
}

pub fn output_selection(
    owner: u64,
    id: &str,
    revision: &str,
    fragment: Option<(&str, Range<usize>)>,
) -> Option<Selection> {
    with_pad(owner, id, fragment, |pad, range| {
        if pad.initial_run.is_some() || pad.mounted.is_some() || pad.composing {
            return None;
        }
        pad.refresh(false)?;
        pad.editor.result(revision, range)
    })
}

/// An expanded pad can display a temporary result as its next input.
/// The editor's text alone doesn't identify the original selection.
pub fn input_fragment(
    owner: u64,
    id: &str,
    revision: &str,
    displayed: &str,
    range: std::ops::Range<usize>,
) -> Option<Selection> {
    let (token, _) = id.strip_prefix("pad:")?.split_once(':')?;
    WINDOWS.with_borrow(|all| {
        let pad = all.get(&token.parse::<u64>().ok()?)?;
        let draft = pad.editor.draft.as_ref()?;
        if pad.owner != owner
            || !pad.expanded
            || pad.composing
            || pad.document() != id
            || Uuid::parse_str(revision).ok() != Some(draft.revision)
        {
            return None;
        }
        let input = pad.input.as_ref()?;
        let item = input.single()?;
        if !pad.session.as_ref()?.tasks.owns(input)
            || item.text()? != draft.input
            || displayed != preview(&draft.input, pad.full_input)
        {
            return None;
        }
        displayed.get(range.clone())?;
        Some(item.clone().fragment(range).ok()?.into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;
    use andthen_storage::live::Live;

    fn fixture(run: impl FnOnce(Rc<Session>, Entry)) {
        fixture_at(|session, entry, _| run(session, entry))
    }
    fn fixture_at(run: impl FnOnce(Rc<Session>, Entry, &std::path::Path)) {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let session = Rc::new(Session::open(Live::open(&root, false, 1 << 27).unwrap()));
        fixture::bind(&session);
        let first = session.directory.as_ref().unwrap().borrow().scripts()[0].clone();
        run(session, first, &root);
        fixture::drain();
        std::fs::remove_dir_all(root).unwrap();
    }
    fn request(script: &Entry) -> Request {
        Request {
            script: Some(menu::Selection {
                id: script.id,
                revision: script.revision("").unwrap(),
                overrides: None,
            }),
            english: true,
            ..Default::default()
        }
    }
    fn mount_for_editing(pad: Pad) -> Pad {
        let token = pad.token;
        WINDOWS.with_borrow_mut(|all| all.insert(token, pad));
        presented(token);
        WINDOWS.with_borrow_mut(|all| all.remove(&token).unwrap())
    }

    #[test]
    fn selection_belongs_to_the_workspace_that_created_it() {
        fixture(|session, entry| {
            let old = Session::default()
                .tasks
                .temporary("previous", Origin::Selection);
            assert!(Pad::open(session.clone(), 1, request(&entry), old).is_none());
            let selection = session.tasks.temporary("current", Origin::Selection);
            let pad = Pad::open(session, 1, request(&entry), selection.clone()).unwrap();
            assert!(pad.input.unwrap().same_inputs(&selection));
        });
    }

    #[test]
    fn preview_can_retire_only_on_the_matching_initial_script_frame() {
        fixture(|session, entry| {
            for token in [44, 45, 46] {
                let (ready, ack) = async_channel::bounded(1);
                let mut req = request(&entry);
                req.mounted = Some(ready);
                let pad = Pad::open(
                    session.clone(),
                    token,
                    req,
                    session.tasks.temporary("one", Origin::Selection),
                )
                .unwrap();
                WINDOWS.with_borrow_mut(|all| all.insert(token, pad));
                assert!(!session.tasks.blocks_close());
                assert!(presentation(token, token).unwrap().watch.is_none());
                presented(token + 10);
                assert!(ack.try_recv().is_err());
                if token == 44 {
                    closed(token);
                    assert!(ack.is_closed());
                } else if token == 46 {
                    drop(ack);
                    presented(token);
                    assert!(presentation(token, token).is_none());
                    assert!(!session.tasks.blocks_close());
                } else {
                    presented(token);
                    presented(token);
                    assert!(ack.try_recv().is_ok());
                    assert!(presentation(token, token).unwrap().watch.is_some());
                    assert!(ack.try_recv().is_err());
                    closed(token);
                    fixture::drive();
                }
            }
        })
    }

    #[test]
    fn opening_a_tip_then_expanding_rejects_late_close_and_failed_mounts() {
        fixture(|session, _| {
            let prepare = |id, text: &str| {
                let input = session.tasks.temporary(text, Origin::Selection);
                let pad = Pad::open(session.clone(), id, Request::default(), input).unwrap();
                assert!(pad.status() > 0.);
                WINDOWS.with_borrow_mut(|all| all.insert(id, pad));
            };
            prepare(202, "second");
            assert!(presentation(202, 202).unwrap().choosing);

            let doc = presentation(202, 202).unwrap().document;
            assert!(dispatch(202, &doc, Expand(Values::new()), None).is_some());
            assert!(windows::transfer(202, 202, 204));
            assert_eq!(
                presentation(202, 204).unwrap().input.as_deref(),
                Some("second")
            );
            presented(204);
            closed(202);
            assert!(!presentation(202, 204).unwrap().choosing);
            prepare(205, "failed");
            closed(205);
            assert!(presentation(205, 205).is_none());
            closed(204);
        });
    }

    #[test]
    fn rejected_expansion_preserves_the_tip_and_its_worker_until_the_retry_is_presented() {
        fixture(|session, entry| {
            thread_local! {
                static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(2) };
                static CLOSED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
            }
            attach(Host {
                reserve: || NEXT.get(),
                english: || true,
                invalidate: None,
                present: |panel| {
                    assert!(panel.expanded);
                    assert_eq!(panel.owner, NEXT.get());
                    panel.owner != 3
                },
                refresh: |panel| {
                    if !panel.expansion_failed {
                        assert!(!panel.expanded);
                    }
                    assert_eq!(panel.owner, 1);
                },
                close: |owner| {
                    CLOSED.with_borrow_mut(|calls| calls.push(owner));
                    closed(owner);
                },
            });
            let pad = Pad::open(
                session.clone(),
                1,
                request(&entry),
                session.tasks.temporary("synthetic", Origin::Selection),
            )
            .unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(1, pad));
            presented(1);
            let mut tip = presentation(1, 1).unwrap();
            let watch = tip.watch.take().unwrap();
            let request = || {
                assert!(matches!(
                    dispatch(1, &tip.document, Expand(Values::new()), None),
                    Some((1, Effect::Expand))
                ));
                expand(1, 1);
            };
            request();
            assert!(!confirm_close(1));
            assert!(presentation(1, 1).unwrap().code.is_none());
            let candidate = presentation(1, 2).unwrap();
            assert!(candidate.busy && candidate.watch.is_none());
            fixture::drive();
            WINDOWS.with_borrow_mut(|all| {
                let pad = all.get_mut(&1).unwrap();
                assert!(pad.editor.observing(watch.id));
                assert_eq!(pad.owner, 1);
                assert!(pad.sync_execution());
            });
            closed(2);
            assert!(CLOSED.take().is_empty());
            assert!(presentation(1, 2).is_none());
            let restored = presentation(1, 1).unwrap();
            assert_eq!(restored.output.as_deref(), Some("c3ludGhldGlj"));
            assert!(restored.code.is_none() && restored.watch.is_none());

            NEXT.set(3);
            request();
            assert!(presentation(1, 1).is_some());
            NEXT.set(4);
            request();
            presented(2);
            closed(3);
            assert!(CLOSED.take().is_empty());
            let editor = presentation(1, 4).unwrap();
            assert_eq!(editor.input.as_deref(), Some("synthetic"));
            assert_eq!(editor.output, restored.output);
            assert!(editor.code.is_some() && editor.watch.is_none());
            presented(4);
            presented(4);
            assert_eq!(CLOSED.take(), [1]);
            assert!(presentation(1, 1).is_none());
            assert_eq!(presentation(1, 4).unwrap().output, restored.output);
            closed(4);
        });
    }

    #[test]
    fn an_expanding_tip_keeps_stop_until_the_target_accepts_the_same_execution() {
        use crate::workspace::{jobs, tasks::State};
        use std::task::{Context, Waker};
        fixture(|session, entry| {
            let mut draft = entry.clone();
            draft.body = Body::Script {
                code: "for (;;) {}".into(),
                enabled: true,
            };
            let script = session
                .directory
                .as_ref()
                .unwrap()
                .borrow_mut()
                .edit(directory::ScriptEdit {
                    draft,
                    original: Some(entry),
                    delete: false,
                    english: true,
                })
                .unwrap()
                .unwrap();
            let queue = jobs::bind();
            for (source, target, stop_before_ack) in [(507, 508, true), (509, 510, false)] {
                let input = session.tasks.temporary("running", Origin::Selection);
                let pad = Pad::open(session.clone(), source, request(&script), input).unwrap();
                WINDOWS.with_borrow_mut(|all| all.insert(source, pad));
                presented(source);
                let mut tip = presentation(source, source).unwrap();
                let watch = tip.watch.take().unwrap();
                let mut job = queue.try_recv().unwrap();
                assert!(
                    job.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(matches!(
                    session.tasks.observe(watch.id),
                    Some(State::Running)
                ));
                dispatch(source, &tip.document, Expand(Values::new()), None).unwrap();
                assert!(windows::transfer(source, source, target));
                let candidate = presentation(source, target).unwrap();
                assert!(candidate.busy && candidate.watch.is_none());
                let stop = |owner| dispatch(owner, &tip.document, Stop(tip.revision.clone()), None);
                assert!(stop(target).is_none());
                assert!(
                    dispatch(
                        source,
                        &tip.document,
                        Stop(Uuid::new_v4().to_string()),
                        None
                    )
                    .is_none()
                );
                if stop_before_ack {
                    stop(source).unwrap();
                }
                presented(target);
                presented(target);
                assert!(stop(source).is_none());
                if !stop_before_ack {
                    assert!(WINDOWS.with_borrow(|all| all[&source].editor.observing(watch.id)));
                    stop(target).unwrap();
                }
                assert!(watch.wakeups.is_closed());
                jobs::drive(job).unwrap();
                let stopped = presentation(source, target).unwrap();
                assert!(!stopped.busy && stopped.output.is_none() && stopped.watch.is_none());
                assert_eq!(stopped.issue, "Stopped.");
                assert!(queue.is_empty() && !session.tasks.blocks_close());
                closed(target);
            }
        });
    }

    #[test]
    fn expanded_tip_keeps_one_ticket_and_rejects_old_output_and_window() {
        fixture(|session, entry| {
            let token = 1;
            let pad = Pad::open(
                session.clone(),
                token,
                request(&entry),
                session.tasks.temporary("中文", Origin::Selection),
            )
            .unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(token, pad));
            presented(token);
            let mut tip = presentation(token, 1).unwrap();
            let watch = tip.watch.take().unwrap();
            WINDOWS.with_borrow(|all| {
                assert_eq!(all[&token].editor.draft.as_ref().unwrap().input, "中文")
            });
            assert!(tip.code.is_none() && tip.input.is_none());
            assert!(matches!(
                dispatch(1, &tip.document, Expand(Values::new()), None),
                Some((_, Effect::Expand))
            ));
            assert!(windows::transfer(token, 1, 2));
            assert!(dispatch(2, &tip.document, Stop(tip.revision.clone()), None).is_none());
            let editor = presentation(token, 2).unwrap();
            assert!(editor.busy && editor.watch.is_none() && editor.code.is_some());
            presented(2);
            assert!(dispatch(1, &tip.document, Stop(tip.revision.clone()), None).is_none());
            fixture::drive();
            WINDOWS.with_borrow_mut(|all| {
                let pad = all.get_mut(&token).unwrap();
                assert!(pad.editor.observing(watch.id));
                assert_eq!(pad.owner, 2);
                assert!(pad.sync_execution());
            });
            let output = presentation(token, 2).unwrap();
            assert_eq!(output.output.as_deref(), Some("5Lit5paH"));
            assert!(output_selection(2, &output.document, &tip.revision, None).is_none());
            assert!(dispatch(2, &output.document, Note(tip.revision.clone()), None).is_none());
            assert!(dispatch(1, &output.document, Note(output.revision.clone()), None).is_none());
            let selection = output_selection(2, &output.document, &output.revision, None)
                .expect("expected the current result");
            assert_eq!(selection.single().unwrap().text(), Some("5Lit5paH"));
            assert!(WINDOWS.with_borrow(|all| {
                selection.same_instance(&all[&token].editor.result(&output.revision, None).unwrap())
            }));
            let fragment = |owner, revision: &str, displayed: &str, range| {
                output_selection(owner, &output.document, revision, Some((displayed, range)))
            };
            let displayed = output.output.as_deref().unwrap();
            let part = fragment(2, &output.revision, displayed, 2..6).unwrap();
            assert_eq!(part.single().unwrap().text(), Some("it5p"));
            assert_eq!(part.retention(), selection.retention());
            assert_eq!(part.single().unwrap().range(), Some(2..6));
            assert!(fragment(1, &output.revision, displayed, 2..6).is_none());
            assert!(fragment(2, &tip.revision, displayed, 2..6).is_none());
            assert!(fragment(2, &output.revision, "stale", 0..1).is_none());
            assert!(fragment(2, &output.revision, displayed, 0..0).is_none());
            assert!(
                matches!(dispatch(2, &output.document, Pin(output.revision.clone()), None),
                Some((_, Effect::Pin(input))) if input.single().and_then(|s|s.text()) == Some("5Lit5paH"))
            );
            dispatch(2, &output.document, Use(output.revision.clone()), None).unwrap();
            let applied = presentation(token, 2).unwrap();
            assert_eq!(applied.input.as_deref(), Some("5Lit5paH"));
            let from_input = |owner, text: &str| {
                input_fragment(owner, &applied.document, &applied.revision, text, 2..6)
            };
            assert!(from_input(2, displayed).unwrap().same_inputs(&part));
            assert!(from_input(1, displayed).is_none());
            assert!(from_input(2, "changed!").is_none());
            dispatch(2, &applied.document, Restore, None).unwrap();
            assert!(from_input(2, displayed).is_none());
            assert_eq!(
                presentation(token, 2).unwrap().input.as_deref(),
                Some("中文")
            );
            closed(2);
            assert!(presentation(token, 2).is_none());
        });
    }

    #[test]
    fn script_actions_share_the_exact_fragment_of_a_shortened_preview() {
        fixture(|session, entry| {
            let owner = 504;
            let input = session.tasks.temporary("initial", Origin::Selection);
            let pad = Pad::open(session.clone(), owner, request(&entry), input).unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(owner, pad));
            presented(owner);
            fixture::drive();
            let id = presentation(owner, owner).unwrap().document;
            dispatch(owner, &id, Expand(Values::new()), None).unwrap();
            dispatch(
                owner,
                &id,
                Code("return 'before双语🌱after' + 'x'.repeat(20000)".into()),
                None,
            )
            .unwrap();
            dispatch(owner, &id, Run(Values::new()), None).unwrap();
            fixture::drive();
            let result = presentation(owner, owner).unwrap();
            assert!(result.shortened);
            let shown = result.output.as_deref().unwrap();
            let selected = |command: fn(String) -> Command| {
                dispatch(
                    owner,
                    &id,
                    command(result.revision.clone()),
                    Some((shown, 6..16)),
                )
            };
            assert!(
                dispatch(
                    owner,
                    &id,
                    Note(result.revision.clone()),
                    Some((shown, 7..16))
                )
                .is_none()
            );
            assert!(
                dispatch(
                    owner,
                    &id,
                    Note(result.revision.clone()),
                    Some((shown, 0..shown.len() + 1))
                )
                .is_none()
            );
            let fragment =
                output_selection(owner, &id, &result.revision, Some((shown, 6..16))).unwrap();
            let item = fragment.single().unwrap();
            assert_eq!(item.text(), Some("双语🌱"));
            assert_eq!(item.range(), Some(6..16));
            selected(Note).unwrap();
            assert!(presentation(owner, owner).unwrap().busy);
            assert!(matches!(selected(Ai), Some((_, Effect::AI(ai))) if ai.same_inputs(&fragment)));
            assert!(matches!(selected(Qr), Some((_, Effect::Qr(qr))) if qr.same_inputs(&fragment)));
            assert!(
                output_selection(owner, &id, &result.revision, None)
                    .unwrap()
                    .single()
                    .unwrap()
                    .text()
                    .unwrap()
                    .len()
                    > PREVIEW_LIMIT
            );
            fixture::drive();
            assert!(presentation(owner, owner).unwrap().note_saved);
            assert!(selected(Note).is_none());
            let reader = session.tasks.reader().unwrap();
            let page = reader.search(&Default::default(), 5, 0).unwrap();
            assert_eq!(page.total, 1);
            assert_eq!(
                reader
                    .resolve(&page.hits[0], None)
                    .unwrap()
                    .single()
                    .unwrap()
                    .text(),
                Some("双语🌱")
            );
            selected(Use).unwrap();
            assert_eq!(
                presentation(owner, owner).unwrap().input.as_deref(),
                Some("双语🌱")
            );
            assert!(selected(Note).is_none());
            closed(owner);
        });
    }

    #[test]
    fn same_text_edits_keep_the_next_script_run_local_after_source_deletion() {
        use crate::content::{Retention, access::Intent};
        fixture(|session, entry| {
            let tasks = &session.tasks;
            let reader = tasks.reader().unwrap();
            let original = reader
                .import_utf8(Intent::Confirm, || Ok(b"input".to_vec()))
                .unwrap();
            let owner = 32;
            let pad = Pad::open(session.clone(), owner, request(&entry), original.clone()).unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(owner, pad));
            presented(owner);
            fixture::drive();
            let tip = presentation(owner, owner).unwrap();
            let command = |action| dispatch(owner, &tip.document, action, None);
            command(Expand(Values::new())).unwrap();
            assert!(
                WINDOWS.with_borrow(|all| all[&owner]
                    .input
                    .as_ref()
                    .unwrap()
                    .same_instance(&original))
            );
            for text in ["input", "changed", "input"] {
                command(Input(text.into())).unwrap();
                WINDOWS.with_borrow(|all| {
                    let input = all[&owner].input.as_ref().unwrap();
                    assert_eq!(input.single().unwrap().text(), Some(text));
                    assert_eq!(input.retention(), Retention::Session);
                    assert_eq!(input.single().unwrap().origin(), Origin::Authored);
                    assert!(!input.same_instance(&original));
                });
            }
            assert!(command(Use(tip.revision.clone())).is_none());
            let id = original.single().unwrap().reference().id();
            {
                let _deletion = tasks.before_delete(&[id]).unwrap();
                tasks
                    .live
                    .get()
                    .unwrap()
                    .publish_record(false, |repo| repo.remove(&[id.to_string().to_uppercase()]))
                    .unwrap();
            }
            assert!(!original.valid());
            let count = || reader.search(&Default::default(), 10, 0).unwrap().total;
            let previous = count();
            command(Run(Values::new())).unwrap();
            assert!(command(Run(Values::new())).is_none());
            fixture::drive();
            let result = presentation(owner, owner).unwrap();
            assert_eq!(result.output.as_deref(), Some("aW5wdXQ="));
            assert_eq!(count(), previous);
            closed(owner);
        });
    }

    #[test]
    fn a_script_committed_before_first_observation_can_only_reread_its_result() {
        use crate::content::{Retention, access::Intent};
        use std::sync::atomic::Ordering;
        fixture(|session, entry| {
            let owner = 505;
            let tasks = &session.tasks;
            let reader = tasks.reader().unwrap();
            let input = reader
                .import_utf8(Intent::Confirm, || Ok(b"input".to_vec()))
                .unwrap();
            let pad = Pad::open(session.clone(), owner, request(&entry), input).unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(owner, pad));
            tasks
                .content
                .fail_certification
                .store(true, Ordering::Release);
            presented(owner);
            fixture::drive();
            let failed = presentation(owner, owner).unwrap();
            assert!(failed.reread && !failed.busy && !failed.unsaved);
            assert_eq!(failed.output.as_deref(), Some("aW5wdXQ="));
            let press = |command: fn(String) -> Command| {
                dispatch(
                    owner,
                    &failed.document,
                    command(failed.revision.clone()),
                    None,
                )
            };
            assert!(press(Retry).is_none() && press(Checkpoint).is_none());
            let copy = || output_selection(owner, &failed.document, &failed.revision, None);
            let frozen = copy().unwrap();
            assert_eq!(frozen.retention(), Retention::Session);
            let selected = || {
                output_selection(
                    owner,
                    &failed.document,
                    &failed.revision,
                    Some(("aW5wdXQ=", 1..5)),
                )
                .unwrap()
            };
            let marked = selected();
            tasks
                .content
                .fail_certification
                .store(false, Ordering::Release);
            tasks.configure_worker(None);
            press(Reread).unwrap();
            fixture::drive();
            let loaded = presentation(owner, owner).unwrap();
            assert!(
                !loaded.reread && loaded.issue.is_empty(),
                "{}",
                loaded.issue
            );
            assert_eq!(loaded.revision, failed.revision);
            assert!(selected().same_inputs(&marked));
            assert_eq!(selected().retention(), Retention::Session);
            assert_eq!(selected().single().unwrap().text(), Some("W5wd"));
            let page = reader.search(&Default::default(), 10, 0).unwrap();
            assert_eq!(page.total, 2);
            let stored = page
                .hits
                .iter()
                .map(|hit| reader.resolve(hit, None).unwrap())
                .find(|item| item.single().unwrap().text() == frozen.single().unwrap().text())
                .unwrap();
            assert_eq!(stored.retention(), Retention::Library);
            assert!(press(Reread).is_none());
            let id = stored.single().unwrap().reference().id();
            {
                let _deletion = tasks.before_delete(&[id]).unwrap();
                tasks
                    .live
                    .get()
                    .unwrap()
                    .publish_record(false, |repo| repo.remove(&[id.to_string().to_uppercase()]))
                    .unwrap();
            }
            assert!(!marked.valid() && copy().is_none());
            tasks.configure_worker(Some(fixture::worker()));
            dispatch(owner, &loaded.document, Expand(Values::new()), None).unwrap();
            let chain = Choose {
                next: entry.revision("").unwrap(),
                output: Some(loaded.revision.clone()),
            };
            assert!(dispatch(owner, &loaded.document, chain, None).is_none());
            assert!(press(Use).is_none());
            assert_eq!(
                presentation(owner, owner).unwrap().input.as_deref(),
                Some("input")
            );
            closed(owner);
        });
    }

    #[test]
    fn saving_a_note_keeps_the_script_result_as_the_next_exact_input() {
        fixture(|session, entry| {
            let original = session.tasks.temporary("private source", Origin::Selection);
            let owner = 404;
            let pad = Pad::open(session.clone(), owner, request(&entry), original.clone()).unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(owner, pad));
            presented(owner);
            let mut tip = presentation(owner, owner).unwrap();
            assert!(tip.watch.take().is_some());
            fixture::drive();
            let result = presentation(owner, owner).unwrap();
            let output = WINDOWS.with_borrow(|all| {
                all[&owner]
                    .editor
                    .draft
                    .as_ref()
                    .unwrap()
                    .produced
                    .clone()
                    .unwrap()
            });
            assert!(!original.same_inputs(&output));
            let save = || dispatch(owner, &result.document, Note(result.revision.clone()), None);
            assert!(save().is_some());
            assert!(save().is_none());
            assert!(presentation(owner, owner).unwrap().watch.is_some());
            fixture::drive();
            assert!(save().is_none());
            let saved = presentation(owner, owner).unwrap();
            assert!(saved.note_saved, "{}", saved.issue);
            let entries = session
                .tasks
                .reader()
                .unwrap()
                .search(&Default::default(), 10, 0)
                .unwrap();
            assert_eq!(entries.total, 1);
            assert_ne!(
                entries.hits[0].reference().unwrap(),
                output.single().unwrap().reference()
            );
            dispatch(owner, &saved.document, Expand(Values::new()), None).unwrap();
            let next = session
                .directory
                .as_ref()
                .unwrap()
                .borrow()
                .scripts()
                .iter()
                .find(|e| e.id != entry.id && e.enabled_as(e.id) && e.fields().is_empty())
                .unwrap()
                .revision("")
                .unwrap();
            let chain = Choose {
                next,
                output: Some(saved.revision.clone()),
            };
            dispatch(owner, &saved.document, chain, None).unwrap();
            WINDOWS.with_borrow(|all| {
                let pad = &all[&owner];
                assert!(pad.input.as_ref().unwrap().same_inputs(&output));
                assert!(pad.original.as_ref().unwrap().same_inputs(&original));
                assert!(pad.waiting.is_some());
            });
            closed(owner);
            fixture::drive();
            assert!(!session.tasks.blocks_close());
        });
    }

    #[test]
    fn the_original_tip_tracks_a_save_recovered_from_another_view() {
        resolve_note_save(false)
    }

    #[test]
    fn discarding_a_failed_note_requires_confirmation_for_the_latest_attempt() {
        resolve_note_save(true)
    }

    fn resolve_note_save(discard: bool) {
        fixture_at(|session, entry, root| {
            let owner = 425;
            let input = session.tasks.temporary("only the note", Origin::Selection);
            let pad = Pad::open(session.clone(), owner, request(&entry), input).unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(owner, pad));
            presented(owner);
            assert!(presentation(owner, owner).unwrap().watch.is_some());
            fixture::drive();
            let result = presentation(owner, owner).unwrap();
            dispatch(owner, &result.document, Note(result.revision.clone()), None).unwrap();
            assert!(presentation(owner, owner).unwrap().watch.is_some());
            let away = root.with_extension("detached");
            std::fs::rename(root, &away).unwrap();
            fixture::drive();
            let unsaved = presentation(owner, owner).unwrap();
            assert!(unsaved.unsaved);
            // A pending save has no direct discard command. Only the exact confirmation can remove it.
            assert!(
                request_discard(owner, &unsaved.document, &Uuid::new_v4().to_string()).is_none()
            );
            let prompt = || request_discard(owner, &unsaved.document, &unsaved.revision).unwrap();
            drop(prompt());
            assert_eq!(session.tasks.pending().len(), 1);
            let stale = prompt();
            let copy = output_selection(owner, &unsaved.document, &unsaved.revision, None)
                .expect("pending note hid the result");
            assert_eq!(
                copy.single().and_then(|s| s.text()),
                unsaved.output.as_deref()
            );
            assert!(
                matches!(dispatch(owner,&unsaved.document,Ai(unsaved.revision.clone()), None),Some((_,Effect::AI(ai))) if ai.same_inputs(&copy))
            );
            assert!(matches!(
                dispatch(owner, &unsaved.document, Expand(Values::new()), None),
                Some((_, Effect::Expand))
            ));
            assert!(
                dispatch(
                    owner,
                    &unsaved.document,
                    Note(unsaved.revision.clone()),
                    None
                )
                .is_none()
            );
            if discard {
                let first = session.tasks.pending()[0];
                let second = session.tasks.retry(first).unwrap().unwrap();
                fixture::drive();
                assert!(presentation(owner, owner).unwrap().unsaved);
                assert_ne!(first, session.tasks.pending()[0]);
                assert!(stale().is_none());
                std::fs::rename(&away, root).unwrap();
                assert_eq!(prompt()(), Some(owner));
                assert!(session.tasks.pending().is_empty());
                let current = presentation(owner, owner).unwrap();
                assert!(!current.unsaved && !current.note_saved);
                assert_eq!(current.output, unsaved.output);
                drop(second);
                closed(owner);
                return;
            }
            std::fs::rename(&away, root).unwrap();
            let pending = session.tasks.pending()[0];
            let other = session.tasks.retry(pending).unwrap().unwrap();
            assert!(presentation(owner, owner).unwrap().busy);
            fixture::drive();
            assert!(stale().is_none());
            let recovered = presentation(owner, owner).unwrap();
            assert!(
                recovered.note_saved
                    && recovered.issue.is_empty()
                    && !recovered.busy
                    && !recovered.unsaved,
                "save {} busy {} pending {} issue {}",
                recovered.note_saved,
                recovered.busy,
                recovered.unsaved,
                recovered.issue
            );
            assert!(!presentation(owner, owner).unwrap().note_saved);
            drop(other);
            WINDOWS.with_borrow_mut(|all| all.remove(&owner));
        })
    }

    #[test]
    fn failed_worker_retries_the_original_input_once_and_clears_the_error() {
        fixture(|session, entry| {
            let owner = 406;
            session
                .tasks
                .configure_worker(Some(crate::script::Runner::new(
                    std::env::temp_dir().join(Uuid::new_v4().to_string()),
                    true,
                )));
            let pad = Pad::open(
                session.clone(),
                owner,
                request(&entry),
                session.tasks.temporary("input", Origin::Selection),
            )
            .unwrap();
            WINDOWS.with_borrow_mut(|all| all.insert(owner, pad));
            presented(owner);
            let first = presentation(owner, owner).unwrap().watch.unwrap().id;
            fixture::drive();
            session.tasks.configure_worker(Some(fixture::worker()));
            let failed = presentation(owner, owner).unwrap();
            assert!(!failed.issue.is_empty());
            let retry = || {
                dispatch(
                    owner,
                    &failed.document,
                    Retry(failed.revision.clone()),
                    None,
                )
            };
            assert!(retry().is_some());
            assert!(retry().is_none());
            let retry = presentation(owner, owner).unwrap().watch.unwrap();
            assert_ne!(retry.id, first);
            fixture::drive();
            let completed = presentation(owner, owner).unwrap();
            assert!(completed.issue.is_empty() && !completed.busy);
            assert_eq!(completed.output.as_deref(), Some("aW5wdXQ="));
            closed(owner);
            assert!(!session.tasks.blocks_close());
        });
    }

    #[test]
    fn closing_a_running_window_settles_only_its_own_submission() {
        fixture(|session, entry| {
            let op = || {
                Pad::open(
                    session.clone(),
                    405,
                    request(&entry),
                    session.tasks.temporary("input", Origin::Selection),
                )
                .unwrap()
            };
            WINDOWS.with_borrow_mut(|all| all.insert(405, op()));
            presented(405);
            let old = presentation(405, 405).unwrap().watch.unwrap();
            closed(405);
            WINDOWS.with_borrow_mut(|all| all.insert(405, op()));
            presented(405);
            fixture::drive();
            assert!(old.wakeups.is_closed());
            assert!(presentation(405, 405).unwrap().busy);
            assert!(session.tasks.blocks_close());
            closed(405);
            fixture::drive();
            assert!(!session.tasks.blocks_close());
        });
    }

    #[test]
    fn window_close_prompt_tracks_edits_and_save_reloads_the_committed_source() {
        fixture(|session, entry| {
            let mut window = Pad::open(
                session.clone(),
                99,
                request(&entry),
                session.tasks.temporary("example", Origin::Selection),
            )
            .unwrap();
            window = mount_for_editing(window);
            window.command(Expand(Values::new()), None, false).unwrap();
            window
                .command(Code("return 'persisted'".into()), None, false)
                .unwrap();
            let id = window.document();
            WINDOWS.with_borrow_mut(|all| all.insert(99, window));
            assert!(!confirm_close(99));
            assert!(presentation(99, 99).unwrap().pending);
            dispatch(99, &id, Resolve(Resolution::Cancel), None).unwrap();
            assert!(presentation(99, 99).unwrap().dirty);
            assert!(!confirm_close(99));
            let effect = dispatch(99, &id, Resolve(Resolution::Save), None)
                .unwrap()
                .1;
            assert!(matches!(effect, Effect::SavedClose));
            assert!(confirm_close(99));
            let current = session.directory.as_ref().unwrap().borrow().scripts()[0].clone();
            assert!(matches!(&current.body,Body::Script{code,..} if code=="return 'persisted'"));
            closed(99);
        });
    }

    #[test]
    fn nested_quit_and_later_edits_invalidate_previous_approvals() {
        fixture(|session, entry| {
            let mut window = Pad::open(
                session.clone(),
                97,
                request(&entry),
                session.tasks.temporary("example", Origin::Selection),
            )
            .unwrap();
            window = mount_for_editing(window);
            window.command(Expand(Values::new()), None, false).unwrap();
            window
                .command(Code("return 'draft'".into()), None, false)
                .unwrap();
            let id = window.document();
            WINDOWS.with_borrow_mut(|all| all.insert(97, window));
            assert!(!windows::confirm_exit(
                |_| {
                    assert!(!windows::confirm_exit(|_| 2, || true));
                    2
                },
                || {
                    dispatch(97, &id, Code("return 'newer'".into()), None).unwrap();
                    true
                }
            ));
            assert!(!windows::confirm_exit(|_| 0, || true));
            assert!(windows::confirm_exit(|_| 2, || true));
            assert!(!confirm_close(97));
            assert!(matches!(
                dispatch(97, &id, Resolve(Resolution::Discard), None),
                Some((97, Effect::Close))
            ));
            closed(97);
        });
    }
    #[test]
    fn replacing_a_script_in_another_window_preserves_draft_and_blocks_stale_run() {
        fixture(|session, entry| {
            let mut left = Pad::open(
                session.clone(),
                1,
                request(&entry),
                session.tasks.temporary("left", Origin::Selection),
            )
            .unwrap();
            let mut right = Pad::open(
                session.clone(),
                2,
                request(&entry),
                session.tasks.temporary("right", Origin::Selection),
            )
            .unwrap();
            left = mount_for_editing(left);
            right = mount_for_editing(right);
            left.command(Expand(Values::new()), None, false).unwrap();
            right.command(Expand(Values::new()), None, false).unwrap();
            left.command(Code("return 'left'".into()), None, false)
                .unwrap();
            right
                .command(Code("return 'right'".into()), None, false)
                .unwrap();
            assert!(left.commit(false));
            assert!(!right.commit(false));
            right.command(Run(Values::new()), None, false).unwrap();
            let view = right.presentation(2).unwrap();
            assert!(view.dirty && view.watch.is_none() && !view.issue.is_empty());
            assert_eq!(view.code.as_deref(), Some("return 'right'"));
            assert!(
                Pad::open(
                    session.clone(),
                    3,
                    request(&entry),
                    session.tasks.temporary("", Origin::Selection)
                )
                .is_none()
            );
        });
    }
    #[test]
    fn argument_prompt_and_input_composition_survive_expansion_and_modal_reentry() {
        fixture(|session, entry| {
            let mut pad = Pad::open(
                session.clone(),
                1,
                request(&entry),
                session.tasks.temporary("first", Origin::Selection),
            )
            .unwrap();
            pad = mount_for_editing(pad);
            pad.command(Expand(Values::new()), None, false).unwrap();
            pad.command(
                Definitions(vec![ActionParameter {
                    id: Uuid::new_v4(),
                    key: "a".into(),
                    kind: andthen_core::ParameterKind::Toggle,
                    label: "A".into(),
                    options: vec![],
                    default_value: "true".into(),
                    default_source: None,
                }]),
                None,
                false,
            )
            .unwrap();
            let state = pad.presentation(1).unwrap();
            assert_eq!(state.fields.len(), 1);
            pad.command(Run([("a".into(), "false".into())].into()), None, false)
                .unwrap();
            let watch = pad.presentation(1).unwrap().watch.unwrap();
            let draft = pad.editor.draft.as_ref().unwrap();
            assert!(matches!(
                script::arguments(draft.entry.fields(), &draft.arguments).unwrap()["a"],
                script::Argument::Toggle(false)
            ));
            pad.command(Composition(true), None, false).unwrap();
            assert!(pad.command(Remove, None, false).is_none());
            fixture::drive();
            fixture::drive();
            assert!(!pad.editor.observing(watch.id));
            assert!(pad.presentation(1).unwrap().output.is_none());
            pad.command(Composition(false), None, false).unwrap();
            let generation = pad.change;
            assert!(matches!(
                pad.command(New, None, false),
                Some(Effect::Confirm)
            ));
            pad.command(Name("保存该输入".into()), None, false).unwrap();
            assert_ne!(generation, pad.change);
            WINDOWS.with_borrow_mut(|all| all.insert(1, pad));
            assert!(!windows::save(1, generation));
            assert!(dispatch(1, &state.document, Resolve(Resolution::Discard), None).is_some());
            assert_eq!(presentation(1, 1).unwrap().document, state.document);
            closed(1);
        })
    }
    #[test]
    fn empty_trial_is_an_input_and_a_trial_fragment_survives_changing_the_draft() {
        use crate::{operations::OperationId, workspace::tasks::State};
        fixture(|session, entry| {
            let id = entry.key();
            let edit = |op, value: &str| {
                session.edit_local(crate::Command { op, id: &id, value }, |_, _| panic!())
            };
            assert!(session.prepare_local(true));
            edit("action.select", "");
            edit("action.input", "input");
            let run = |code: &str| {
                edit("action.body", code);
                assert!(session.view().output.is_none());
                edit("action.run", "{}").unwrap();
                fixture::drive();
                session.view().script_state.unwrap()
            };
            let first = run("return ''");
            let process = |input: &Selection| {
                // The current unsaved script must not replace the saved
                // Base64 action offered in the ordinary menu.
                let choice = session
                    .tasks
                    .menu(input)
                    .into_iter()
                    .find(|c| c.offer.id == OperationId::Script(entry.id))
                    .unwrap();
                session
                    .tasks
                    .invoke(Uuid::new_v4(), &choice, Values::new())
                    .unwrap()
            };
            assert_eq!(session.view().output.as_deref(), Some(""));
            let original = session.script_output(&id, &first, None).unwrap();
            let empty = process(&original);
            fixture::drive();
            assert!(
                matches!(empty.snapshot().unwrap().state, State::Complete(items) if items.single().unwrap().text() == Some(""))
            );
            edit("action.run", "{}").unwrap();
            fixture::drive();
            let repeated = session.view().script_state.unwrap();
            assert_ne!(first, repeated);
            assert!(
                !session
                    .script_output(&id, &repeated, None)
                    .unwrap()
                    .same_inputs(&original)
            );
            let next = run("return 'a中文b'");
            assert!(session.script_output(&id, &first, None).is_none());
            assert!(session.script_output(&id, &next, Some(2..7)).is_none());
            let selected = session.script_output(&id, &next, Some(1..7)).unwrap();
            let accepted = process(&selected);
            edit("action.use", &serde_json::json!([next, 1..7]).to_string());
            assert_eq!(session.view().input, "中文");
            assert!(session.script_output(&id, &next, None).is_none());
            fixture::drive();
            assert!(
                matches!(accepted.snapshot().unwrap().state, State::Complete(items) if items.single().unwrap().text() == Some("5Lit5paH"))
            );
            assert_eq!(
                session
                    .tasks
                    .reader()
                    .unwrap()
                    .search(&Default::default(), 10, 0)
                    .unwrap()
                    .total,
                0
            );
        });
    }

    #[test]
    fn both_editors_keep_trials_private_and_an_admitted_fragment_outlives_the_draft() {
        use crate::{content::Retention, operations::OperationId, workspace::tasks::State};
        fixture_at(|session, entry, root| {
            let tasks = &session.tasks;
            let id = entry.key();
            let operation = OperationId::Script(entry.id);
            let revision = entry.operation_revision().unwrap();
            let source = tasks.temporary("abcd", Origin::Selection);
            let edit = |op, id: &str, value: &str| {
                session.edit_local(crate::Command { op, id, value }, |_, _| panic!())
            };
            assert!(session.prepare_local(true));
            edit("action.select", &id, "");
            edit("action.input", &id, "private");
            edit("action.body", &id, "return 'main:' + input");
            let main = edit("action.run", &id, "{}").unwrap();
            let mut pad =
                Pad::open(session.clone(), 1, Request::default(), source.clone()).unwrap();
            pad.command(Expand(Values::new()), None, false).unwrap();
            pad.command(
                Choose {
                    next: entry.revision("").unwrap(),
                    output: None,
                },
                None,
                false,
            )
            .unwrap();
            let saved_launch = pad.presentation(1).unwrap().watch.unwrap();
            pad.command(Code("return input + '双语🌱private'".into()), None, false)
                .unwrap();
            assert!(saved_launch.wakeups.is_closed());
            pad.command(Run(Values::new()), None, false).unwrap();
            let trial = pad.presentation(1).unwrap().watch.unwrap();
            assert_ne!(main.id, trial.id);
            // The directory and globally accessible execution still use v1.
            let menu = session.menu().unwrap();
            let saved = menu
                .items
                .iter()
                .find(|item| item.id == entry.id && item.script)
                .unwrap();
            assert_eq!(Some(&saved.revision), entry.revision("").as_ref());
            let official = tasks.action(operation, &source).unwrap();
            assert_eq!(official.offer.revision, revision);
            let run = tasks
                .invoke(Uuid::new_v4(), &official, Values::new())
                .unwrap();
            fixture::drive();
            fixture::drive();
            fixture::drive();
            fixture::drive();
            let State::Complete(original) = run.snapshot().unwrap().state else {
                panic!()
            };
            assert_eq!(original.single().unwrap().text(), Some("YWJjZA=="));
            assert_eq!(session.view().output.as_deref(), Some("main:private"));
            assert_eq!(
                pad.presentation(1).unwrap().output.as_deref(),
                Some("abcd双语🌱private")
            );
            let output = pad
                .editor
                .result(
                    &pad.editor.draft.as_ref().unwrap().revision.to_string(),
                    None,
                )
                .unwrap();
            assert_eq!(output.retention(), Retention::Session);
            let view = tasks.open(&[output]).unwrap();
            let mut part = view.row(view.rows().next().unwrap().0);
            part.range = Some(4..14);
            let fragment = tasks.pick(&[part]).unwrap();
            let save = tasks.save_note(fragment).unwrap();
            pad.command(Code("return 'different'".into()), None, false)
                .unwrap();
            drop(pad);
            drop(view);
            fixture::drive();
            let State::Complete(note) = save.snapshot().unwrap().state else {
                panic!()
            };
            assert_eq!(note.single().unwrap().text(), Some("双语🌱"));
            assert_eq!(note.single().unwrap().retention(), Retention::Library);

            session.reset_local();
            edit("action.newScript", "", "");
            let blank = session.view().id;
            edit("action.input", &blank, "new");
            edit("action.body", &blank, "return input + '!'");
            let fresh = edit("action.run", &blank, "{}").unwrap();
            fixture::drive();
            assert_eq!(session.view().output.as_deref(), Some("new!"));
            assert!(fresh.wakeups.is_closed());
            assert!(
                session.menu().unwrap().items.iter().all(|item| format!(
                    "script.{}",
                    item.id.to_string().to_ascii_uppercase()
                ) != blank)
            );
            drop(save);
            drop(run);
            drop(session);
            let reopened = Session::open(Live::open(root, true, 1 << 27).unwrap());
            assert_eq!(reopened.tasks.lookup(operation), Some(revision));
            let reader = reopened.tasks.reader().unwrap();
            let page = reader.search(&Default::default(), 20, 0).unwrap();
            assert_eq!(page.total, 1);
            assert_eq!(
                reader
                    .resolve(&page.hits[0], None)
                    .unwrap()
                    .single()
                    .unwrap()
                    .text(),
                Some("双语🌱")
            );
        })
    }
}
