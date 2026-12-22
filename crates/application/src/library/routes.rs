//! Library messages are captured once, then resolved against the current
//! selection and page when their workspace and window accept the command.
use super::{Mutation, Write};
use crate::{
    BrowserCommand, BrowserEffect, Command, Destination,
    workspace::{Application, DesktopWorkspace},
};
use andthen_core::browse::navigation::{Mode, Section, Selection};
use uuid::Uuid;

pub enum Question<'a> {
    Delete(&'a str),
    Save(&'a str),
    StopScript,
}

pub enum Decision {
    Cancel = 0,
    Accept = 1,
    Discard = 2,
}

pub enum Work {
    Visit(Section),
    Project,
    Playback,
    Reload,
    Filter {
        section: String,
        scope: String,
        revision: u64,
        values: crate::filters::Values,
    },
    Browser(BrowserCommand),
    Batch(String, String, String),
    Inspector(String, String, String),
    Preview(String, String, String),
    Catalog(Mutation),
    Player(String, Uuid, String),
    Edit(String, String, String),
    Manage(String, String, String),
    RefreshStorage(bool),
}

impl Work {
    pub fn plan(target: Destination, cmd: Command<'_>) -> Option<Self> {
        let parts = |build: fn(String, String, String) -> Self| {
            Some(build(cmd.op.into(), cmd.id.into(), cmd.value.into()))
        };
        match target {
            Destination::Browser => {
                if let Some(section) = Section::parse(cmd.op) {
                    return Some(Self::Visit(section));
                }
                if cmd.op == "revealMovie" {
                    return Some(Self::Player(
                        "player.finder".into(),
                        cmd.id.parse().ok()?,
                        String::new(),
                    ));
                }
                if cmd.op == "save" {
                    return BrowserCommand::parse(Command {
                        op: "export",
                        ..cmd
                    })
                    .map(Self::Browser);
                }
                if cmd.op == "delete" && cmd.id.is_empty() {
                    let library = DesktopWorkspace::library()?;
                    let draft = library.browser_context(None).draft?;
                    return BrowserCommand::parse(Command { id: &draft, ..cmd }).map(Self::Browser);
                }
                BrowserCommand::parse(cmd).map(Self::Browser)
            }
            Destination::Batch => parts(Self::Batch),
            Destination::Storage => parts(Self::Manage),
            Destination::Player => Some(Self::Player(
                cmd.op.into(),
                cmd.id.parse().ok()?,
                cmd.value.into(),
            )),
            Destination::Filters => None,
            Destination::Inspector => parts(Self::Inspector),
            Destination::Preview => parts(Self::Preview),
            Destination::Actions => parts(Self::Edit),
        }
    }
}

/// Decisions that need a presentation, a worker, or a device. All changes
/// to the navigator have happened before the view receives this value.
pub enum Effect {
    Read(Mode, bool),
    Project,
    Playback,
    Batch(String, String, String),
    Begin(crate::BrowserBatch, bool),
    Review(crate::removal::Applied),
    Player(String, Uuid, String),
    Edit {
        op: String,
        id: String,
        value: String,
        interrupt: bool,
    },
    Manage(String, String, String),
    RefreshStorage(bool),
    Write(Write),
    NewChat,
    DiscardDraft(String),
    CopyOrphan(std::sync::Arc<str>),
    Media(BrowserEffect, Option<Uuid>),
}

impl Application {
    pub fn leave_library(&self, ask: impl Fn(Question<'_>) -> Decision) -> bool {
        let editor = self.editor();
        (!editor.interrupts_local(None) || matches!(ask(Question::StopScript), Decision::Accept))
            && editor.leave_local(|name| ask(Question::Save(name)) as i32)
    }

    pub fn library_closed(&self, english: bool) {
        self.editor().reset_local();
        self.removals.close_review();
        self.batch.close_window();
        self.library.close_page();
        self.management.visibility(false, english);
    }

    pub fn visit_library(&self, section: Section, id: Option<Uuid>) {
        if section != Section::FollowUps {
            self.editor().blur_local();
        }
        self.library.visit(section, id);
    }

    pub fn resolve_library(&self, work: Work, english: bool) -> Option<Effect> {
        let library = &self.library;
        let refresh = Effect::Read(Mode::Refresh, false);
        let filter = Effect::Read(Mode::Filter, false);
        Some(match work {
            Work::Visit(section) => {
                if library.section() == section.name() {
                    return None;
                }
                self.visit_library(section, None);
                refresh
            }
            Work::Reload => return library.request_reload().then_some(refresh),
            Work::Filter {
                section,
                scope,
                revision,
                values,
            } => {
                return library
                    .commit_filter(&section, &scope, revision, values)
                    .then_some(filter);
            }
            Work::Catalog(edit) => Effect::Write(self.commit_visible(edit)?),
            Work::Manage(op, id, value) => {
                return (library.section() == "storage").then_some(Effect::Manage(op, id, value));
            }
            Work::RefreshStorage(report) => Effect::RefreshStorage(report),
            Work::Project => Effect::Project,
            Work::Playback => Effect::Playback,
            Work::Edit(op, id, value) => {
                if library.section() != "followUps" {
                    return None;
                }
                let interrupt = self.editor().interrupts_local(Some(Command {
                    op: &op,
                    id: &id,
                    value: &value,
                }));
                Effect::Edit {
                    op,
                    id,
                    value,
                    interrupt,
                }
            }
            Work::Player(op, id, value) => {
                return library
                    .player_target(id, &op)
                    .then_some(Effect::Player(op, id, value));
            }
            Work::Batch(op, id, value) => Effect::Batch(op, id, value),
            Work::Inspector(op, id, value) => {
                use crate::inspector::Update;
                match library.command_inspector(&op, &id, &value)? {
                    Update::Project => Effect::Project,
                    Update::Reload => refresh,
                    Update::Recognize(id) => Effect::Media(BrowserEffect::RepeatOcr, Some(id)),
                }
            }
            Work::Preview(op, id, value) => {
                use crate::pages::preview::Effect as Preview;
                let action = match library.preview_action(&op, &id, &value)? {
                    Preview::Project => return Some(Effect::Project),
                    Preview::Seek(backwards) => {
                        return Some(Effect::Read(Mode::Preview, backwards));
                    }
                    Preview::Pin => {
                        crate::pages::delivery::pin(id.parse().ok()?, false, true);
                        return None;
                    }
                    Preview::Edit => BrowserEffect::Edit,
                    Preview::Export => BrowserEffect::Export,
                    Preview::Copy => BrowserEffect::Copy,
                };
                Effect::Media(action, Some(id.parse().ok()?))
            }
            Work::Browser(job) => {
                use BrowserEffect::*;
                let key = job.target.as_deref().and_then(|id| id.parse().ok());
                let context = library.browser_context(job.target.as_deref());
                match job.resolve_library(context, library) {
                    None | Some(ReplaceSelection { .. } | Dismiss) => Effect::Project,
                    Some(RequestClear { value }) => {
                        Effect::Review(self.removals.request(Some(&value)))
                    }
                    Some(ConfirmDelete) => Effect::Review(self.removals.request(None)),
                    Some(ReloadFilter) => filter,
                    Some(Reset) => {
                        library.reset_filter();
                        filter
                    }
                    Some(More) => Effect::Read(Mode::Older, false),
                    Some(Newer) => Effect::Read(Mode::Newer, false),
                    Some(action @ (Pin | Sample)) => {
                        crate::pages::delivery::pin(key?, matches!(action, Sample), false);
                        return None;
                    }
                    Some(Ai) => {
                        crate::pages::delivery::ask(key?, false, None, english);
                        return None;
                    }
                    Some(Info) => {
                        library.reveal_inspector(key?);
                        Effect::Project
                    }
                    Some(NewChat) => Effect::NewChat,
                    Some(CopyOrphan) => {
                        let draft = library
                            .drafts()
                            .note(key?)
                            .filter(|n| n.failure.is_some())?;
                        Effect::CopyOrphan(draft.text)
                    }
                    Some(DiscardDraft) => {
                        Effect::DiscardDraft(key?.to_string().to_ascii_uppercase())
                    }
                    Some(Reveal { value }) => match value.as_str() {
                        "select" => {
                            library.set_selection(Selection::single(Some(key?)));
                            Effect::Project
                        }
                        "preview" => {
                            library.open_preview(key?);
                            Effect::Project
                        }
                        _ => {
                            self.visit_library(Section::parse(&value)?, Some(key?));
                            refresh
                        }
                    },
                    Some(PrepareBatch { mode, flush }) => Effect::Begin(mode, !flush.is_empty()),
                    Some(action) => Effect::Media(action, key),
                }
            }
        })
    }
}

#[cfg(test)]
#[test]
fn orphan_copy_returns_the_failed_draft_on_the_original_request_only() {
    use andthen_core::browse::drafts::NoteResult;
    use andthen_storage::live::Live;

    let root = std::env::temp_dir().join(crate::library::new_record_id());
    {
        let _owner = DesktopWorkspace::isolated(Live::open(&root, false, 4096).unwrap());
        let app = DesktopWorkspace::application().unwrap();
        app.visit_library(Section::Notes, None);
        let book = app.library.drafts();
        let id = Uuid::new_v4();
        let (_, revision, _) = book.edit(id, 1, "base", "未保存的草稿", true).unwrap();
        book.finish(id, revision, NoteResult::Failed("conflict"));
        let request = |key: Uuid| {
            Work::plan(
                Destination::Browser,
                Command {
                    op: "orphan",
                    id: &key.to_string(),
                    value: "copy",
                },
            )
            .unwrap()
        };
        assert!(matches!(
            app.resolve_library(request(id), false),
            Some(Effect::CopyOrphan(text)) if text.as_ref() == "未保存的草稿"
        ));
        assert_eq!(book.orphan(None), Some(id));
        assert!(matches!(
            app.resolve_library(request(Uuid::new_v4()), false),
            Some(Effect::Project)
        ));
        let queued = request(id);
        app.visit_library(Section::Images, None);
        assert!(matches!(
            app.resolve_library(queued, false),
            Some(Effect::Project)
        ));
    }
    std::fs::remove_dir_all(root).unwrap();
}
