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
fn record(window: &Window, key: &str, rect: &Bounds<Pixels>) {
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
        if let Some(rect) = bounds.get(2) {
            record(window, &choose, rect)
        }
        if let Some(rect) = bounds.get(3) {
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

async fn wait<T>(cx: &AsyncApp, stage: &str, mut value: impl FnMut() -> Option<T>) -> T {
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

async fn click(cx: &AsyncApp, window: AnyWindowHandle, key: &str) {
    clicks(cx, window, key, 1).await;
}

// A background window can stop receiving display ticks. Lay out the current
// GPUI tree for hit testing without replaying input or using stale coordinates.
async fn button_position(cx: &AsyncApp, window: AnyWindowHandle, key: &str) -> Point<Pixels> {
    let control = (window.window_id(), key.to_owned());
    wait(cx, key, || {
        cx.update(|cx| {
            window
                .update(cx, |_, w, cx| {
                    w.refresh();
                    w.draw(cx).clear(cx);
                })
                .unwrap();
        });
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
                    | "pending"
                    | "back"
                    | "cancel"
                    | "close"
                    | "process-quick"
                    | "strip-0"
                    | "quick-strip-0"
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

fn project(cx: &mut AsyncApp, failed: bool) {
    assert!(!failed, "library query failed");
    library::projection::deliver(cx, false, false, |_| {}, |_| {});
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
                |text| {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![format!("{text}!")])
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
                    |text| {
                        HELD.store(1, Ordering::Release);
                        let deadline = Instant::now() + Duration::from_secs(20);
                        while HELD.load(Ordering::Acquire) != 2 {
                            if Instant::now() > deadline {
                                return Err(Error::Stale);
                            }
                            std::thread::park_timeout(Duration::from_millis(8));
                        }
                        Ok(vec![format!("{text}?")])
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
                |_| Ok(Vec::new()),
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
            let previous = std::sync::Arc::downgrade(&session.application().store().unwrap());
            drop(session);
            // The library client and final window callbacks release their
            // reader leases asynchronously. Never race the old writer.
            wait(cx, "previous library client shutdown", || {
                (previous.strong_count() == 0).then_some(())
            })
            .await;
            let path = root.join("library");
            cx.background_executor()
                .spawn(async move { lineage.reopen(&path) })
                .await;
            let reopened = history.reopen(cx, &root, worker, script).await;
            print.reopen(cx, script).await;
            drop(reopened);
            wait(cx, "workspace cleanup", || fs::remove_dir_all(&root).ok()).await;
            println!("GPUI operation interaction passed");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
