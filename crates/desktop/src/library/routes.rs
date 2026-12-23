//! Shared GPUI end of the workspace library command stream. Device adapters
//! supply dialogs, codecs and bindings, never a second navigation policy.
use super::{batch, label, projection, runtime::Connection};
use crate::{capture::host::Decoded, shell};
use andthen_application::{
    BrowserEffect,
    library::{Decision, Effect, Error, Question, Work},
    pages::delivery::{
        HistoryCopy, TextJob,
        media::{File, Import, Imported},
    },
    removal::Applied,
    workspace::DesktopWorkspace,
};
use andthen_application::{
    input::output::{CopyIntent, Write},
    pages::delivery::media::{self, Output},
};
use andthen_core::browse::navigation::{Mode, Section};
use gpui::{AsyncApp, WindowId};
use gpui_component::{WindowExt, notification::Notification};
use std::path::PathBuf;
use uuid::Uuid;

/// Freeze user intent while dispatching the click. A native panel can keep
/// the platform event queue busy even before any background decoding begins.
pub(crate) enum Envelope {
    Library(Work, Option<CopyIntent>),
    Batch(batch::Request),
}
impl From<Work> for Envelope {
    fn from(work: Work) -> Self {
        Self::Library(work, None)
    }
}

pub(super) fn send(cmd: andthen_application::Command<'_>) {
    if let Some(binding) = Binding::active()
        && let Some(work) = Work::plan(cmd)
    {
        let copy = copy_for(cmd.op, cmd.value, crate::platform::copy_intent);
        crate::platform::queue_library(binding, Box::new(Envelope::Library(work, copy)));
    }
}

fn copy_for(op: &str, value: &str, issue: impl FnOnce() -> CopyIntent) -> Option<CopyIntent> {
    let copying = matches!(op, "copy" | "paths" | "preview.copy" | "batch.copy")
        || (op == "orphan" && value == "copy");
    copying.then(issue)
}

pub(super) fn batch(
    op: &str,
    id: &str,
    submission: Option<andthen_core::browse::batch::Submission>,
    fragment: Option<(gpui::SharedString, std::ops::Range<usize>)>,
) {
    if let Some(binding) = Binding::active() {
        let request = batch::Request {
            op: op.into(),
            id: id.into(),
            submission,
            fragment,
            copy: copy_for(op, "", crate::platform::copy_intent),
        };
        crate::platform::queue_library(binding, Box::new(Envelope::Batch(request)));
    }
}

pub(crate) fn schedule(work: impl Into<Envelope>) {
    if let Some(binding) = Binding::active() {
        crate::platform::queue_library(binding, Box::new(work.into()));
    }
}

pub(crate) fn services_changed() {
    andthen_application::editor::menu::Projection::refresh_local();
    schedule(Work::Project);
}

pub(crate) trait Presentation: 'static {
    fn ask(&self, question: Question<'_>) -> Decision;
    fn publish(cx: &mut AsyncApp, failed: bool);
    async fn export_location(cx: &mut AsyncApp) -> Option<PathBuf>;
    type Selection;
    type Grant;
    async fn choose(paths: Option<Vec<PathBuf>>, cx: &mut AsyncApp) -> Vec<Self::Selection>;
    fn access(file: Self::Selection) -> Option<(PathBuf, Self::Grant)>;
    fn import(file: File) -> Result<Imported, String>;
    fn encode(image: &[u8]) -> Option<Vec<u8>>;
    fn flatten(image: &[u8], marks: &[u8]) -> Option<Vec<u8>>;
    fn clipboard_bytes(ready: &media::Ready) -> Option<Vec<u8>>;
    fn write(item: &Output, extra: &[u8], ticket: CopyIntent) -> Write;
    async fn save(data: Output, window: WindowId, cx: &mut AsyncApp);
    fn capture();
    fn record();
    fn paste_access(cx: &mut AsyncApp);
    fn playback(cx: &mut AsyncApp);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Binding(u64, WindowId);

impl Binding {
    pub(crate) fn active() -> Option<Self> {
        Some(Self(
            DesktopWorkspace::generation()?,
            shell::library_window()?,
        ))
    }
    pub(crate) fn for_window(id: WindowId) -> Option<Self> {
        Self::active().filter(|binding| binding.1 == id)
    }
    pub(super) fn attached(self) -> bool {
        DesktopWorkspace::generation() == Some(self.0) && shell::library_window().is_some()
    }
    pub(crate) fn current(self) -> bool {
        Self::active() == Some(self)
    }
}

/// A save panel may outlive the selected record or the workspace that
/// decoded its pixels. Changing rows alone does not revoke an accepted export.
pub(crate) fn export_current(
    window: WindowId,
    input: &andthen_application::content::Selection,
) -> bool {
    shell::library_window() == Some(window)
        && DesktopWorkspace::application().is_some_and(|app| app.tasks.owns(input))
}

pub(super) fn notice(message: impl Into<String>, ok: bool, cx: &mut AsyncApp) {
    let message = message.into();
    cx.update(|cx| {
        shell::with_library(cx, |_, w, cx| {
            let note = if ok {
                Notification::success(message)
            } else {
                Notification::error(message)
            };
            w.push_notification(note, cx);
        });
    });
}

pub(super) fn read<P: Presentation>(mode: Mode, backwards: bool, cx: &mut AsyncApp) {
    projection::request(mode, backwards, cx, P::publish);
}
pub(crate) fn visit<P: Presentation>(section: Section, selected: Option<Uuid>, cx: &mut AsyncApp) {
    if let Some(app) = DesktopWorkspace::application() {
        app.visit_library(section, selected);
        read::<P>(Mode::Refresh, false, cx);
    }
}

pub(super) fn review<P: Presentation>(result: Applied, cx: &mut AsyncApp) {
    match result {
        Applied::Changed(items) => {
            cx.update(|cx| crate::quick::removed(&items, cx));
            read::<P>(Mode::Refresh, false, cx);
        }
        Applied::Project => P::publish(cx, false),
        Applied::Failed(reason) => {
            if reason == andthen_application::removal::Issue::Changed {
                read::<P>(Mode::Refresh, false, cx);
            } else {
                P::publish(cx, false);
            }
            notice(reason.message(crate::english()), false, cx);
        }
    }
}

pub(crate) async fn deliver<P: Presentation>(
    session: &Connection,
    port: &P,
    envelope: Envelope,
    cx: &mut AsyncApp,
) -> Option<()> {
    let (work, copy) = match envelope {
        Envelope::Library(work, copy) => (work, copy),
        Envelope::Batch(request) => return batch::route::<P>(request, cx),
    };
    let app = DesktopWorkspace::application()?;
    match app.resolve_library(work, crate::english())? {
        Effect::Read(mode, backwards) => read::<P>(mode, backwards, cx),
        Effect::Project => P::publish(cx, false),
        Effect::Player(op, id, value) => {
            crate::playback::perform(&op, id, &value, cx);
            P::publish(cx, false);
        }
        Effect::Begin(mode, unsaved) => match batch::begin(mode, unsaved) {
            Ok(()) => P::publish(cx, false),
            Err(issue) => notice(issue, false, cx),
        },
        Effect::Review(result) => review::<P>(result, cx),
        Effect::NewChat => crate::conversation::new_draft(),
        Effect::CopyOrphan(text) => {
            // Return directly on the original command. A deferred note event
            // would lose the clipboard version captured at the click.
            let ticket = copy?;
            cx.update(|cx| {
                shell::with_library(cx, |_, w, cx| {
                    let receipt = app.copy_temporary(&text, |value| {
                        crate::platform::publish_output_checked(w, value, ticket)
                    });
                    crate::platform::show_copy(Some(receipt), w, cx);
                });
            });
        }
        Effect::DiscardDraft(id) => {
            if crate::conversation::discard(&id) {
                read::<P>(Mode::Refresh, false, cx);
            }
        }
        Effect::Write(write) => {
            let owner = Binding::active();
            cx.spawn(async move |cx| {
                let outcome = write.complete().await;
                let Some(owner) = owner else { return };
                if !owner.attached() {
                    return;
                }
                // A replacement view of this catalog still needs the write,
                // but never the former window's selection or notification.
                match outcome {
                    Ok(Some(key)) if owner.current() => visit::<P>(Section::Notes, Some(key), cx),
                    Ok(_) => {
                        if let Some(app) = DesktopWorkspace::application()
                            && let Some(Effect::Read(mode, backwards)) =
                                app.resolve_library(Work::Reload, crate::english())
                        {
                            read::<P>(mode, backwards, cx);
                        }
                    }
                    Err(_) if !owner.current() => (),
                    Err(error) => {
                        let message = match error {
                            Error::Missing => label("记录已删除。", "The record was deleted."),
                            Error::Damaged => label(
                                "记录已损坏，请检查资料库。",
                                "The record is damaged. Check your library.",
                            ),
                            Error::Database(_) => label(
                                "无法保存更改，请检查资料库和剩余空间。",
                                "Could not save changes. Check your library and free space.",
                            ),
                        };
                        notice(message, false, cx);
                    }
                }
            })
            .detach();
        }
        Effect::Manage(op, id, value) => {
            super::management::run(session, Some((op, id, value)), true, cx)
        }
        Effect::RefreshStorage(report) => super::management::run(session, None, report, cx),
        Effect::Edit {
            op,
            id,
            value,
            interrupt,
        } => {
            let owner = Binding::active()?;
            if interrupt
                && (!matches!(port.ask(Question::StopScript), Decision::Accept) || !owner.current())
            {
                return None;
            }
            super::edit(
                app.editor(),
                &op,
                &id,
                &value,
                |delete, name| {
                    let answer = port.ask(if delete {
                        Question::Delete(name)
                    } else {
                        Question::Save(name)
                    });
                    if owner.current() {
                        answer as i32
                    } else {
                        Decision::Cancel as i32
                    }
                },
                cx,
            )
        }
        Effect::Playback => P::playback(cx),
        Effect::Media(effect, key) => {
            if let Some(job) = key.and_then(|key| HistoryCopy::plan(key, &effect, copy)) {
                let owner = Binding::active()?;
                cx.spawn(async move |cx| {
                    if let Err(code) = job.execute(|| owner.current()).await
                        && owner.current()
                    {
                        notice(
                            match code {
                                -602 => label(
                                    "设备不支持完整复制这些格式。",
                                    "The clipboard cannot preserve all selected formats.",
                                ),
                                -617 => label(
                                    "复制结果未知，未自动重试。",
                                    "Copy outcome unknown. No automatic retry.",
                                ),
                                _ => label(
                                    "未能复制，请核对所选历史和剪贴板。",
                                    "Could not copy. Check the selected event and clipboard.",
                                ),
                            },
                            false,
                            cx,
                        );
                    }
                })
                .detach();
                return None;
            }
            if let Some(job) = key.and_then(|key| TextJob::plan(key, &effect)) {
                cx.update(|cx| super::text::submit(job, copy, cx));
                return None;
            }
            match effect {
                BrowserEffect::Edit => edit_image(key?, Binding::active()?, cx),
                BrowserEffect::Import(paths) => import::<P>(paths, Binding::active()?, cx),
                BrowserEffect::PinVideo | BrowserEffect::PinRecording => {
                    crate::playback::perform("player.pin", key?, "", cx);
                }
                BrowserEffect::OpenHistory { event } => {
                    if !andthen_application::input::bubbles::open_history(key?, event) {
                        notice(
                            label(
                                "无法打开这条记录，请刷新后重试。",
                                "Couldn’t open this item. Refresh and try again.",
                            ),
                            false,
                            cx,
                        );
                    }
                }
                BrowserEffect::Warning => crate::feedback::recording_warning(cx),
                BrowserEffect::Capture => P::capture(),
                BrowserEffect::Record => P::record(),
                BrowserEffect::General => cx.update(|cx| shell::show("tab.general", true, cx)),
                BrowserEffect::ManagePins => cx.update(|cx| shell::show("pins", true, cx)),
                BrowserEffect::PasteAccess => P::paste_access(cx),
                op @ (BrowserEffect::Ocr | BrowserEffect::RepeatOcr) => {
                    crate::recognition::library(
                        key?,
                        op == BrowserEffect::RepeatOcr,
                        crate::platform::read_image,
                    );
                }
                action @ (BrowserEffect::Copy | BrowserEffect::Export | BrowserEffect::Qr) => {
                    transfer::<P>(key?, action, copy, cx)
                }
                _ => notice(
                    label(
                        "无法处理所选内容，请重新选择。",
                        "Could not use the selection. Select the item again.",
                    ),
                    false,
                    cx,
                ),
            }
        }
    }
    Some(())
}

fn edit_image(key: Uuid, owner: Binding, cx: &mut AsyncApp) {
    use andthen_application::{capture::edit::Edit, pages::delivery::media};
    let Some(job) = media::Work::plan(key, &BrowserEffect::Edit) else {
        return notice(
            label(
                "记录已变化，请重新选择。",
                "The item changed. Select it again.",
            ),
            false,
            cx,
        );
    };
    let Some(library) = DesktopWorkspace::library() else {
        return;
    };
    let guard = library.begin_transfer();
    let en = crate::english();
    cx.spawn(async move |cx| {
        let _guard = guard;
        let prepared = cx
            .background_executor()
            .spawn(async move { job.prepare_editor(en, Decoded::read) })
            .await;
        if !owner.current() {
            return;
        }
        match prepared.and_then(|(ready, image)| ready.finish(en).map(|data| (data, image))) {
            Ok((data, image)) => {
                if !image.open(Edit::library(&data)) {
                    notice(
                        label(
                            "无法打开图片，请重试。",
                            "Could not open the image. Try again.",
                        ),
                        false,
                        cx,
                    );
                }
            }
            Err(reason) => notice(reason, false, cx),
        }
    })
    .detach()
}

fn import<P: Presentation>(paths: Option<Vec<PathBuf>>, owner: Binding, cx: &mut AsyncApp) {
    let picker = if paths.is_none() {
        let Some(lease) = DesktopWorkspace::library().and_then(|l| l.reserve_import_picker())
        else {
            return;
        };
        Some(lease)
    } else {
        None
    };
    cx.spawn(async move |cx| {
        if !owner.current() {
            return;
        }
        let files = P::choose(paths, cx).await;
        drop(picker);
        if files.is_empty() || !owner.current() {
            return;
        }
        let Some(mut batch) = Import::begin(crate::english()) else {
            return;
        };
        // Bind the entire selection before the first decoder can yield.
        let jobs = files
            .into_iter()
            .map(|file| P::access(file).map(|(path, grant)| (batch.prepare(path), grant)))
            .collect::<Vec<_>>();
        for job in jobs {
            if !batch.current() {
                return;
            }
            let result = if let Some((job, _grant)) = job {
                cx.background_executor()
                    .spawn(async move { P::import(job) })
                    .await
            } else {
                Err(label("只支持本地文件。", "Choose a local file.").into())
            };
            if !batch.current() {
                return;
            }
            if let Some(item) = batch.accept(result) {
                crate::platform::recognize_image(item.id, item.version, &item.digest, None);
            }
        }
        if let Some((first, ok, message)) = batch.finish() {
            if owner.current() {
                if let Some(id) = first {
                    visit::<P>(Section::Images, Some(id), cx);
                }
                notice(message, ok, cx);
            } else if shell::library_window().is_some() && first.is_some() {
                cx.update(super::refresh);
            }
        }
    })
    .detach()
}

pub(crate) fn may_close<P: Presentation>(port: &P, cx: &mut AsyncApp) -> bool {
    if !crate::lifecycle::leave_library() {
        return false;
    }
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let Some(owner) = Binding::active() else {
        return false;
    };
    let approved = app.leave_library(|question| {
        if owner.current() {
            port.ask(question)
        } else {
            Decision::Cancel
        }
    });
    // Native save prompts can run a nested event loop before returning.
    if !owner.current() || !crate::lifecycle::finished_input() {
        return false;
    }
    if !approved {
        visit::<P>(Section::FollowUps, None, cx);
    }
    approved
}

fn transfer<P: Presentation>(
    id: Uuid,
    action: BrowserEffect,
    ticket: Option<CopyIntent>,
    cx: &mut AsyncApp,
) {
    let Some(owner) = Binding::active() else {
        return;
    };
    let Some(job) = media::Work::plan(id, &action) else {
        return notice(
            label(
                "记录已变化，请重新选择。",
                "The item changed. Select it again.",
            ),
            false,
            cx,
        );
    };
    let Some(library) = DesktopWorkspace::library() else {
        return;
    };
    let guard = library.begin_transfer();
    if action == BrowserEffect::Copy && ticket.is_none() {
        return notice(
            label(
                "复制请求已过期，请重试。",
                "This copy request expired. Try again.",
            ),
            false,
            cx,
        );
    }
    let en = crate::english();
    cx.spawn(async move |cx| {
        let _guard = guard;
        let prepared = cx
            .background_executor()
            .spawn(async move {
                let ready = job.load(en, P::flatten, P::encode)?;
                let extra = if ticket.is_some() {
                    P::clipboard_bytes(&ready).ok_or_else(|| {
                        label(
                            "无法准备剪贴板内容。",
                            "Could not prepare the clipboard contents.",
                        )
                        .to_owned()
                    })?
                } else {
                    Vec::new()
                };
                Ok::<_, String>((ready, extra))
            })
            .await;
        if !owner.current() {
            return;
        }
        let (ready, extra) = match prepared {
            Ok(prepared) => prepared,
            Err(reason) => return notice(reason, false, cx),
        };
        if action == BrowserEffect::Copy {
            if let Some(ticket) = ticket {
                copy::<P>(owner, ready, extra, ticket, cx).await
            }
            return;
        }
        match ready.finish(en) {
            Ok(data) if action == BrowserEffect::Export => P::save(data, owner.1, cx).await,
            Ok(data) if action == BrowserEffect::Qr => {
                if crate::recognition::library_codes(data) {
                    return;
                }
                notice(
                    label(
                        "无法打开图片，请重试。",
                        "Could not open the image. Try again.",
                    ),
                    false,
                    cx,
                )
            }
            Ok(_) => notice(
                label("操作已过期，请重试。", "This action expired. Try again."),
                false,
                cx,
            ),
            Err(reason) => notice(reason, false, cx),
        }
    })
    .detach()
}

async fn copy<P: Presentation>(
    owner: Binding,
    ready: media::Ready,
    extra: Vec<u8>,
    ticket: CopyIntent,
    cx: &mut AsyncApp,
) {
    use andthen_application::input::output::Receipt;
    if !ticket.current(&crate::platform::System) {
        return notice(
            label(
                "剪贴板已更新，未覆盖新内容。",
                "Clipboard changed. Kept the newer contents.",
            ),
            false,
            cx,
        );
    }
    let result = ready
        .copy(crate::english(), |item| {
            if owner.current() && ticket.current(&crate::platform::System) {
                P::write(item, &extra, ticket)
            } else {
                Write::Failed
            }
        })
        .await;
    let receipt = match result {
        Ok(receipt) => receipt,
        Err(reason) => {
            if owner.current() {
                notice(reason, false, cx);
            }
            return;
        }
    };
    let (message, success) = match receipt {
        Receipt::Unknown => (
            label(
                "复制结果未知，请先检查剪贴板。未自动重试。",
                "Copy outcome unknown. Check the clipboard. No automatic retry.",
            ),
            false,
        ),
        Receipt::Unsupported => (
            label(
                "原格式不可用，请尝试复制纯文本。",
                "Original format unavailable. Try copying plain text.",
            ),
            false,
        ),
        Receipt::Failed => (
            label(
                "未能复制，请检查文件和剪贴板权限。",
                "Couldn’t copy. Check the files and clipboard access.",
            ),
            false,
        ),
        receipt @ (Receipt::Copied | Receipt::Recording(_)) => {
            let recorded = if let Receipt::Recording(done) = receipt {
                let saved = done.recv().await == Ok(true);
                if !owner.attached() {
                    return;
                }
                if saved {
                    cx.update(super::refresh);
                    crate::quick::palette::history_changed();
                }
                saved
            } else {
                true
            };
            if recorded {
                (label("已复制", "Copied"), true)
            } else {
                (
                    label(
                        "已复制，但未能更新历史记录。",
                        "Copied, but history could not be updated.",
                    ),
                    false,
                )
            }
        }
    };
    if owner.current() {
        notice(message, success, cx)
    }
}

pub(crate) fn observe() {
    if let Some(library) = DesktopWorkspace::library() {
        library.observe_changes(
            || {
                schedule(Work::Reload);
                if DesktopWorkspace::management().is_some_and(|manager| manager.visible()) {
                    schedule(Work::RefreshStorage(false));
                }
            },
            || schedule(Work::Project),
        );
    }
}
pub(crate) fn reopen<P: Presentation>(cx: &mut AsyncApp) {
    observe();
    if let Some(library) = DesktopWorkspace::library() {
        cx.update(|cx| shell::show(library.section(), true, cx));
        read::<P>(Mode::Refresh, false, cx);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use andthen_application::platform::Sequence;
    #[test]
    fn only_copy_commands_reserve_the_board_before_enqueue() {
        for (op, value, copy) in [
            ("copy", "", true),
            ("copy", "plain", true),
            ("paths", "", true),
            ("orphan", "copy", true),
            ("preview.copy", "", true),
            ("batch.copy", "", true),
            ("export", "", false),
            ("orphan", "", false),
            ("preview.export", "", false),
            ("batch.export", "", false),
        ] {
            let item = copy_for(op, value, || CopyIntent::issue(Some(Sequence(44))));
            if !op.starts_with("batch.") {
                let id = "11111111-1111-1111-1111-111111111111";
                assert!(Work::plan(andthen_application::Command { op, id, value }).is_some());
            }
            assert_eq!(
                item.and_then(CopyIntent::sequence),
                copy.then_some(Sequence(44)),
                "{op}"
            );
        }
    }
}
