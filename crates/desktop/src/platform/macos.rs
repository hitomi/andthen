//! Mirrored by the macOS adapter’s AndThenDesktop.h. Only the host's main
//! thread calls these functions. Never re-enter GPUI while AppKit is dispatching
//! a native event (in particular during an NSMenu or NSSavePanel nested loop).
mod actions;
mod applications;
use super::input::{ClipboardContent, ClipboardSource, ContentKind, ReadError, Sequence};
pub(crate) use actions::editor_choice;
pub(crate) use applications::application_info;
mod composer;
use crate::{
    library::{
        notes,
        routes::Envelope,
        runtime::{Connection, Hooks},
    },
    qr, shell,
};
use andthen_application::windows::{Section as LibrarySection, Windows};
use andthen_application::{
    Action, Services,
    startup::{Catalog, Choice, Entry, OpenResult, Platform, Preferences, Runtime},
    workspace::DesktopWorkspace,
};
pub use composer::{qr_state, qr_window};
use gpui::Window;
use std::sync::OnceLock;

pub(crate) mod clipboard;
pub(crate) mod freeze;
pub(crate) use freeze::{
    capture_window, previous_region, recompose_pixels, recover_desktop, select_pixels,
};
mod hotkey;
pub(crate) use hotkey::{PaletteKeys, listen_shortcut};
mod keychain;
pub(crate) mod library;
mod menu;
pub(crate) mod recording;
pub(crate) use library::{
    choose_capture, choose_watermark, decode_full, preview_pixels, probe_image, raster,
    read_canvas, read_codes, read_image, recognize_image, seal_image,
    thumbnail as window_thumbnail, verify_pin_movie,
};
mod observer;
pub(crate) use observer::{input_delay, input_foreground, input_window_number};
pub(crate) use popup::input_area;
mod paste;
mod permissions;
pub(crate) mod pin_panel;
pub(crate) use paste::overlay_window;
#[path = "macos/video.rs"]
pub(crate) mod av_decoder;
mod popup;
#[cfg(feature = "operation-probe")]
pub(crate) mod probe;
mod services;
mod startup;
pub use startup::prepare_language;
pub(crate) mod storage;
pub(crate) use storage as storage_dialog;
pub(crate) use storage::{movies_directory, recording_picker};

pub(crate) use popup::{fit_popup, pointer_display, stop_watching, watch_outside};
pub(crate) use services::{
    credential, publish_output, publish_output_checked, publish_readout, publish_text,
};
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Host {
    vision_languages: extern "C" fn(
        bool,
        *mut std::ffi::c_void,
        extern "C" fn(*mut std::ffi::c_void, bool, library::Text),
    ),
    connect: extern "C" fn(i8, *const library::Text, usize) -> bool,
    media: library::Ports,
}
static HOST: OnceLock<Host> = OnceLock::new();
fn host() -> &'static Host {
    HOST.get().expect("host installed before launch")
}
pub(crate) fn manage_follow_ups() {
    send(Request::OpenLibrary(Some(LibrarySection::FollowUps), None));
}
pub fn reopen() {
    send(Request::Reopen);
}
fn view(w: &Window) -> *mut std::ffi::c_void {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = HasWindowHandle::window_handle(w)
        && let RawWindowHandle::AppKit(a) = handle.as_raw()
    {
        return a.ns_view.as_ptr();
    }
    std::ptr::null_mut()
}

pub(crate) fn accent() -> u32 {
    use objc2_app_kit::{NSColor, NSColorSpace};
    let Some(color) =
        NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
    else {
        return 0x007aff;
    };
    let byte = |v: f64| (v.clamp(0., 1.) * 255.).round() as u32;
    byte(color.redComponent()) << 16
        | byte(color.greenComponent()) << 8
        | byte(color.blueComponent())
}
pub(crate) fn video_surface(w: &mut Window, cx: &mut gpui::App) -> Option<gpui::NativeView> {
    let ptr = av_decoder::surface()?;
    // SAFETY: the unique library host retains this layer-backed view for
    // its window lifetime. Player owns one attachment across media changes.
    unsafe { gpui::NativeView::new(ptr, w, cx) }.ok()
}
pub(crate) fn show_conversation(request: u64) -> bool {
    send(Request::Reveal(request))
}

pub(crate) fn apply_filter(section: &str, update: andthen_application::filters::Update<'_>) {
    schedule(library::Work::Filter {
        section: section.into(),
        scope: update.scope.into(),
        revision: update.revision,
        values: update.values.clone(),
    });
}

fn schedule(work: impl Into<Envelope>) {
    if let (Some(id), Some(window)) = (DesktopWorkspace::generation(), shell::library_window()) {
        send(Request::Library(id, window, Box::new(work.into())));
    }
}
// Rebuild any native toolbars that project the workspace's action catalog.
// The editor and its credentials stay entirely in Rust.
pub(crate) fn services_changed() {
    andthen_application::editor::menu::Projection::refresh_local();
    schedule(library::Work::Project);
}

impl Services for System {
    fn submit(&self, action: Action<'_>) {
        match action {
            Action::Shell(name) => {
                if name == "settings" || name.starts_with("tab.") {
                    send(Request::Navigate(name.into(), true));
                    return;
                }
                if let Some(section) = LibrarySection::parse(name) {
                    schedule(library::Work::Visit(section));
                    return;
                }
                if name.ends_with("-fallback") {
                    send(Request::Feedback(crate::feedback::window_error().into()));
                } else {
                    andthen_application::pins::registry::managed::visibility(name);
                }
            }
            Action::Library(destination, command) => {
                if let Some(work) = Envelope::plan(destination, command) {
                    schedule(work);
                }
            }
            Action::Catalog(edit) => schedule(library::Work::Catalog(edit)),
            Action::Panel(1, cmd)
                if cmd.op == "notifications" && matches!(cmd.value, "0" | "1") =>
            {
                send(Request::Notifications(cmd.value == "1"));
            }
            Action::Panel(1, cmd) if cmd.op == "restart" => {
                if let Ok(expected) = cmd.id.parse() {
                    send(Request::RestartVision(expected));
                }
            }
            Action::Panel(1, cmd) if cmd.op == "add" => {
                send(Request::AddApplications(cmd.id.into()));
            }
            Action::Panel(1, cmd) if cmd.op == "history" && cmd.value == "1" => {
                send(Request::EnableHistory);
            }
            Action::Panel(id, cmd) => {
                send(Request::Permission(permissions::Action::Command(
                    id,
                    cmd.op.into(),
                    cmd.id.into(),
                    cmd.value.into(),
                )));
            }
        }
    }
}

pub(crate) fn attached(surface: u8, w: &Window) {
    use objc2_foundation::{NSString, ns_string};
    paste::shell_window(surface, w);
    if let Some(window) = popup::native(w) {
        match surface {
            0 if DesktopWorkspace::is_trial() => window.setSubtitle(&NSString::from_str(
                crate::library::label("临时资料库", "Temporary Library"),
            )),
            0 => {
                window.setFrameAutosaveName(ns_string!("AndThen.Content.library"));
            }
            3 => {
                window.setFrameAutosaveName(ns_string!("AndThen.Content.PinManager"));
            }
            _ => (),
        }
    }
    if surface == 0 {
        library::opened();
    }
}
pub(crate) fn closed(surface: u8) {
    if surface == 0 {
        library::closed();
    } else if surface == 2 {
        permissions::closed();
    }
}
pub struct System;
#[derive(Default)]
struct Launch {
    session: std::cell::OnceCell<Connection>,
}

impl Platform for Launch {
    fn take_preferences(&self) -> Preferences {
        startup::preferences()
    }
    fn ask_history(&self) {
        send(Request::AskHistory(true));
    }
    fn pick_folder(&self) -> Option<std::path::PathBuf> {
        startup::pick_folder()
    }
    fn catalog_error(&self, failure: andthen_application::startup::Failure<'_>) -> OpenResult {
        startup::alert(failure)
    }
    fn connect(
        &self,
        catalog: Catalog,
        profile: andthen_application::preferences::Profile,
    ) -> bool {
        let mode = profile.install_ocr(library::vision_support);
        let Some(session) = Connection::open(
            catalog,
            profile,
            Hooks {
                service: startup::service,
                exit: actions::exit,
                credentials: keychain::bind,
                recording: || {
                    send(Request::RecordingChanged);
                },
                note: |token, event| {
                    send(Request::Note(token, event));
                },
                dates: library::labels,
                movie: |path| objc2::rc::autoreleasepool(|_| clipboard::movie(&[path.to_owned()])),
                reload: library::reopen,
                switched: || {
                    menu::update();
                    if let Some(next) = DesktopWorkspace::generation() {
                        send(Request::Switched(next));
                    }
                },
            },
        ) else {
            return false;
        };
        library::connect(mode) && self.session.set(session).is_ok()
    }
    fn install_menu(&self) {
        menu::install()
    }
    fn start_services(&self) {
        DesktopWorkspace::start_services()
    }
    fn show_library(&self) {
        send(Request::OpenLibrary(None, None));
    }
    fn recheck_screen(&self, retry: Option<&str>) {
        permissions::screen(retry)
    }
    fn quit(&self) {
        startup::quit()
    }
}
impl ClipboardSource for System {
    fn sequence(&self) -> Result<Sequence, ReadError> {
        objc2::MainThreadMarker::new().ok_or(ReadError::Unavailable)?;
        Ok(Sequence(
            objc2_app_kit::NSPasteboard::generalPasteboard().changeCount() as u64,
        ))
    }

    fn read(&self, expected: Sequence, kind: ContentKind) -> Result<ClipboardContent, ReadError> {
        if !matches!(kind, ContentKind::PlainText) {
            return Err(ReadError::Unsupported);
        }
        services::read_text(expected).map(ClipboardContent::Text)
    }
}

enum Request {
    Start,
    History(Choice),
    AskHistory(bool),
    HistoryError,
    EnableHistory,
    Notifications(bool),
    AddApplications(String),
    Note(u64, andthen_application::notes::DesktopNoteEvent),
    Reopen,
    Paste(u64, Sequence, u64),
    OpenLibrary(Option<LibrarySection>, Option<[u8; 16]>),
    Reveal(u64),
    Navigate(String, bool),
    ChooseVideo,
    ShortcutsChanged,
    RecordingChanged,
    RestartVision(u64),
    Generate,
    Export(composer::Delivery),
    PinOutput(
        gpui::AnyWindowHandle,
        Vec<u8>,
        Option<andthen_application::input::output::CopyIntent>,
    ),
    Feedback(String),
    Library(u64, gpui::WindowId, Box<Envelope>),
    CloseLibrary(u64, gpui::AnyWindowHandle),
    Switched(u64),
    Permission(permissions::Action),
}
// A history paste originates in the separate native history panel. Its caller
// records the event synchronously and must learn the actual insertion result.
pub(crate) fn async_app() -> Option<gpui::AsyncApp> {
    PASTE_APP.with(|slot| slot.get().cloned())
}
thread_local! { static PASTE_APP: std::cell::OnceCell<gpui::AsyncApp> = const { std::cell::OnceCell::new() }; }
static REQUESTS: OnceLock<async_channel::Sender<Request>> = OnceLock::new();

fn deliver_library(
    session: Option<&Connection>,
    windows: &mut Windows,
    id: u64,
    window: gpui::WindowId,
    work: Envelope,
    cx: &mut gpui::AsyncApp,
) {
    if DesktopWorkspace::generation() != Some(id) || shell::library_window() != Some(window) {
        return;
    }
    if let Some(session) = session {
        library::deliver(session, work, cx);
    }
    if let Some(library) = DesktopWorkspace::library() {
        windows.committed(library.section());
    }
}

pub fn run_mac(callbacks: Host, english: bool, entry: Entry) {
    if HOST.set(callbacks).is_err() {
        return;
    }
    actions::install_termination_vote();
    crate::run(english, move |cx| {
        cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
        // GPUI is the last responder for native edit selectors. Only hand
        // AppKit items registered here, with their actual GPUI command tags.
        use gpui::{Menu, MenuItem, OsAction};
        use gpui_component::input;
        cx.set_menus([
            Menu::new("AndThen"),
            Menu::new("Edit").items([
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
                MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            ]),
        ]);
        shell::install(cx);
        paste::install(cx);
        crate::overlay::install(cx);
        crate::capture::stage::input::install();
        PASTE_APP.with(|slot| {
            let _ = slot.set(cx.to_async());
        });
        let (tx, rx) = async_channel::unbounded();
        if REQUESTS.set(tx).is_err() {
            return;
        }
        // AppKit can still post reopen and panel notifications while native
        // windows are being torn down. Stop accepting work after the quit vote.
        cx.on_app_quit(|_| {
            DesktopWorkspace::will_terminate();
            crate::capture::stage::input::shutdown();
            menu::shutdown();
            popup::shutdown();
            if let Some(queue) = REQUESTS.get() {
                queue.close();
            }
            async {}
        })
        .detach();
        cx.bind_keys([gpui::KeyBinding::new(
            "cmd-shift-v",
            qr::PastePlainText,
            None,
        )]);
        cx.on_action(|_: &qr::PastePlainText, cx| {
            cx.defer(|cx| {
                if let Some(generation) = DesktopWorkspace::generation()
                    && let Some(token) = qr::paste_token(cx)
                    && let Ok(sequence) = System.sequence()
                {
                    send(Request::Paste(generation, sequence, token));
                }
            });
        });
        cx.spawn(async move |cx| {
            // Modal platform operations must run outside any GPUI borrow.
            let mut windows = Windows::default();
            let mut runtime = Runtime::default();
            let launch = std::rc::Rc::new(Launch::default());
            while let Ok(req) = rx.recv().await {
                if rx.is_closed() {
                    break;
                }
                match req {
                    Request::Start => runtime.start(entry, launch.as_ref()),
                    Request::AskHistory(first) => cx.update(|cx| startup::ask(first, cx)),
                    Request::HistoryError => startup::failed(),
                    Request::Notifications(enable) => {
                        cx.update(|cx| applications::notifications(enable, cx))
                    }
                    Request::EnableHistory => startup::enable(
                        andthen_application::workspace::events::Event::EnableHistory,
                    ),
                    Request::AddApplications(list) => {
                        crate::preferences::choose_applications(&list, cx, applications::choose)
                    }
                    Request::History(answer) => runtime.choose(answer, launch.as_ref()),
                    Request::Reopen => runtime.reopen(launch.as_ref()),
                    Request::Note(token, event) => match notes::receive(token, event, cx) {
                        Some(notes::Update::Open(id)) => {
                            send(Request::OpenLibrary(
                                Some(LibrarySection::Notes),
                                Some(id.into_bytes()),
                            ));
                        }
                        Some(notes::Update::Redraw) => library::project(cx),
                        None => (),
                    },
                    Request::Reveal(request) => {
                        let Some(id) = crate::conversation::reveal(request) else {
                            continue;
                        };
                        let open = windows
                            .open(Some(LibrarySection::Conversations), Some(id.into_bytes()));
                        library::open(open, cx);
                        cx.update(|cx| shell::show(open.section.name(), true, cx));
                    }
                    Request::OpenLibrary(section, id) => {
                        if section.is_none()
                            && let Some(library) = DesktopWorkspace::library()
                        {
                            windows.committed(library.section());
                        }
                        let open = windows.open(section, id);
                        let route = open.section.name();
                        library::open(open, cx);
                        cx.update(|cx| shell::show(route, true, cx));
                    }
                    Request::ChooseVideo => library::choose_video(cx),
                    Request::ShortcutsChanged => {
                        menu::update();
                        recording::refresh();
                    }
                    Request::RecordingChanged => recording_changed(cx),
                    Request::RestartVision(expected) => {
                        if cx
                            .update(|cx| shell::settings_tab(cx, "tab.advanced"))
                            .is_some()
                        {
                            DesktopWorkspace::restart_vision(expected);
                        }
                    }
                    Request::Navigate(section, present) => {
                        cx.update(|cx| shell::show(&section, present, cx))
                    }
                    Request::Permission(action) => permissions::receive(action, cx),
                    Request::Feedback(message) => {
                        cx.update(|cx| crate::feedback::show(message, cx))
                    }
                    Request::CloseLibrary(id, owner) => {
                        let valid = || {
                            DesktopWorkspace::generation() == Some(id)
                                && shell::library_window() == Some(owner.window_id())
                        };
                        if valid() && library::may_close(cx) && valid() {
                            let _ = owner.update(cx, |_, w, _| w.remove_window());
                        }
                    }
                    Request::Switched(id) => {
                        if DesktopWorkspace::generation() == Some(id) {
                            windows = Windows::default();
                        }
                    }
                    Request::Library(id, window, work) => {
                        deliver_library(launch.session.get(), &mut windows, id, window, *work, cx);
                    }
                    Request::PinOutput(parent, bytes, copy) => {
                        cx.update(|cx| composer::pin_output(parent, bytes, copy, cx))
                    }
                    Request::Export(output) => cx.update(|cx| output.start(cx)),
                    Request::Generate => cx.update(qr::open),
                    Request::Paste(generation, sequence, token) => {
                        // The system can run an access prompt during read. Never
                        // hold a GPUI borrow while waiting for a clipboard owner.
                        if DesktopWorkspace::generation() != Some(generation)
                            || !composer::focused(token)
                        {
                            continue;
                        }
                        let Some(app) = DesktopWorkspace::application() else {
                            continue;
                        };
                        let result = app
                            .qr_clipboard(
                                sequence,
                                async { System.read(sequence, ContentKind::PlainText) },
                                || System.sequence(),
                            )
                            .await;
                        if DesktopWorkspace::generation() != Some(generation)
                            || !composer::focused(token)
                        {
                            continue;
                        }
                        cx.update(|cx| qr::complete_paste(token, result, cx));
                    }
                }
            }
            runtime.terminate();
        })
        .detach();
        send(Request::Start);
    });
}
fn send(req: Request) -> bool {
    REQUESTS.get().is_some_and(|s| s.try_send(req).is_ok())
}

fn recording_changed(cx: &mut gpui::AsyncApp) {
    menu::update();
    crate::recorder::changed(cx);
}

pub(crate) fn request_library_close(owner: gpui::AnyWindowHandle) -> bool {
    DesktopWorkspace::generation().is_some_and(|id| send(Request::CloseLibrary(id, owner)))
}
pub(crate) fn refresh_library() {
    schedule(library::Work::Reload);
}
pub(crate) fn notify(message: &str) {
    send(Request::Feedback(message.to_owned()));
}

pub(crate) fn copy_composite(
    image: &[u8],
    markup: Option<&[u8]>,
    ticket: andthen_application::input::output::CopyIntent,
) -> bool {
    let masks = match markup {
        None => None,
        Some(marks) => {
            let Some(data) = seal_image(image, marks) else {
                return false;
            };
            (!data.is_empty()).then_some(data)
        }
    };
    let mut output = andthen_application::pages::delivery::media::Output::generated(image.to_vec());
    output.markup = masks;
    matches!(
        andthen_application::input::paste::native::copy_temporary_image(output, None, ticket),
        andthen_application::input::output::Receipt::Copied
    )
}

pub(crate) fn capture_saved() {
    send(Request::Feedback(
        crate::library::label("已存入资料库", "Saved to Library").into(),
    ));
}
