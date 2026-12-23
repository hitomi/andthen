//! A real Library and GPUI event loop. These hooks record layout only.
//! Clicks go through GPUI hit testing and the production handlers.
#[cfg(unix)]
static HELD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
mod color;
mod devices;
mod scenarios;
mod stencil;
use super::*;
use crate::{library, shell};
use andthen_application::{
    local::Library, local::Session, operations::Definition, operations::Quantity,
    preferences::Profile, startup::Catalog, workspace::DesktopWorkspace,
};
use andthen_core::browse::navigation::{Mode, Section, Selection as Rows};
use std::{
    cell::RefCell,
    fs,
    path::Path,
    time::{Duration, Instant},
};

type Controls = HashMap<(WindowId, String), (AnyWindowHandle, Point<Pixels>)>;
thread_local! {
    static BUTTONS: RefCell<Controls> = RefCell::default();
}
pub(crate) fn record(window: &Window, key: &str, rect: &Bounds<Pixels>) {
    let handle = window.window_handle();
    BUTTONS.with_borrow_mut(|buttons| {
        buttons.insert((handle.window_id(), key.into()), (handle, rect.center()))
    });
}

pub(super) fn measure_actions(body: Div, choices: &[Choice]) -> Div {
    let keys = choices
        .iter()
        .map(|c| {
            let i = c.alternative().unwrap_or_default();
            let key = c.offer.id.key();
            if i == 0 { key } else { format!("{key}-{i}") }
        })
        .collect::<Vec<_>>();
    body.on_children_prepainted(move |bounds, window, _| {
        for (key, rect) in keys.iter().rev().zip(bounds.iter().rev()) {
            record(window, key, rect);
        }
    })
}

pub(super) fn measure_pair(body: Div, choose: String, share: String) -> Div {
    body.on_children_prepainted(move |bounds, window, _| {
        if let Some(rect) = bounds.first() {
            record(window, &choose, rect)
        }
        if let Some(rect) = bounds.get(1) {
            record(window, &share, rect)
        }
    })
}

pub(crate) fn measure(body: Div, index: usize, key: impl Into<String>) -> Div {
    let key = key.into();
    body.on_children_prepainted(move |bounds, window, _| {
        if let Some(rect) = bounds.get(index) {
            record(window, &key, rect)
        }
    })
}

pub(crate) async fn wait<T>(cx: &AsyncApp, stage: &str, mut value: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(result) = value() {
            return result;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {stage}");
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

thread_local! {
    static TEXT_WRITES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

// Substitute only the OS writer, after asynchronous application validation.
pub(crate) fn write_text(text: &str) -> andthen_application::input::output::Write {
    TEXT_WRITES.with_borrow_mut(|writes| writes.push(text.to_owned()));
    andthen_application::input::output::Write::Published {
        generation: {
            static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(870);
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        },
        application: None,
    }
}

async fn expect_copy(cx: &AsyncApp, window: AnyWindowHandle, expected: &str) {
    assert!(TEXT_WRITES.take().is_empty());
    click(cx, window, "assistant-copy").await;
    wait(cx, "text clipboard publication", || {
        TEXT_WRITES.with_borrow(|writes| (!writes.is_empty()).then_some(()))
    })
    .await;
    assert_eq!(TEXT_WRITES.take(), [expected]);
}

pub(crate) async fn click(cx: &AsyncApp, window: AnyWindowHandle, key: &str) {
    clicks(cx, window, key, 1).await;
}

// A background window can stop receiving display ticks. Lay out the current
// GPUI tree for hit testing without replaying input or using stale coordinates.
async fn button_position(cx: &AsyncApp, window: AnyWindowHandle, key: &str) -> Point<Pixels> {
    let control = (window.window_id(), key.to_owned());
    wait(cx, key, || {
        let ready = cx.update(|cx| {
            window
                .update(cx, |_, w, cx| {
                    w.refresh();
                    w.draw(cx).clear(cx);
                    // A native resize follows layout asynchronously. The popup
                    // card has equal padding on each side of the window.
                    let center = BUTTONS.with_borrow_mut(|buttons| {
                        buttons.remove(&(window.window_id(), "popup-card".into()))
                    });
                    let size = w.viewport_size();
                    center.is_none_or(|(_, p)| {
                        (size.height - p.y * 2.).abs() <= px(1.)
                            && (size.width - p.x * 2.).abs() <= px(1.)
                    })
                })
                .unwrap()
        });
        if !ready {
            return None;
        }
        BUTTONS.with_borrow(|buttons| buttons.get(&control).map(|(_, p)| *p))
    })
    .await
}

async fn clicks(cx: &AsyncApp, window: AnyWindowHandle, key: &str, count: usize) {
    eprintln!("GPUI control {key}");
    BUTTONS.with_borrow_mut(|buttons| buttons.retain(|(id, _), _| *id != window.window_id()));
    let mut position = button_position(cx, window, key).await;

    for _ in 0..8 {
        let height = cx.update(|cx| {
            window
                .update(cx, |_, w, _| w.viewport_size().height)
                .unwrap()
        });
        if position.y > px(95.) && position.y < height - px(68.)
            || matches!(
                key,
                "process"
                    | "next-matches"
                    | "navigate-hit-0"
                    | "pending"
                    | "back"
                    | "cancel"
                    | "close"
                    | "process-quick"
                    | "strip-0"
                    | "quick-strip-0"
                    | "choose-script"
                    | "expand-script"
            )
        {
            break;
        }
        BUTTONS.with_borrow_mut(|buttons| buttons.remove(&(window.window_id(), key.to_owned())));
        cx.update(|cx| {
            window
                .update(cx, |_, w, cx| {
                    w.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(position.x, height / 2.),
                            delta: ScrollDelta::Pixels(point(px(0.), height / 2. - position.y)),
                            ..Default::default()
                        }),
                        cx,
                    );
                    w.refresh();
                })
                .unwrap()
        });
        let next = button_position(cx, window, key).await;
        if next == position {
            break;
        }
        position = next;
    }
    cx.update(|cx| {
        window
            .update(cx, |_, w, cx| {
                for _ in 0..count {
                    w.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers: Modifiers::default(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    w.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position,
                            modifiers: Modifiers::default(),
                            click_count: 1,
                        }),
                        cx,
                    );
                }
                w.refresh();
            })
            .unwrap()
    });
}

fn inspect<T>(
    cx: &App,
    window: AnyWindowHandle,
    check: impl FnOnce(&Panel) -> Option<T>,
) -> Option<T> {
    if let Some((handle, panel)) = window::current()
        && handle == window
    {
        return check(panel.read(cx));
    }
    let quick = crate::quick::active::operation_panel(window, cx)?;
    check(quick.read(cx))
}
fn panel<T>(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    check: impl FnOnce(&Panel) -> Option<T>,
) -> Option<T> {
    cx.update(|cx| {
        if Some(window.window_id()) == shell::library_window() {
            shell::with_library(cx, |lib, _, cx| check(lib.operation_panel(cx)?)).flatten()
        } else {
            inspect(cx, window, check)
        }
    })
}

fn selection(cx: &AsyncApp, window: AnyWindowHandle) -> Option<Selection> {
    panel(cx, window, |panel| {
        let Page::Content(content) = &panel.page else {
            return None;
        };
        content.selected.clone()
    })
}

async fn outputs(cx: &AsyncApp, window: AnyWindowHandle, expected: &[&str]) {
    wait(cx, "rendered outputs", || {
        panel(cx, window, |panel| {
            if panel.running.is_some() {
                return None;
            }
            match &panel.page {
                Page::Content(Materials {
                    view,
                    selected: None,
                    watch: Some(watch),
                }) => {
                    match watch.subscription.snapshot().unwrap().state {
                        State::Running => return None,
                        State::Complete(results)
                            if !view.rows().map(|(_, s)| s.reference()).eq(results
                                .items()
                                .iter()
                                .map(andthen_application::content::Selected::reference)) =>
                        {
                            return None;
                        }
                        _ => (),
                    }
                    assert_eq!(
                        view.rows()
                            .map(|(_, item)| item.text().unwrap())
                            .collect::<Vec<_>>(),
                        expected
                    );
                    Some(())
                }
                _ => None,
            }
        })
    })
    .await;
}

pub(crate) fn project(cx: &mut AsyncApp, failed: bool) {
    assert!(!failed, "library query failed");
    library::projection::deliver(cx, false, false, |_| {}, |_| {});
}

fn drag_reply(cx: &AsyncApp, window: AnyWindowHandle, start: Point<Pixels>, end: Point<Pixels>) {
    cx.update(|cx| {
        window
            .update(cx, |_, w, cx| {
                w.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: start,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                w.draw(cx).clear(cx);
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        pressed_button: Some(MouseButton::Left),
                        position: end,
                        modifiers: Modifiers::default(),
                    }),
                    cx,
                );
                w.draw(cx).clear(cx);
                w.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: end,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
                w.draw(cx).clear(cx);
            })
            .unwrap()
    });
}

// Pointer distances are in points. Read back the actual highlighted source
// range after every gesture, since fallback font metrics vary by display.
async fn select_answer_prefix(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    range: impl Fn() -> Option<std::ops::Range<usize>>,
) {
    let start = button_position(cx, window, "reply-start").await;
    for width in (14..42).step_by(2) {
        drag_reply(
            cx,
            window,
            start,
            point(start.x + px(width as f32), start.y),
        );
        cx.background_executor()
            .timer(Duration::from_millis(18))
            .await;
        if range() == Some(0..3) {
            break;
        }
    }
    assert_eq!(range(), Some(0..3));
}

pub(crate) async fn tip_answer_fragment(cx: &AsyncApp, token: u64) {
    use crate::{assistant::Assistant, overlay, pin::managed};
    use andthen_application::pins::registry::managed::SelectionRequest;
    let app = DesktopWorkspace::application().unwrap();
    assert!(app.pins.borrow().manager().is_empty());
    let window = overlay::probe_window(token).unwrap();
    let range = || {
        cx.update(|cx| {
            overlay::probe_view::<Assistant>(token, cx)?
                .read(cx)
                .reply_range(cx)
        })
    };
    select_answer_prefix(cx, window, range).await;
    expect_copy(cx, window, "don").await;
    assert_eq!(range(), Some(0..3));
    click(cx, window, "assistant-pin").await;
    let (id, request) = wait(cx, "mounted AI fragment", || {
        let [pin] = app.pins.borrow().manager().try_into().ok()?;
        let request = SelectionRequest::new(&pin.id).ok()?;
        Some((pin.id, request))
    })
    .await;
    let selected = cx
        .background_executor()
        .spawn(async move { request.selection() })
        .await
        .unwrap();
    assert_eq!(selected.single().unwrap().text(), Some("don"));
    assert_eq!(app.pins.borrow().manager().len(), 1);
    assert!(managed::manage(&id, "close", ""));
    wait(cx, "AI fragment pin release", || {
        (app.pins.borrow().manager().is_empty() && !managed::has_windows()).then_some(())
    })
    .await;
    eprintln!("GPUI AI tip selected reply copy and pin passed");
}

pub(crate) async fn process_answer_fragment(cx: &AsyncApp) {
    let window = cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()).unwrap());
    select_answer_prefix(cx, window, || {
        cx.update(|cx| shell::with_library(cx, |lib, _, cx| lib.reply_range(cx)).flatten())
    })
    .await;
    click(cx, window, "reply-process").await;
    let result = scenarios::target(cx, 1).await;
    let source = color::input(cx, result, 1).await;
    assert_eq!(source.single().unwrap().range(), Some(0..3));
    click(cx, result, "native.removeEmptyLines").await;
    outputs(cx, result, &["don"]).await;
    color::close_result(cx, result).await;
    eprintln!("GPUI AI selected reply fragment passed");
}

/// A question-only group has no processable input. Its own controls must
/// still expose subsequent matches and reveal the chosen turn in the chat.
pub(crate) async fn navigate_prompts(cx: &AsyncApp, id: Uuid, prompt: &str) {
    use andthen_application::{
        BrowserCommand, BrowserEffect, Command, pages::delivery::ActiveSource,
    };
    let library = DesktopWorkspace::library().unwrap();
    library.visit(Section::Conversations, Some(id));
    library.reset_filter();
    let search = BrowserCommand::parse(Command {
        op: "search",
        id: "conversations",
        value: "a7",
    })
    .unwrap();
    assert!(matches!(
        search.resolve_library(library.browser_context(None), &library),
        Some(BrowserEffect::ReloadFilter)
    ));
    library::projection::request(Mode::Refresh, false, cx, project);
    let handle = wait(cx, "question-only search", || {
        let card = library.active_card()?;
        if library.page_status().0
            || card.key != *id.as_bytes()
            || library.navigation_matches().is_empty()
        {
            return None;
        }
        crate::conversation::library_frame(&card.id)?;
        cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()))
    })
    .await;
    cx.update(|cx| handle.update(cx, |_, w, _| w.activate_window()).unwrap());
    wait(cx, "question search window active", || {
        cx.update(|cx| {
            handle
                .update(cx, |_, w, _| {
                    (w.is_visible() && w.is_window_active()).then_some(())
                })
                .ok()
                .flatten()
        })
    })
    .await;
    assert!(ActiveSource::matches(&library).is_empty());
    for boundaries in [(false, true), (true, false)] {
        click(cx, handle, "next-matches").await;
        wait(cx, "question match page", || {
            (library.match_status() == Some(boundaries)).then_some(())
        })
        .await;
    }
    let hits = library.navigation_matches();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.field.as_deref(), Some("prompt"));
    assert_eq!(&prompt[hit.range.clone().unwrap()], "Ａ７");
    click(cx, handle, "navigate-hit-0").await;
    wait(cx, "selected question drawn", || {
        cx.update(|cx| {
            shell::with_library(cx, |view, _, cx| view.shows_match(hit, cx))?.then_some(())
        })
    })
    .await;
    assert!(ActiveSource::matches(&library).is_empty());
    assert_eq!(library.navigation_hit(id).as_ref(), Some(hit));
    let owner = crate::conversation::library_token(&library.active_card().unwrap().id).unwrap();
    crate::conversation::closed(owner);
    cx.update(|cx| handle.update(cx, |_, w, _| w.remove_window()).unwrap());
    eprintln!("GPUI question-only match navigation passed");
}

async fn run(
    cx: &AsyncApp,
    root: &Path,
    id: Uuid,
    script: Uuid,
) -> (scenarios::Lineage, color::History, stencil::History) {
    let app = DesktopWorkspace::application().unwrap();
    let library = &app.library;
    library.local_dates(|_| ("Today".into(), "12:00".into()), library::calendar_day);
    library.visit(Section::Library, Some(id));
    cx.update(|cx| shell::show("library", true, cx));
    let window = wait(cx, "library", || {
        cx.update(|cx| shell::with_library(cx, |_, window, _| window.window_handle()))
    })
    .await;
    library::projection::request(Mode::Refresh, false, cx, project);
    wait(cx, "query", || {
        (!library.page_status().0 && library.active_card().is_some()).then_some(())
    })
    .await;

    let board = devices::Board::start(cx);
    click(cx, window, "process").await;
    wait(cx, "input", || {
        panel(cx, window, |p| {
            assert_eq!(p.issue, None, "could not resolve the selected library card");
            matches!(
                p.page,
                Page::Content(Materials {
                    selected: Some(_),
                    ..
                })
            )
            .then_some(())
        })
    })
    .await;
    library.set_selection(Rows::single(None));
    click(cx, window, "native.splitLines").await;
    wait(cx, "stale input rejected", || {
        panel(cx, window, |p| {
            (p.issue.as_deref() == Some(Error::Stale.message(true).as_str()) && p.running.is_none())
                .then_some(())
        })
    })
    .await;
    click(cx, window, "close").await;
    library.set_selection(Rows::single(Some(id)));
    click(cx, window, "process").await;
    click(cx, window, "native.splitLines").await;
    outputs(cx, window, &["first", "第二项", "last"]).await;
    click(cx, window, "result-1").await;
    click(cx, window, "native.removeEmptyLines").await;
    outputs(cx, window, &["第二项"]).await;

    // An unknown operation registered after the first run must be callable
    // from that result without another UI adapter.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let key: &'static str =
        Box::leak(format!("runtime_{}", Uuid::new_v4().simple()).into_boxed_str());
    let unknown = format!("native.{key}");
    app.tasks
        .register_transform(
            Definition::transform(
                key,
                1,
                ("加后缀", "Append suffix"),
                Quantity::One,
                |text, cx| {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![cx.text(format!("{text}!"))?])
                },
            )
            .unwrap(),
        )
        .unwrap();
    click(cx, window, "result-0").await;
    #[cfg(unix)]
    let window = {
        fs::rename(root.join("library"), root.join("offline")).unwrap();
        // Dispatch twice against one painted frame and one intent, before
        // GPUI has had an opportunity to disable or replace the button.
        clicks(cx, window, &unknown, 2).await;
        wait(cx, "recoverable failure", || {
            panel(cx, window, |p| {
                (matches!(p.page, Page::Content(Materials { selected: None, .. }))
                    && p.running.is_none()
                    && p.tasks.pending().len() == 1)
                    .then_some(())
            })
        })
        .await;
        click(cx, window, "share-0").await;
        let other = scenarios::target(cx, 1).await;
        scenarios::fragment(cx, other, 3..9).await;
        click(cx, other, "native.removeEmptyLines").await;
        outputs(cx, other, &["二项"]).await;
        assert_eq!(app.tasks.pending().len(), 1);
        click(cx, other, "close").await;
        cx.update(|cx| window.update(cx, |_, w, _| w.remove_window()).unwrap());
        wait(cx, "close both windows", || {
            (shell::library_window().is_none() && window::current().is_none()).then_some(())
        })
        .await;
        fs::rename(root.join("offline"), root.join("library")).unwrap();
        cx.update(|cx| shell::show("library", true, cx));
        let window = wait(cx, "reopened library", || {
            cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()))
        })
        .await;
        assert!(Rc::ptr_eq(&DesktopWorkspace::library().unwrap(), library));
        library.visit(Section::Library, Some(id));
        library::projection::request(Mode::Refresh, false, cx, project);
        wait(cx, "same library", || {
            (!library.page_status().0 && library.active_card().is_some()).then_some(())
        })
        .await;
        click(cx, window, "pending").await;
        click(cx, window, "view-0").await;
        outputs(cx, window, &["第二项!"]).await;
        click(cx, window, "share-0").await;
        let other = scenarios::target(cx, 1).await;
        let before = selection(cx, other).unwrap();
        assert_eq!(
            before.retention(),
            andthen_application::content::Retention::Session
        );
        // The continuation must already be admitted and holding the pending
        // operand when another observer completes the save.

        app.tasks
            .register_transform(
                Definition::transform(
                    "whileSaving",
                    1,
                    ("待存期间处理", "Continue during save"),
                    Quantity::One,
                    |text, cx| {
                        HELD.store(1, Ordering::Release);
                        let deadline = Instant::now() + Duration::from_secs(20);
                        while HELD.load(Ordering::Acquire) != 2 {
                            if Instant::now() > deadline {
                                return Err(Error::Stale);
                            }
                            std::thread::park_timeout(Duration::from_millis(8));
                        }
                        Ok(vec![cx.text(format!("{text}?"))?])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        click(cx, other, "native.whileSaving").await;
        wait(cx, "running downstream", || {
            (HELD.load(Ordering::Acquire) == 1).then_some(())
        })
        .await;
        click(cx, window, "back").await;
        click(cx, window, "retry-0").await;
        outputs(cx, window, &["第二项!"]).await;
        assert!(selection(cx, other).unwrap().same_instance(&before));
        let durable = panel(cx, other, |panel| {
            assert!(panel.running.is_some());
            let Page::Content(materials) = &panel.page else {
                return None;
            };
            let snapshot = materials.watch.as_ref()?.subscription.snapshot().unwrap();
            matches!(snapshot.state, State::Complete(_)).then_some(snapshot.ready.unwrap())
        })
        .expect("the result window must observe the completed save independently");
        assert_eq!(
            durable.items()[0].retention(),
            andthen_application::content::Retention::Library
        );
        assert_ne!(
            durable.items()[0].reference(),
            before.items()[0].reference()
        );
        HELD.store(2, Ordering::Release);
        outputs(cx, other, &["第二项!?"]).await;
        let retention = panel(cx, other, |p| {
            let Page::Content(materials) = &p.page else {
                return None;
            };
            materials
                .view
                .rows()
                .next()
                .map(|(_, item)| item.retention())
        });
        assert_eq!(
            retention,
            Some(andthen_application::content::Retention::Session)
        );
        click(cx, other, "close").await;
        window
    };
    #[cfg(not(unix))]
    click(cx, window, &unknown).await;
    outputs(cx, window, &["第二项!"]).await;
    assert!(app.tasks.pending().is_empty());
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    app.tasks
        .register_transform(
            Definition::transform(
                "noMatches",
                1,
                ("无命中", "No matches"),
                Quantity::ZeroOrMore,
                |_, _| Ok(Vec::new()),
            )
            .unwrap(),
        )
        .unwrap();
    click(cx, window, "result-0").await;
    click(cx, window, "native.noMatches").await;
    outputs(cx, window, &[]).await;
    click(cx, window, "close").await;
    let lineage = scenarios::exercise(cx, root, window, &board, &unknown, script).await;
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    let history = color::exercise(cx, window, &board, script).await;
    let print = stencil::exercise(cx, window, &board, script).await;
    board.stop();
    cx.update(|cx| window.update(cx, |_, w, _| w.remove_window()).unwrap());
    (lineage, history, print)
}

async fn after_library_close(cx: &AsyncApp) {
    // Closing the last library changes macOS activation policy.
    // A subsequent user gesture arrives in a new event-loop turn.
    wait(cx, "unmounted library", || {
        shell::library_window().is_none().then_some(())
    })
    .await;
    cx.background_executor()
        .timer(Duration::from_millis(180))
        .await;
}

#[cfg(target_os = "macos")]
async fn search_trial(cx: &AsyncApp, session: Session) {
    let queue = crate::platform::macos::probe::install(session, cx);
    let lib = DesktopWorkspace::library().unwrap();
    lib.visit(Section::Library, None);
    lib.reset_filter();
    cx.update(|cx| shell::show("library", true, cx));
    let window = wait(cx, "trial library", || {
        cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()))
    })
    .await;
    crate::platform::refresh_library();
    wait(cx, "trial catalog", || {
        (!lib.page_status().0 && !lib.frame()?.cards.is_empty()).then_some(())
    })
    .await;
    // The search box dispatches the production command. Neither the row
    // nor its version is known to the probe before the page is returned.
    const QUERY: &str = "第二项";
    cx.update(|cx| {
        shell::with_library(cx, |view, w, cx| {
            view.probe_search().update(cx, |input, cx| {
                input.focus(w, cx);
                input.select_all(w, cx);
                input.replace_text_in_range(None, QUERY, w, cx);
            });
        })
        .unwrap()
    });
    let page = wait(cx, "queued search", || {
        let page = lib.frame()?;
        (lib.query() == QUERY && !lib.page_status().0 && page.cards.len() > 1).then_some(page)
    })
    .await;
    let i = usize::from(
        lib.active_card()
            .is_some_and(|c| c.key == page.cards[0].key),
    );
    let key = page.cards[i].key;
    click(cx, window, &format!("library-card-{i}")).await;
    wait(cx, "queued card selection", || {
        (lib.active_card()?.key == key).then_some(())
    })
    .await;
    click(cx, window, "hit-1").await;
    let input = wait(cx, "matching version", || selection(cx, window)).await;
    let chosen = input.single().unwrap();
    assert_eq!(chosen.reference().id().into_bytes(), key);
    assert!(chosen.text().unwrap().contains(QUERY));
    click(cx, window, "close").await;
    cx.update(|cx| window.update(cx, |_, w, _| w.remove_window()).unwrap());
    after_library_close(cx).await;
    drop(queue);
    println!("GPUI library search, card and exact hit via native command queue passed");
}

pub fn exercise_operations(worker: std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("AndThen-actions-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let settings = root.join("settings");
    fs::create_dir(&settings).unwrap();
    let profile = Profile::open(&settings);
    let catalog = Catalog {
        library: Library::open(&root.join("library")).unwrap(),
        settings,
        trial: true,
    };
    let pinned = Uuid::new_v4();
    let script = Uuid::new_v4();
    // Synthetic editor preferences are loaded on first open. Both the
    // toolbar projection and the workspace definitions use this directory.
    let scripts = serde_json::to_vec(&serde_json::json!([
        {"id":pinned,"name":"S","code":"return '[' + input + ']'","enabled":true},
        {"id":script,"name":"Observe","code":"return input + params.suffix","enabled":true,
         "parameters":[{"id":Uuid::new_v4(),"key":"suffix","label":"Suffix","kind":"text"}]}
    ]))
    .unwrap();
    let toolbar =
        serde_json::to_vec(&[andthen_application::operations::OperationId::Script(pinned).key()])
            .unwrap();
    catalog
        .library
        .store()
        .write(|db| {
            db.set_preference("scripts", "library", &scripts)?;
            db.set_preference("followUps", "toolbar", &toolbar)
        })
        .unwrap();
    let chat = crate::conversation::probe::install(&catalog.library);
    let mut session = Session::attach(catalog, profile).unwrap();
    let file = root.join("synthetic.txt");
    fs::write(&file, "first\n第二项\nlast").unwrap();
    crate::run(true, move |cx| {
        assert!(session.bind_desktop(true, |_, _| true, |_| true));
        assert!(session.application().bind_notes(true, |_, _| {}));
        shell::install(cx);
        crate::overlay::install(cx);
        session.application().tasks.configure_worker(Some(
            andthen_application::script::Runner::new(worker.clone(), true),
        ));
        let reader = session.application().tasks.reader().unwrap();
        cx.spawn(async move |cx| {
            let input = cx
                .background_executor()
                .spawn(async move { reader.import_confirmed_text_file(file) })
                .await
                .unwrap();
            let id = input.single().unwrap().reference().id();
            let (lineage, history, print) = run(cx, &root, id, script).await;
            after_library_close(cx).await;
            chat.exercise(cx, script).await;
            after_library_close(cx).await;
            let previous = session.application().store().unwrap();
            #[cfg(target_os = "macos")]
            search_trial(cx, session).await;
            #[cfg(not(target_os = "macos"))]
            drop(session);
            // Hold the last owner until the client and all view leases retire.
            // A weak count can reach zero before SQLite finishes closing.
            wait(cx, "previous library client shutdown", || {
                (std::sync::Arc::strong_count(&previous) == 1).then_some(())
            })
            .await;
            let path = root.join("library");
            cx.background_executor()
                .spawn(async move {
                    drop(
                        std::sync::Arc::try_unwrap(previous)
                            .ok()
                            .expect("last writer"),
                    );
                    lineage.reopen(&path)
                })
                .await;
            let reopened = history.reopen(cx, &root, worker, script).await;
            after_library_close(cx).await;
            print.reopen(cx, script).await;
            #[cfg(target_os = "macos")]
            {
                after_library_close(cx).await;
                search_trial(cx, reopened).await;
            }
            #[cfg(not(target_os = "macos"))]
            drop(reopened);
            wait(cx, "workspace cleanup", || fs::remove_dir_all(&root).ok()).await;
            println!("GPUI operation interaction passed");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

/// Select the only legal branch in a real choice menu. The attached model is
/// text-only. A disabled default image must not disable the whole control.
pub(crate) async fn choose_ocr(cx: &AsyncApp, template: Uuid) {
    use andthen_application::content::{
        Origin,
        access::{Intent, Policy},
    };
    use andthen_application::operations::OperationId;
    let app = DesktopWorkspace::application().unwrap();
    let reader = app.tasks.reader().unwrap();
    let store = app.store().unwrap();
    let input = cx
        .background_executor()
        .spawn(async move {
            let policy = Policy {
                authorized: true,
                same_library: true,
                current: true,
                ..Default::default()
            };
            let andthen_application::input::monitor::NativeSnapshot::Image { data, masks, .. } =
                devices::picture()
            else {
                unreachable!()
            };
            let input = reader
                .begin(Origin::Import, Intent::Confirm, policy)
                .unwrap()
                .image(
                    policy,
                    data.as_slice().into(),
                    masks.clone().map(Into::into),
                )
                .unwrap();
            let reference = input.single().unwrap().reference();
            let id = reference.id().to_string().to_uppercase();
            store
                .publish_record(false, |repo| {
                    let body = repo.body(&id)?.unwrap();
                    let mut doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    doc["ocr"] = "visible-ocr-only".into();
                    repo.write_recognition(
                        &id,
                        &body,
                        masks.as_deref(),
                        &serde_json::to_vec(&doc).unwrap(),
                    )
                })
                .unwrap();
            reader.select(reference, None, None).unwrap()
        })
        .await;
    assert_eq!(input.single().unwrap().ocr(), Some("visible-ocr-only"));
    let key = OperationId::Template(template);
    let choice = app
        .tasks
        .menu(&input)
        .into_iter()
        .find(|c| c.offer.id == key)
        .unwrap();
    assert!(choice.can_configure());
    assert_ne!(
        app.tasks.preflight_choice(&choice, &HashMap::new()),
        Status::Ready
    );
    assert_eq!(
        app.tasks
            .preflight_choice(&choice, &HashMap::from([("mode".into(), "ocr".into())])),
        Status::Ready
    );
    let (ready, ack) = async_channel::bounded(1);
    cx.update(|cx| {
        super::open_selection(
            input,
            || true,
            move || {
                ready.try_send(()).unwrap();
            },
            cx,
        )
    });
    wait(cx, "conditional image mounted", || ack.try_recv().ok()).await;
    let handle = super::window::current().unwrap().0;
    let focused = || cx.update(|cx| handle.update(cx, |_, w, cx| w.focused(cx)).unwrap());
    let before = focused();
    click(cx, handle, &key.key()).await;
    wait(cx, "conditional dropdown open", || {
        (focused() != before).then_some(())
    })
    .await;
    for key in ["up", "enter"] {
        cx.update(|cx| {
            handle
                .update(cx, |_, win, cx| {
                    win.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke::parse(key).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                })
                .unwrap()
        });
        cx.background_executor()
            .timer(Duration::from_millis(40))
            .await;
    }
}

pub(crate) async fn script_handoff(
    cx: &AsyncApp,
    script: Uuid,
    template: Uuid,
    offline: bool,
) -> (u64, AnyWindowHandle) {
    use crate::{assistant::Assistant, overlay};
    use andthen_application::{content::Origin, editor::pad};
    let app = DesktopWorkspace::application().unwrap();
    let source = app.tasks.temporary("one tip", Origin::Selection);
    let open = || app.open_script(source.clone());
    assert!(!overlay::discard_launch(false, open));
    assert!(!pad::has_windows());
    assert!(overlay::discard_launch(true, open));
    assert!(!pad::has_windows());
    assert!(open());
    let (tip, window) = wait(cx, "script picker", || overlay::probe_script(false)).await;
    let frame = |owner| {
        cx.update(|cx| {
            let view = overlay::probe_view::<Assistant>(owner, cx)?;
            let (id, revision, answer) = view.read(cx).probe_script();
            Some((id.to_owned(), revision.to_owned(), answer.to_owned()))
        })
    };
    assert!(frame(tip).unwrap().1.is_empty());
    click(cx, window, "choose-script").await;
    let result = wait(cx, "script reply", || {
        frame(tip).filter(|v| v.2 == "[one tip]")
    })
    .await;
    assert!(!result.1.is_empty());
    if offline {
        let root = app.store().unwrap().root().to_owned();
        fs::rename(&root, root.with_file_name("unavailable")).unwrap();
    } else {
        app.tasks.fail_note_writes(true);
    }
    click(cx, window, "note-script").await;
    wait(cx, "note failure before handoff", || {
        (app.tasks.pending().len() == 1).then_some(())
    })
    .await;
    expect_copy(cx, window, "[one tip]").await;
    overlay::discard_launch(true, || {
        crate::script::command(tip, "expand", &result.0, "{}")
    });
    assert_eq!(frame(tip), Some(result.clone()));
    click(cx, window, "expand-script").await;
    let editor = wait(cx, "script expanded with the same result", || {
        let (owner, _) = overlay::probe_script(true)?;
        (overlay::probe_script(false).is_none() && frame(owner) == Some(result.clone()))
            .then_some(owner)
    })
    .await;
    assert!(pad::dispatch(tip, &result.0, "close", "").is_none());
    assert_eq!(frame(editor), Some(result));
    let (_, expanded) = overlay::probe_script(true).unwrap();
    let fragment = async || {
        click(cx, expanded, "process-script").await;
        let panel = scenarios::target(cx, 1).await;
        scenarios::fragment(cx, panel, 1..4).await;
        assert_eq!(
            selection(cx, panel).unwrap().single().unwrap().text(),
            Some("one")
        );
        panel
    };
    let panel = fragment().await;
    let op = andthen_application::operations::OperationId::Script(script);
    scenarios::args(cx, panel, &op.key(), "!").await;
    outputs(cx, panel, &["one!"]).await;
    color::close_result(cx, panel).await;
    assert_eq!(app.tasks.pending().len(), 1);
    let panel = fragment().await;
    click(
        cx,
        panel,
        &andthen_application::operations::OperationId::Template(template).key(),
    )
    .await;
    (editor, panel)
}

pub(crate) async fn finish_script_handoff(cx: &AsyncApp, editor: u64, result: AnyWindowHandle) {
    use andthen_application::editor::pad;
    let app = DesktopWorkspace::application().unwrap();
    let [pending] = app.tasks.pending()[..] else {
        panic!("the original note must still be pending")
    };
    app.tasks.fail_note_writes(false);
    let _retry = app.tasks.retry(pending).unwrap();
    wait(cx, "only the failed note is retried", || {
        cx.update(|cx| {
            let view = crate::overlay::probe_view::<crate::assistant::Assistant>(editor, cx)?;
            (app.tasks.pending().is_empty() && view.read(cx).probe_note_saved()).then_some(())
        })
    })
    .await;
    assert!(app.tasks.retry(pending).is_err());
    if window::current().is_some() {
        color::close_result(cx, result).await;
    }
    crate::overlay::close(editor);
    wait(cx, "script release", || (!pad::has_windows()).then_some(())).await;
    eprintln!("GPUI script handoff with pending note passed");
}
