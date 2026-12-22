//! Each explicit capture, import or clipboard action is stored in the v1
//! catalog. System input and the database worker stay outside GPUI borrows.
use super::{
    System,
    capture::{self, Screen},
    commands, label,
};
use crate::library::{
    notes,
    routes::{self, Binding, Envelope},
    runtime::Hooks,
};
use crate::{platform::input::*, qr, shell};
use andthen_application::{
    filters::Update,
    input::output::{CopyIntent, Write},
    library::{Decision, Question, Work},
    local::browser::Surface,
    notes::DesktopNoteEvent,
    pages::delivery::media::{Output, Ready},
    workspace::DesktopWorkspace,
};
use andthen_core::browse::navigation::{Mode, Section};

use gpui::*;
use gpui_component::{WindowExt, notification::Notification};
use std::{path::PathBuf, sync::OnceLock};

#[derive(Default)]
struct Command {
    op: String,
    id: String,
    value: String,
}

struct Adapter {
    cx: AsyncApp,
    owner: AnyWindowHandle,
}
impl Adapter {
    fn new(cx: &AsyncApp, owner: AnyWindowHandle) -> Self {
        Self {
            cx: cx.clone(),
            owner,
        }
    }
    fn active(&self) -> bool {
        if crate::shell::library_window() != Some(self.owner.window_id()) {
            return false;
        }
        self.owner
            .update(&mut self.cx.clone(), |_, _, _| ())
            .is_ok()
    }
}

enum Event {
    Feedback(String),
    Show,
    Quit,
    Visit(u64, Section, Option<uuid::Uuid>),
    Library(Binding, Box<Envelope>),
    PickMovie(Binding),
    Note(u64, DesktopNoteEvent),
    Opened(AnyWindowHandle),
    Closed,
    Close(AnyWindowHandle),
    Command(Command),
    Clipboard(Binding, Result<Sequence, ReadError>),
}

static EVENTS: OnceLock<async_channel::Sender<Event>> = OnceLock::new();

pub(super) fn feedback(text: String) {
    queue(Event::Feedback(text));
}
pub(super) fn tray_command(op: &'static str) {
    match op {
        "library" => queue(Event::Show),
        "capture" => capture_command(),
        "quit" => queue(Event::Quit),
        _ => queue(Event::Command(Command {
            op: op.into(),
            ..Default::default()
        })),
    }
}
fn queue(event: Event) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send(event);
    }
}

impl From<andthen_application::Command<'_>> for Command {
    fn from(cmd: andthen_application::Command<'_>) -> Self {
        Self {
            op: cmd.op.into(),
            id: cmd.id.into(),
            value: cmd.value.into(),
        }
    }
}

// Device triggers never wait behind the library's modal or writer queue.
struct Trigger {
    generation: u64,
    pressed: std::time::Instant,
    screen: Option<Screen>,
    key: Option<(u32, Result<Sequence, ReadError>)>,
}
static TRIGGERS: OnceLock<async_channel::Sender<Trigger>> = OnceLock::new();
fn trigger(generation: u64, token: Option<u32>, pressed: std::time::Instant) {
    if let Some(tx) = TRIGGERS.get() {
        let _ = tx.try_send(Trigger {
            generation,
            pressed,
            screen: Screen::at_pointer(),
            key: token.map(|t| (t, System.sequence())),
        });
    }
}
pub(super) fn shortcut(token: u32, generation: u64) {
    // Called synchronously from the WM_HOTKEY message loop. Both ticks
    // count milliseconds since boot and wrap at the same 32-bit boundary.
    use windows_sys::Win32::{
        System::SystemInformation::GetTickCount, UI::WindowsAndMessaging::GetMessageTime,
    };
    let now = std::time::Instant::now();
    // SAFETY: neither function accepts pointers or creates an owned handle.
    let age = unsafe { GetTickCount().wrapping_sub(GetMessageTime() as u32) };
    let delay = std::time::Duration::from_millis(u64::from(age));
    if let Some(pressed) = now.checked_sub(delay) {
        trigger(generation, Some(token), pressed)
    }
}
fn capture_command() {
    if let Some(id) = DesktopWorkspace::generation() {
        trigger(id, None, std::time::Instant::now());
    }
}

fn install_activations(cx: &mut App) {
    let clipboard_item = commands::start(cx);
    let (tx, rx) = async_channel::unbounded();
    if TRIGGERS.set(tx).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            if DesktopWorkspace::generation() != Some(event.generation) {
                continue;
            }
            let host = Activation(cx, &event);
            let Some((token, revision)) = event.key else {
                host.capture(false);
                continue;
            };
            if let Some((id, binding)) = super::hotkey::pressed(token) {
                if id == andthen_application::preferences::hotkeys::windows::QR_OR_PIN {
                    clipboard_item(revision);
                } else if id == "资料库" {
                    queue(Event::Show);
                } else if let Some(app) = DesktopWorkspace::application()
                    && let Err(error) = app.activate(&host, &id, Some(binding), crate::english())
                    && let Some(message) = crate::feedback::failure(error)
                {
                    cx.update(|cx| crate::feedback::show(message, cx));
                }
            }
        }
    })
    .detach();
}
struct Activation<'a>(&'a AsyncApp, &'a Trigger);
impl Activation<'_> {
    fn capture(&self, repeat: bool) {
        let owner = self
            .0
            .update(|cx| cx.active_window().or_else(|| cx.windows().first().copied()));
        if let (Some(screen), Some(owner)) = (self.1.screen, owner)
            && andthen_application::workspace::timely(self.1.pressed.elapsed())
        {
            capture::open(screen, owner, repeat, self.1.pressed, self.0);
        } else {
            feedback(
                label(
                    "无法及时截取当前屏幕，请重试。",
                    "Could not capture the screen in time. Try again.",
                )
                .into(),
            );
        }
    }
}
impl andthen_application::workspace::ActivationPort for Activation<'_> {
    fn input(
        &self,
        action: &str,
        _binding: Option<andthen_application::preferences::tools::Shortcut>,
    ) -> Option<bool> {
        (action == "special").then(|| super::bubbles::special(self.0))
    }
    fn prepare(&self, step: andthen_application::workspace::Prepare) -> bool {
        use andthen_application::workspace::Prepare;
        match step {
            Prepare::Capturing => capture::active(),
            Prepare::CloseThumbnail => capture::close_thumbnail(),
            _ => false,
        }
    }
    fn execute(&self, command: andthen_core::input::shortcuts::workspace::Command) -> bool {
        use andthen_application::recording::panel::Intent;
        use andthen_core::input::shortcuts::workspace::Command::*;
        match command {
            CheckScreen | CheckControl => true,
            CaptureBusy => capture::focus(),
            RecordRegion => capture::record_region(),
            Record => super::recording::open(),
            RecordToggle => super::recording::shortcut(Intent::Toggle),
            RecordSnapshot => super::recording::shortcut(Intent::Snapshot),
            Previous | Capture => {
                self.capture(matches!(command, Previous));
                true
            }
            _ => false,
        }
    }
}

fn schedule(work: impl Into<Envelope>) {
    if let Some(binding) = Binding::active() {
        queue(Event::Library(binding, Box::new(work.into())));
    }
}
impl andthen_application::Services for System {
    fn submit(&self, action: andthen_application::Action<'_>) {
        use andthen_application::Action;
        let cmd = match action {
            Action::Shell(op) => {
                if let Some(section) = Section::parse(op) {
                    if Binding::active().is_some() {
                        return schedule(Work::Visit(section));
                    }
                    if let Some(generation) = DesktopWorkspace::generation() {
                        queue(Event::Visit(generation, section, None));
                    }
                    return;
                }
                Command {
                    op: op.into(),
                    ..Default::default()
                }
            }
            Action::Panel(panel, cmd) => Command {
                op: format!("panel.{panel}.{}", cmd.op),
                ..cmd.into()
            },
            Action::Catalog(edit) => return schedule(Work::Catalog(edit)),
            Action::Library(destination, cmd) => match cmd.op {
                "capture" => return capture_command(),
                "clipboard.read" | "video.pick" => {
                    if let Some(binding) = Binding::active() {
                        queue(if cmd.op == "video.pick" {
                            Event::PickMovie(binding)
                        } else {
                            Event::Clipboard(binding, System.sequence())
                        });
                    }
                    return;
                }
                "snipping" => cmd.into(),
                "qr" if cmd.id.is_empty() => cmd.into(),
                _ => {
                    if let Some(work) = Envelope::plan(destination, cmd) {
                        schedule(work)
                    }
                    return;
                }
            },
        };
        if cmd.op == "capture" {
            return capture_command();
        }
        queue(Event::Command(cmd))
    }
}

pub(crate) fn services_changed() {
    andthen_application::editor::menu::Projection::refresh_local();
    schedule(Work::Project);
}

pub(crate) fn show_conversation(id: uuid::Uuid) {
    if let Some(generation) = DesktopWorkspace::generation() {
        queue(Event::Visit(generation, Section::Conversations, Some(id)));
    }
}

pub(crate) fn apply_filter(section: &str, update: Update<'_>) {
    schedule(Work::Filter {
        section: section.into(),
        scope: update.scope.into(),
        revision: update.revision,
        values: update.values.clone(),
    });
}

pub(super) fn section() -> &'static str {
    DesktopWorkspace::library().map_or("library", |library| library.section())
}
pub(super) fn hooks() -> Hooks {
    Hooks {
        service,
        exit,
        credentials: crate::platform::bind_services,
        recording: crate::recorder::schedule_change,
        note: |key, event| queue(Event::Note(key, event)),
        dates: |reference| {
            let Ok(timestamp) = jiff::Timestamp::from_second((reference + 978_307_200.) as i64)
            else {
                return Default::default();
            };
            let local = timestamp.to_zoned(jiff::tz::TimeZone::system());
            (
                local.strftime("%Y-%m-%d").to_string(),
                local.strftime("%H:%M").to_string(),
            )
        },

        movie: super::video::supported,
        switched: || {},
        reload: routes::reopen::<Adapter>,
    }
}
fn service(
    stage: andthen_core::input::shortcuts::workspace::lifecycle::Service,
    denied: bool,
) -> bool {
    use andthen_core::input::shortcuts::workspace::lifecycle::Service::*;
    match stage {
        RestorePins | ReportStartup => return crate::lifecycle::service(stage, denied),
        StartClipboard => return super::bubbles::start(),
        StopClipboard => andthen_application::input::bubbles::stop(),
        BindKeys => super::hotkey::bind(),
        ReleaseKeys => super::hotkey::release(),
        StopPlayback => crate::playback::close(),
        CancelEditors => crate::capture::host::close_editors(),
        CheckHistory => return false,
        NotifyAnswer => queue(Event::Feedback(
            label("AI 回答已完成", "AI response ready").into(),
        )),
        _ => return false,
    }
    true
}

fn exit(action: i32) -> bool {
    crate::lifecycle::exit(action, None, |name, _| {
        use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
        let description = if crate::english() {
            format!("Save changes to “{name}”? Choose No to discard changes.")
        } else {
            format!("保存对「{name}」的修改吗？选「否」将放弃更改。")
        };
        match MessageDialog::new()
            .set_title("AndThen")
            .set_description(description.replace('\0', "�"))
            .set_buttons(MessageButtons::YesNoCancel)
            .show()
        {
            MessageDialogResult::Yes => 1,
            MessageDialogResult::No => 2,
            _ => 0,
        }
    })
    .unwrap_or(false)
}

pub(super) fn project(cx: &AsyncApp, failed: bool) {
    crate::library::projection::deliver(
        &mut cx.clone(),
        false,
        failed,
        |_| schedule(Work::RefreshStorage(true)),
        |cx| project(cx, false),
    );
}

pub(crate) fn refresh_library() {
    schedule(Work::Reload);
}

pub(crate) fn attached(surface: u8, w: &Window) {
    if surface == 0 {
        queue(Event::Opened(w.window_handle()));
    }
}
pub(crate) fn request_library_close(owner: AnyWindowHandle) -> bool {
    EVENTS
        .get()
        .is_some_and(|sender| sender.try_send(Event::Close(owner)).is_ok())
}

pub(crate) fn closed(surface: u8) {
    if surface == 0 {
        crate::library::cancel_probe();
        queue(Event::Closed);
    }
}
pub(super) fn warning(owner: AnyWindowHandle, cx: &mut AsyncApp, text: impl Into<SharedString>) {
    let _ = owner.update(cx, |_, w, cx| {
        w.push_notification(Notification::warning(text), cx);
    });
}

impl Surface for Adapter {
    fn active(&self) -> bool {
        Adapter::active(self)
    }
    fn render(&self, mode: Option<Mode>) {
        if !self.active() {
            return;
        }
        if let Some(mode) = mode {
            crate::library::projection::request(mode, false, &self.cx, |cx, failed| {
                project(cx, failed)
            });
        } else {
            project(&self.cx, false);
        }
    }
    fn warn(&self, text: &'static str) {
        warning(self.owner, &mut self.cx.clone(), text)
    }
    fn index(&self, job: andthen_application::input::monitor::Recognition) {
        super::recognize_image(job.id, job.version, &job.image, job.markup.as_deref())
    }
}

impl routes::Presentation for Adapter {
    const RICH_TEXT: bool = false;
    fn enqueue(work: Work) {
        schedule(work)
    }
    fn ask(&self, question: Question<'_>) -> Decision {
        use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
        let can_discard = matches!(question, Question::Save(_));
        let description = match (crate::english(), question) {
            (true, Question::StopScript) => "A script is running. Stop it and continue?".into(),
            (false, Question::StopScript) => "脚本正在运行。停止脚本并继续吗？".into(),
            (true, Question::Delete(name)) => format!("Delete “{name}”?"),
            (false, Question::Delete(name)) => format!("删除「{name}」？"),
            (true, Question::Save("")) => {
                "Save this new action? Choose No to discard changes.".into()
            }
            (false, Question::Save("")) => "保存新建的操作吗？选「否」将放弃更改。".into(),
            (true, Question::Save(name)) => {
                format!("Save changes to “{name}”? Choose No to discard changes.")
            }
            (false, Question::Save(name)) => {
                format!("保存对「{name}」的更改吗？选「否」将放弃更改。")
            }
        }
        .replace('\0', "�");
        let Ok(dialog) = self.owner.update(&mut self.cx.clone(), |_, w, _| {
            MessageDialog::new()
                .set_parent(w)
                .set_title("AndThen")
                .set_description(description)
                .set_buttons(if can_discard {
                    MessageButtons::YesNoCancel
                } else {
                    MessageButtons::YesNo
                })
        }) else {
            return Decision::Cancel;
        };
        let result = dialog.show();
        if !self.active() {
            return Decision::Cancel;
        }
        match result {
            MessageDialogResult::Yes => Decision::Accept,
            MessageDialogResult::No if can_discard => Decision::Discard,
            _ => Decision::Cancel,
        }
    }

    fn encode(image: &[u8]) -> Option<Vec<u8>> {
        super::clipboard_image::encode(image)
    }
    fn flatten(image: &[u8], marks: &[u8]) -> Option<Vec<u8>> {
        super::clipboard_image::flatten(image, marks)
    }
    fn clipboard_bytes(ready: &Ready) -> Option<Vec<u8>> {
        if ready.files().is_empty() {
            super::payload::dib(ready.composite())
        } else {
            super::payload::filenames(ready.files())
        }
    }
    fn write(item: &Output, extra: &[u8], ticket: CopyIntent) -> Write {
        let window = super::bubbles::owner();
        if window.is_null() || !ticket.current(&System) {
            return Write::Failed;
        }
        if item.files.is_empty() {
            super::copy(window, &item.composite, extra, ticket.sequence())
        } else {
            super::copy_files(window, extra, ticket.sequence())
        }
    }
    async fn save(data: Output, window: WindowId, cx: &mut AsyncApp) {
        let Some(owner) = cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()))
        else {
            return;
        };
        if owner.window_id() == window
            && let Err(issue) = super::enqueue_save(owner, None, data.composite)
        {
            warning(owner, cx, issue);
        }
    }
    fn capture() {
        capture_command()
    }
    fn record() {
        super::recording::open();
    }
    fn paste_access(cx: &mut AsyncApp) {
        cx.update(|cx| shell::show("tab.privacy", true, cx))
    }
    fn playback(cx: &mut AsyncApp) {
        project(cx, false)
    }
    fn publish(cx: &mut AsyncApp, failed: bool) {
        project(cx, failed)
    }
    async fn export_location(cx: &mut AsyncApp) -> Option<PathBuf> {
        export_location(cx).await
    }
    type Selection = PathBuf;
    type Grant = ();
    async fn choose(paths: Option<Vec<String>>, cx: &mut AsyncApp) -> Vec<Self::Selection> {
        if let Some(paths) = paths {
            return paths.into_iter().map(PathBuf::from).collect();
        }
        let Some(dialog) = cx.update(|cx| {
            shell::with_library(cx, |_, w, _| {
                rfd::AsyncFileDialog::new().set_parent(w).add_filter(
                    label("图片", "Images"),
                    &["png", "jpeg", "jpg", "gif", "webp", "bmp", "tiff", "tif"],
                )
            })
        }) else {
            return vec![];
        };
        dialog
            .pick_files()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|file| file.path().to_owned())
            .collect()
    }
    fn access(file: Self::Selection) -> Option<(PathBuf, Self::Grant)> {
        Some((file, ()))
    }
    fn import(
        file: andthen_application::pages::delivery::media::File,
    ) -> Result<andthen_application::pages::delivery::media::Imported, String> {
        file.publish_png()
    }
}

actions!(andthen_windows, [ShowLibrary]);
async fn export_location(cx: &mut gpui::AsyncApp) -> Option<PathBuf> {
    let dialog = cx.update(|cx| {
        shell::with_library(cx, |_, w, _| {
            rfd::AsyncFileDialog::new()
                .set_parent(w)
                .set_title(label("导出到文件夹", "Export to folder"))
        })
    })?;
    dialog.pick_folder().await.map(|f| f.path().to_owned())
}
pub(super) fn start(cx: &mut App) {
    // The first-run prompt can close before the library has opened.
    // Keep the event loop alive through that handoff.
    cx.set_quit_mode(gpui::QuitMode::Explicit);
    let (sender, receiver) = async_channel::unbounded();
    if EVENTS.set(sender).is_err() {
        return;
    }
    install_activations(cx);
    cx.bind_keys([KeyBinding::new("ctrl-shift-l", ShowLibrary, None)]);
    cx.on_action(|_: &ShowLibrary, _| queue(Event::Show));
    cx.spawn(async move |cx| {
        let Some(session) = super::startup::start(cx).await else {
            cx.update(|cx| cx.quit());
            return;
        };
        cx.update(crate::lifecycle::watch_windows);
        cx.update(super::clipboard::install);
        super::recording::install(cx);
        super::scan::install(cx);
        super::bubbles::install(cx);
        cx.update(super::hotkey::install);
        let mut adapter: Option<Adapter> = None;
        while let Ok(event) = receiver.recv().await {
            match (event, adapter.as_ref()) {
                (Event::Feedback(message), _) => cx.update(|cx| crate::feedback::show(message, cx)),
                (Event::Visit(generation, section, id), port) => {
                    if DesktopWorkspace::generation() != Some(generation) {
                        continue;
                    }
                    let Some(active) = DesktopWorkspace::application() else {
                        continue;
                    };
                    active.visit_library(section, id);
                    cx.update(|cx| shell::show(self::section(), true, cx));
                    if let Some(port) = port {
                        port.render(Some(Mode::Refresh));
                    }
                }
                (Event::Quit, _) => {
                    if DesktopWorkspace::should_terminate() {
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
                (Event::Show, _) => cx.update(|cx| shell::show(self::section(), true, cx)),
                (Event::Opened(owner), _) => {
                    let port = Adapter::new(cx, owner);
                    routes::observe::<Adapter>();
                    port.render(
                        (!matches!(section(), "followUps" | "storage")).then_some(Mode::Refresh),
                    );
                    adapter = Some(port);
                    if let Some(problem) = super::hotkey::failure() {
                        warning(owner, cx, problem);
                    }
                }
                (Event::Closed, _) => {
                    super::video::close();
                    adapter = None;
                }
                (Event::Command(cmd), _)
                    if matches!(cmd.op.as_str(), "library-fallback" | "qr") =>
                {
                    cx.update(|cx| qr::open(String::new(), cx))
                }
                (Event::Command(cmd), _) if cmd.op == "warning" => {
                    crate::feedback::recording_warning(cx);
                }
                (Event::Command(cmd), _) if cmd.op == "record" => {
                    super::recording::open();
                }
                (Event::Command(cmd), _) if cmd.op == "general" => {
                    cx.update(|cx| shell::show("tab.general", true, cx));
                }
                (Event::Command(cmd), _) if cmd.op == "pins" => {
                    cx.update(|cx| shell::show("pins", true, cx));
                }
                (Event::Command(cmd), _) if cmd.op.starts_with("pins.") => {
                    andthen_application::pins::registry::managed::visibility(&cmd.op);
                }
                (Event::Command(cmd), _)
                    if matches!(
                        cmd.op.as_str(),
                        "settings"
                            | "tab.ai"
                            | "tab.general"
                            | "tab.shortcuts"
                            | "tab.privacy"
                            | "tab.capture"
                            | "tab.advanced"
                    ) =>
                {
                    cx.update(|cx| shell::show(&cmd.op, true, cx));
                }
                (Event::Command(cmd), _) if cmd.op == "panel.1.add" => {
                    crate::preferences::choose_applications(&cmd.id, cx, || {
                        let files = rfd::FileDialog::new()
                            .add_filter("Application", &["exe"])
                            .pick_files()?;
                        Some(
                            files
                                .into_iter()
                                .map(|path| super::executable_id(&path))
                                .collect(),
                        )
                    });
                }
                (Event::Command(cmd), _) if cmd.op == "panel.1.history" && cmd.value == "1" => {
                    cx.update(super::startup::enable_history);
                }
                (Event::Command(cmd), _) if cmd.op == "snipping" => {
                    if !cx
                        .background_executor()
                        .spawn(async { capture::snipping_tool() })
                        .await
                    {
                        feedback(
                            label("无法启动系统截图工具。", "Could not open Snipping Tool.").into(),
                        );
                    }
                }
                (Event::Command(_), _) => continue,
                (Event::Note(token, ev), port) => match notes::receive(token, ev, cx) {
                    Some(notes::Update::Open(id)) => {
                        if let Some(active) = DesktopWorkspace::application() {
                            active.visit_library(Section::Notes, Some(id));
                            cx.update(|cx| shell::show("notes", true, cx));
                            if let Some(port) = port {
                                port.render(Some(Mode::Refresh));
                            }
                        }
                    }
                    Some(notes::Update::Redraw) => project(cx, false),
                    None => (),
                },
                (_, None) => continue,
                (Event::Close(owner), Some(port)) => {
                    if owner.window_id() == port.owner.window_id()
                        && routes::may_close(port, cx)
                        && port.active()
                    {
                        let _ = owner.update(cx, |_, w, cx| {
                            if crate::lifecycle::before_close(w.window_handle().window_id(), cx) {
                                w.remove_window();
                            }
                        });
                    }
                }
                (Event::PickMovie(binding), Some(port)) => {
                    if binding.current() && port.active() {
                        crate::playback::choose(cx);
                    }
                }
                (Event::Library(binding, work), Some(port)) => {
                    if !binding.current() || !port.active() {
                        continue;
                    }
                    routes::deliver(&session, port, *work, cx);
                }
                (Event::Clipboard(binding, seq), Some(port)) => {
                    if !binding.current() || !port.active() {
                        continue;
                    }
                    let result = cx
                        .background_executor()
                        .spawn(async move { System.read(seq?, ContentKind::ImageOrText) })
                        .await;
                    if !binding.current() {
                        continue;
                    }
                    let Some(mut active) = session.checkout() else {
                        warning(
                            port.owner,
                            cx,
                            label("正在切换资料库。", "Switching libraries."),
                        );
                        continue;
                    };
                    if let Err(e) = active
                        .session()
                        .clipboard(result, seq, System.sequence(), port)
                        .await
                    {
                        commands::notice(cx, e);
                    }
                }
            }
        }
    })
    .detach();
}
