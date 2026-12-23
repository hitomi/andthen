//! A shared operation view. The workspace owns each execution. This view
//! owns only the selected input, result positions, form and subscription.
mod arguments;
#[cfg(feature = "operation-probe")]
pub(crate) mod probe;
mod tracking;
mod view;
mod window;
use gpui_component::input::TextareaState;
use tracking::Watch;
pub(crate) use view::reason;
pub(crate) use window::{open_selection, retire};

#[cfg(feature = "editor-probe")]
pub(crate) fn result_window() -> Option<AnyWindowHandle> {
    Some(window::current()?.0)
}
pub(crate) type Shortcut = (
    andthen_application::editor::menu::Projection,
    Option<String>,
);

use crate::library::label;
use andthen_application::{
    content::Selection, content::View, delivery::ExportFolder, operations::Choice,
    operations::Status, workspace::tasks::Error, workspace::tasks::ExecutionId,
    workspace::tasks::Pending, workspace::tasks::State, workspace::tasks::Subscription,
    workspace::tasks::Tasks,
};
use gpui::{prelude::*, *};
use std::{collections::HashMap, rc::Rc};
use uuid::Uuid;

pub(crate) const CARD_WIDTH: f32 = 482.;

pub(crate) fn error_message(error: Error) -> String {
    match error {
        Error::Rejected(Status::Forbidden(why) | Status::Unavailable(why)) => reason(why).into(),
        _ => error.message(crate::english()),
    }
}

pub(crate) struct Closed;
impl EventEmitter<Closed> for Panel {}

#[derive(Clone, Copy)]
enum Edit {
    Up,
    Duplicate,
    Remove,
    ReviewVideo,
    Representation(andthen_application::content::Representation),
    Role(andthen_application::content::Role),
}

enum Page {
    Reading,
    Reread(andthen_application::content::Committed),
    Content(Materials),
    Pending,
}

#[derive(Clone)]
struct Materials {
    view: View,
    selected: Option<Selection>,
    watch: Option<Rc<Watch>>,
}

impl Materials {
    fn open(tasks: &Tasks, inputs: &[Selection]) -> Result<Self, Error> {
        let view = tasks.open(inputs)?;
        let selected = Some(tasks.pick(&view.picks())?);
        Ok(Self {
            view,
            selected,
            watch: None,
        })
    }

    fn fragment(
        &self,
        tasks: &Tasks,
        displayed: &str,
        ranges: &[(std::ops::Range<usize>, bool)],
    ) -> Result<Selection, Error> {
        let [(range, _)] = ranges else {
            return Err(Error::Invalid);
        };
        let selected = self.selected.as_ref().ok_or(Error::Stale)?;
        if !tasks.owns(selected) || selected.single().is_none() {
            return Err(Error::Stale);
        }
        let (id, item) = self.view.rows().next().ok_or(Error::Stale)?;
        if range.is_empty() || item.text() != Some(displayed) {
            return Err(Error::Invalid);
        }
        let mut position = self.view.row(id);
        position.range = Some(range.clone());
        tasks.pick(&[position])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host {
    Dialog,
    Popup { token: u64 },
    Results,
}

pub(crate) struct Panel {
    tasks: Rc<Tasks>,
    focus: FocusHandle,
    page: Page,
    back: Vec<Page>,
    current: Option<Box<dyn Fn() -> bool>>,
    job: Option<Task<()>>,
    running: Option<Rc<Watch>>,
    choosing_folder: bool,
    reading: Option<Entity<TextareaState>>,
    previews: view::Previews,
    host: Host,
    receiving: Option<window::Request>,
    transferring: std::rc::Weak<()>,
    transferred: Option<Rc<dyn Fn()>>,
    issue: Option<String>,
    form: Option<Entity<arguments::Form>>,
    confirm: Option<Pending>,
    // Menu callbacks can outlive the selection or parameter form they display.
    intent: Uuid,
    revision: u64,
    offset: usize,
}

impl Panel {
    pub(crate) fn new(
        tasks: Rc<Tasks>,
        window: &mut Window,
        cx: &mut Context<Self>,
        host: Host,
    ) -> Self {
        cx.on_release(|panel, cx| panel.previews.clear(cx)).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            tasks,
            focus,
            page: Page::Pending,
            back: vec![],
            current: None,
            job: None,
            running: None,
            choosing_folder: false,
            reading: None,
            previews: Default::default(),
            host,
            receiving: None,
            transferring: Default::default(),
            transferred: None,
            issue: None,
            form: None,
            confirm: None,
            intent: Uuid::new_v4(),
            revision: 0,
            offset: 0,
        }
    }

    pub(crate) fn open(
        &mut self,
        read: Result<impl FnOnce() -> Result<Selection, Error> + Send + 'static, Error>,
        current: impl Fn() -> bool + 'static,
        shortcut: Option<Shortcut>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.page = Page::Reading;
        self.current = Some(Box::new(current));
        let read = match read {
            Ok(read) => read,
            Err(e) => return self.failed(e, cx),
        };
        let handle = window.window_handle();
        self.job = Some(cx.spawn(async move |weak, cx| {
            let selected = cx.background_executor().spawn(async move { read() }).await;
            let _ = handle.update(cx, |_, window, cx| {
                weak.update(cx, |panel, cx| {
                    match selected.and_then(|input| {
                        let mut materials =
                            Materials::open(&panel.tasks, std::slice::from_ref(&input))?;
                        // A toolbar request already carries an exact reader selection.
                        // Preserve it for a session that outlives this particular window.
                        if shortcut.is_some() {
                            materials.selected = Some(input)
                        }
                        Ok(materials)
                    }) {
                        Ok(materials) if panel.source_current() => {
                            panel.page = Page::Content(materials)
                        }
                        Ok(_) => return panel.failed(Error::Stale, cx),
                        Err(e) => return panel.failed(e, cx),
                    }
                    panel.changed(cx);
                    if let Some((projection, value)) = shortcut {
                        let Page::Content(Materials {
                            selected: Some(input),
                            ..
                        }) = &panel.page
                        else {
                            return;
                        };
                        use andthen_application::editor::menu::Launch;
                        let (choice, args) = match projection.shortcut(
                            value.as_deref(),
                            input,
                            matches!(panel.host, Host::Popup { .. }),
                            || panel.source_current(),
                        ) {
                            Some(Launch::Action(choice, args)) => (*choice, args),
                            Some(Launch::Conversation(mounted)) => {
                                let previous = std::mem::replace(&mut panel.page, Page::Reading);
                                panel.job = Some(cx.spawn(async move |weak, cx| {
                                    let accepted = mounted.recv().await.is_ok();
                                    let _ = weak.update(cx, |panel, cx| {
                                        if !accepted {
                                            panel.page = previous;
                                            return panel.show_issue(
                                                label(
                                                    "未能打开操作窗口，请重试。",
                                                    "Could not open the action window. Try again.",
                                                )
                                                .into(),
                                                cx,
                                            );
                                        }
                                        if !panel.source_current() {
                                            return panel.failed(Error::Stale, cx);
                                        }
                                        if let Some(done) = panel.transferred.clone() {
                                            cx.defer(move |_| done());
                                        } else {
                                            cx.emit(Closed)
                                        }
                                    });
                                }));
                                return;
                            }
                            None => return panel.show_issue(
                                label(
                                    "该操作已不可用，请重新选择操作。",
                                    "This action is no longer available. Choose an action again.",
                                )
                                .into(),
                                cx,
                            ),
                        };
                        if !choice.can_configure() {
                            panel.failed(Error::Rejected(choice.offer.status.clone()), cx)
                        } else if args.is_empty() {
                            panel.choose(panel.revision, &choice, window, cx)
                        } else {
                            panel.submit(panel.revision, &choice, args, cx)
                        }
                    }
                })
            });
        }));
    }

    pub(crate) fn on_transferred(&mut self, accepted: impl Fn() + 'static) {
        self.transferred = Some(Rc::new(accepted));
    }

    fn source_current(&self) -> bool {
        if let Page::Content(content) = &self.page
            && let Some(selected) = &content.selected
            && (!selected.valid() || content.view.revision() == 0)
        {
            return false;
        }
        // Once published, an output is independent of the source card.
        matches!(&self.page, Page::Content(c) if c.watch.is_some())
            || self.current.as_ref().is_none_or(|check| check())
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        self.intent = Uuid::new_v4();
        self.issue = None;
        self.confirm = None;
        self.offset = 0;
        self.reading = None;
        cx.notify();
    }

    fn failed(&mut self, error: Error, cx: &mut Context<Self>) {
        if let Error::CommittedUnavailable(ref receipt) = error
            && receipt.can_reread()
        {
            self.page = Page::Reread(receipt.clone());
        }
        self.show_issue(error_message(error), cx);
    }

    fn show_issue(&mut self, message: String, cx: &mut Context<Self>) {
        self.issue = Some(message);
        cx.notify();
    }

    fn reread(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Page::Reread(receipt) = &self.page else {
            return;
        };
        if !self.source_current() {
            return self.failed(Error::Stale, cx);
        }
        let Some(current) = self.current.take() else {
            return;
        };
        let receipt = receipt.clone();
        let read = self
            .tasks
            .reader()
            .map(|reader| move || reader.reread(&receipt));
        self.changed(cx);
        self.open(read, current, None, window, cx);
    }

    fn push(&mut self, page: Page, cx: &mut Context<Self>) {
        self.back.push(std::mem::replace(&mut self.page, page));
        self.changed(cx);
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.form.take().is_none() {
            let Some(previous) = self.back.pop() else {
                return;
            };
            self.page = previous;
        }
        window.focus(&self.focus, cx);
        self.changed(cx);
    }

    fn busy(&self) -> bool {
        self.choosing_folder || self.running.is_some() || self.receiving.is_some()
    }

    fn select(
        &mut self,
        revision: u64,
        positions: &[andthen_application::content::Pick],
        cx: &mut Context<Self>,
    ) {
        if revision != self.revision || self.busy() {
            return;
        }
        if !matches!(self.page, Page::Content(_)) || !self.source_current() {
            return self.failed(Error::Stale, cx);
        }
        match self.tasks.pick(positions) {
            Ok(selected) => self.chosen(selected, cx),
            Err(error) => self.failed(error, cx),
        }
    }

    fn chosen(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let Page::Content(content) = &self.page else {
            return;
        };
        let watch = content.watch.clone();
        match Materials::open(&self.tasks, &[selection]) {
            Ok(mut input) => {
                input.watch = watch;
                self.push(Page::Content(input), cx)
            }
            Err(error) => self.failed(error, cx),
        }
    }

    // External windows open a distinct page. Joining it to the previous
    // selection requires an explicit gesture, never a transfer callback.
    fn previous_selection(&self) -> Option<&Selection> {
        let Page::Content(previous) = self.back.last()? else {
            return None;
        };
        previous
            .selected
            .as_ref()
            .filter(|input| self.tasks.owns(input))
    }

    fn combine(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self.revision != revision || self.busy() || !self.source_current() {
            return;
        }
        let (
            Some(previous),
            Page::Content(Materials {
                selected: Some(input),
                ..
            }),
        ) = (self.previous_selection(), &self.page)
        else {
            return self.failed(Error::Stale, cx);
        };
        match Materials::open(&self.tasks, &[previous.clone(), input.clone()]) {
            Ok(content) => self.push(Page::Content(content), cx),
            Err(error) => self.failed(error, cx),
        }
    }

    fn fragment(&mut self, revision: u64, cx: &mut Context<Self>) -> Option<Selection> {
        if revision != self.revision || self.busy() {
            return None;
        }
        if !self.source_current() {
            self.failed(Error::Stale, cx);
            return None;
        }
        let (Some(reading), Page::Content(content)) = (&self.reading, &self.page) else {
            return None;
        };
        let field = reading.read(cx);
        match content.fragment(&self.tasks, &field.value(), &field.selections()) {
            Ok(selection) => Some(selection),
            Err(error) => {
                self.failed(error, cx);
                None
            }
        }
    }

    fn remove_unavailable(&mut self, revision: u64, expected: &[Uuid], cx: &mut Context<Self>) {
        if revision != self.revision || self.busy() {
            return;
        }
        let Page::Content(content) = &self.page else {
            return;
        };
        let mut keep = Vec::new();
        let mut missing = Vec::new();
        for ((id, item), pick) in content.view.positions().zip(content.view.picks()) {
            if item.is_some() {
                keep.push(pick)
            } else {
                missing.push(id)
            }
        }
        if missing != expected || keep.is_empty() {
            return self.failed(Error::Stale, cx);
        }
        match self.tasks.pick(&keep) {
            Ok(selection) => self.chosen(selection, cx),
            Err(error) => self.failed(error, cx),
        }
    }

    fn edit(&mut self, revision: u64, index: usize, action: Edit, cx: &mut Context<Self>) {
        if revision != self.revision || self.busy() {
            return;
        }
        if !self.source_current() {
            return self.failed(Error::Stale, cx);
        }
        let Page::Content(content) = &self.page else {
            return;
        };
        let Some(selected) = &content.selected else {
            return;
        };
        let mut positions = content.view.picks();
        if positions.len() != selected.items().len() || index >= positions.len() {
            return self.failed(Error::Stale, cx);
        }
        match action {
            Edit::ReviewVideo => {
                positions[index].representation =
                    Some(andthen_application::content::Representation::Video);
                let review = match self.tasks.review_video(&positions, index) {
                    Ok(review) => review,
                    Err(error) => return self.failed(error, cx),
                };
                self.push(Page::Reading, cx);
                let revision = self.revision;
                self.job = Some(cx.spawn(async move |weak, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { review() })
                        .await;
                    let _ = weak.update(cx, |panel, cx| {
                        if panel.revision != revision || !matches!(panel.page, Page::Reading) {
                            return;
                        }
                        let Some(previous) = panel.back.pop() else {
                            return;
                        };
                        panel.page = previous;
                        panel.changed(cx);
                        if !panel.source_current() {
                            return panel.failed(Error::Stale, cx);
                        }
                        match result {
                            Ok(input) => panel.chosen(input, cx),
                            Err(error) => panel.failed(error, cx),
                        }
                    });
                }));
                return;
            }
            Edit::Representation(representation) => {
                positions[index].representation = Some(representation)
            }
            Edit::Role(role) => positions[index].role = Some(role),
            Edit::Up if index > 0 => positions.swap(index, index - 1),
            Edit::Duplicate => positions.insert(index + 1, positions[index].clone()),
            Edit::Remove if positions.len() > 1 => {
                positions.remove(index);
            }
            _ => return,
        }
        match self.tasks.pick(&positions) {
            Ok(selection) => self.chosen(selection, cx),
            Err(error) => self.failed(error, cx),
        }
    }

    fn choices(&self) -> Vec<Choice> {
        let Page::Content(Materials {
            selected: Some(input),
            ..
        }) = &self.page
        else {
            return vec![];
        };
        let mut choices = self.tasks.menu(input);
        choices.sort_by_key(|c| !c.can_configure());
        choices
    }

    fn choose(
        &mut self,
        revision: u64,
        choice: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if revision != self.revision || self.busy() {
            return;
        }
        if !self.source_current() {
            return self.failed(Error::Stale, cx);
        }
        if choice.parameters().is_empty() {
            self.submit(revision, choice, HashMap::new(), cx);
            return;
        }
        let form = cx.new(|cx| arguments::Form::new(self.tasks.clone(), choice, window, cx));
        cx.subscribe_in(
            &form,
            window,
            move |panel, form, values: &arguments::Values, window, cx| {
                if panel.form.as_ref() == Some(form) {
                    let choice = form.read(cx).choice.clone();
                    panel.submit(panel.revision, &choice, values.0.clone(), cx);
                    if panel.form.is_none() {
                        window.focus(&panel.focus, cx);
                    }
                }
            },
        )
        .detach();
        self.form = Some(form);
        self.changed(cx);
    }

    fn submit(
        &mut self,
        revision: u64,
        choice: &Choice,
        values: HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        if revision != self.revision || self.busy() {
            return;
        }
        if !self.source_current() {
            return self.failed(Error::Stale, cx);
        }
        let Page::Content(Materials {
            selected: Some(input),
            ..
        }) = &self.page
        else {
            return;
        };
        if !choice.applies_to(input) {
            return self.failed(Error::Stale, cx);
        }
        if choice.needs_folder() {
            let choice = choice.clone();
            return self.choose_folder(cx, move |panel, dir| {
                if !panel.source_current()
                    || !matches!(&panel.page,Page::Content(materials)
                        if materials.selected.as_ref().is_some_and(|input|choice.applies_to(input)))
                {
                    return Err(Error::Stale);
                }
                panel
                    .tasks
                    .invoke_at(panel.intent, &choice, values, Some(dir))
                    .map(Some)
            });
        }
        let submitted = self.tasks.invoke(self.intent, choice, values);
        match submitted {
            Ok(subscription) => self.watch(subscription, cx),
            Err(e) => self.failed(e, cx),
        }
    }

    fn choose_folder(
        &mut self,
        cx: &mut Context<Self>,
        submit: impl FnOnce(&Self, ExportFolder) -> Result<Option<Subscription>, Error> + 'static,
    ) {
        let (intent, revision) = (self.intent, self.revision);
        self.choosing_folder = true;
        cx.notify();
        self.job = Some(cx.spawn(async move |weak, cx| {
            let prompt = cx.update(|cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(label("导出到此文件夹", "Export here").into()),
                })
            });
            let folder = match prompt.await {
                Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                    let path = paths.remove(0);
                    let english = crate::english();
                    Some(
                        cx.background_executor()
                            .spawn(async move { ExportFolder::open(&path, english) })
                            .await,
                    )
                }
                Ok(Ok(None)) => None,
                _ => Some(Err(Error::Denied)),
            };
            let _ = weak.update(cx, |panel, cx| {
                panel.choosing_folder = false;
                cx.notify();
                let Some(folder) = folder else { return };
                if panel.revision != revision || panel.intent != intent {
                    return panel.failed(Error::Stale, cx);
                }
                match folder.and_then(|dir| submit(panel, dir)) {
                    Ok(Some(subscription)) => panel.watch(subscription, cx),
                    Ok(None) => (),
                    Err(error) => panel.failed(error, cx),
                }
            });
        }));
    }

    fn retry(&mut self, item: Pending, cx: &mut Context<Self>) {
        if !matches!(self.page, Page::Pending) || self.busy() {
            return;
        }
        self.changed(cx);
        if item.needs_folder() {
            return self.choose_folder(cx, move |panel, dir| {
                if !matches!(panel.page, Page::Pending) {
                    return Err(Error::Stale);
                }
                panel.tasks.resume_at(item, Some(dir))
            });
        }
        match self.tasks.retry(item) {
            Ok(Some(subscription)) => self.watch(subscription, cx),
            Ok(None) => (),
            Err(e) => self.failed(e, cx),
        }
    }

    fn abandon(&mut self, item: Pending, cx: &mut Context<Self>) {
        if !matches!(self.page, Page::Pending) || self.busy() {
            return;
        }
        if self.confirm != Some(item) {
            self.confirm = Some(item);
            cx.notify();
            return;
        }
        self.changed(cx);
        if let Err(e) = self.tasks.abandon(item) {
            self.failed(e, cx);
        }
    }
}

#[cfg(test)]
mod copy_tests {
    use super::{Materials, Tasks};
    #[test]
    fn panel_fragment_keeps_temporary_authority_and_the_exact_original_range() {
        let tasks = Tasks::default();
        let source = tasks.temporary(
            "甲乙🌱乙🌱尾",
            andthen_application::content::Origin::Operation,
        );
        let reference = source.single().unwrap().reference();
        let panel = Materials::open(&tasks, &[source]).unwrap();
        let middle = panel
            .fragment(&tasks, "甲乙🌱乙🌱尾", &[(3..17, false)])
            .unwrap();
        let nested = Materials::open(&tasks, &[middle]).unwrap();
        let pick = |text, ranges: &[_]| nested.fragment(&tasks, text, ranges);
        let second = pick("乙🌱乙🌱", &[(7..14, true)]).unwrap();
        let item = second.single().unwrap();
        assert_eq!(item.reference(), reference);
        assert_eq!(
            item.retention(),
            andthen_application::content::Retention::Session
        );
        assert_eq!(item.range(), Some(10..17));
        assert_eq!(item.text(), Some("乙🌱"));
        assert!(pick("丙🌱乙🌱", &[(7..14, false)]).is_err());
        assert!(pick("乙🌱乙🌱", &[(0..3, false), (7..14, false)]).is_err());
        assert!(pick("乙🌱乙🌱", &[(8..14, false)]).is_err());
        nested.view.invalidate();
        assert!(!tasks.owns(&second));
        assert!(pick("乙🌱乙🌱", &[(7..14, false)]).is_err());
    }
}
