//! Independent extension exercise. Only the colorimeter samples, clipboard
//! and OS facts are synthetic. The two transforms share one registration.
mod measure;
mod meter;
use super::*;
use andthen_application::{
    content::ContentRef, content::Reader, content::Representation, content::Retention,
    content::access::Policy, operations::OperationId, operations::UsePurpose,
};
use andthen_application::{
    input::{bubbles, monitor::NativeSnapshot},
    markup,
};
use andthen_core::Rect;
use scenarios::{args, target};

const A: [[u8; 3]; 2] = [[32, 96, 208], [96, 144, 144]];
const B: [[u8; 3]; 2] = [[64, 192, 128], [96, 224, 128]];

fn samples(reader: Reader) -> (Selection, NativeSnapshot) {
    let allowed = Policy {
        authorized: true,
        same_library: true,
        current: true,
        ..Default::default()
    };
    let denied = Policy {
        authorized: false,
        ..allowed
    };
    assert!(matches!(
        meter::read(
            &reader,
            denied,
            || panic!("read before permission"),
            || allowed
        ),
        Err(Error::Denied)
    ));
    assert!(matches!(
        meter::read(&reader, allowed, || A, || denied),
        Err(Error::Denied)
    ));
    let read = |pair| meter::read(&reader, allowed, || pair, || allowed).unwrap();
    let a = read(A);
    assert_eq!(a.retention(), Retention::Session);
    let snapshot = |input: &Selection| {
        let frame = reader.rendered(input).unwrap();
        let masks = markup::recognition_masks(frame.markup.as_deref(), 64, 64).unwrap();
        assert_eq!(masks, [Rect::new(0., 32., 64., 32.)]);
        NativeSnapshot::Image {
            data: frame.pixels.to_vec().into(),
            masks: Some(frame.markup.unwrap().to_vec()),
            preview: |pixels| Some(("64 × 64".into(), pixels.to_vec())),
        }
    };
    let group = NativeSnapshot::Group(vec![snapshot(&a), snapshot(&read(B))]);
    (a, group)
}

pub(super) async fn show(cx: &AsyncApp, input: Selection) -> AnyWindowHandle {
    let count = input.items().len();
    cx.update(|cx| open_selection(input, || true, || {}, cx));
    target(cx, count).await
}

pub(super) async fn close_result(cx: &AsyncApp, window: AnyWindowHandle) {
    click(cx, window, "close").await;
    wait(cx, "closed swatch", || {
        window::current().is_none().then_some(())
    })
    .await;
}

pub(super) async fn receipt(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    retention: Retention,
) -> Vec<ContentRef> {
    wait(cx, "operation receipt", || {
        panel(cx, window, |p| {
            assert_eq!(p.issue, None);
            let Page::Content(Materials {
                view,
                watch: Some(watch),
                selected: None,
            }) = &p.page
            else {
                return None;
            };
            let snapshot = watch.subscription.snapshot().unwrap();
            if matches!(snapshot.state, State::Running) {
                return None;
            }
            let State::Complete(results) = snapshot.state else {
                panic!("measurement not completed")
            };
            let ids = results
                .items()
                .iter()
                .map(|i| {
                    assert_eq!(i.retention(), retention);
                    i.reference()
                })
                .collect::<Vec<_>>();
            if !view
                .rows()
                .map(|(_, s)| s.reference())
                .eq(ids.iter().copied())
            {
                return None;
            }
            println!(
                "H9 window {:?} execution {:?} complete {retention:?} {ids:?}",
                window.window_id(),
                watch.subscription.id()
            );
            Some(ids)
        })
    })
    .await
}

pub(super) async fn visit(cx: &AsyncApp, window: AnyWindowHandle, section: Section, id: Uuid) {
    let library = DesktopWorkspace::library().unwrap();
    library.visit(section, Some(id));
    library::projection::request(Mode::Refresh, false, cx, project);
    wait(cx, "selected color card", || {
        (!library.page_status().0 && library.active_card()?.key == *id.as_bytes()).then_some(())
    })
    .await;
    // The prior stale-note exercise leaves a dismissible alert above the
    // bottom toolbar. Dismiss it without discarding the conflicting draft.
    if library.note_alert().is_some() {
        use andthen_application::{BrowserCommand, BrowserEffect, Command};
        let dismiss = BrowserCommand::parse(Command {
            op: "dismiss",
            id: "",
            value: "",
        })
        .unwrap();
        assert!(matches!(
            dismiss.resolve_library(library.browser_context(None), &library),
            Some(BrowserEffect::Dismiss)
        ));
        assert!(library.note_alert().is_none());
        project(&mut cx.clone(), false);
    }
    click(cx, window, "process").await;
    wait(cx, "mounted color library panel", || {
        panel(cx, window, |_| Some(()))
    })
    .await;
}

pub(super) async fn input(cx: &AsyncApp, window: AnyWindowHandle, count: usize) -> Selection {
    wait(cx, "requested image positions", || {
        panel(cx, window, |p| {
            assert_eq!(p.issue, None);
            Some(())
        })?;
        let value = selection(cx, window)?;
        assert_eq!(value.items().len(), count);
        Some(value)
    })
    .await
}

pub(super) fn references(s: &Selection) -> Vec<ContentRef> {
    s.items()
        .iter()
        .map(andthen_application::content::Selected::reference)
        .collect()
}

struct Run {
    inputs: Vec<ContentRef>,
    outputs: Vec<ContentRef>,
    script: ContentRef,
}

pub(super) async fn script_one(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    script: Uuid,
    value: &str,
    keep: Retention,
) -> ContentRef {
    args(cx, window, &OperationId::Script(script).key(), "!").await;
    outputs(cx, window, &[&format!("{value}!")]).await;
    receipt(cx, window, keep).await[0]
}

async fn measure(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    script: Uuid,
    many: bool,
    keep: Retention,
) -> Run {
    let selected = input(cx, window, if many { 2 } else { 1 }).await;
    let mut inputs = references(&selected);
    let (op, channel, expected, chosen): (_, _, &[&str], _) = if many {
        let (a, b) = (inputs[0], inputs[1]);
        assert_ne!(a, b);
        assert_eq!(
            selected.items()[0].event().unwrap(),
            selected.items()[1].event().unwrap()
        );
        for (key, order) in [
            ("Repeat-1", vec![a, b, b]),
            ("Move up-1", vec![b, a, b]),
            ("Repeat-1", vec![b, a, a, b]),
        ] {
            click(cx, window, key).await;
            let selected = input(cx, window, order.len()).await;
            assert_eq!(references(&selected), order);
            inputs = order;
        }
        (measure::CHANGES, "G", &["-88", "0", "88"], 2)
    } else {
        (measure::MEAN, "R", &["64"], 0)
    };
    panel(cx, window, |panel| {
        let choice = panel.choices().into_iter().find(|c| c.offer.id == op)?;
        assert_eq!(
            choice.offer.status,
            Status::Parameters(vec!["channel".into()])
        );
        let Some(uses) = choice.uses() else {
            panic!("one transform plan")
        };
        assert_eq!(uses.len(), inputs.len());
        for (index, slot) in uses.iter().enumerate() {
            assert_eq!(slot.position, index);
            assert_eq!(slot.purpose, UsePurpose::Transform);
            assert_eq!(slot.representation, Representation::RenderedImage);
        }
        Some(())
    })
    .unwrap();
    args(cx, window, &op.key(), channel).await;
    outputs(cx, window, expected).await;
    let outputs = receipt(cx, window, keep).await;
    assert_eq!(outputs.len(), expected.len());
    println!(
        "H9a {op:?} channel={channel} inputs={inputs:?} visible={expected:?} selected={chosen}"
    );
    click(cx, window, &format!("result-{chosen}")).await;
    assert_eq!(references(&input(cx, window, 1).await), [outputs[chosen]]);
    let script = script_one(cx, window, script, expected[chosen], keep).await;
    Run {
        inputs,
        outputs,
        script,
    }
}

pub(super) struct History {
    owner: Uuid,
    average: Run,
    steps: [Run; 2],
}

pub(super) async fn exercise(
    cx: &AsyncApp,
    library: AnyWindowHandle,
    board: &devices::Board,
    script: Uuid,
) -> History {
    let app = DesktopWorkspace::application().unwrap();
    measure::register(&app.tasks).unwrap();
    let reader = app.tasks.reader().unwrap();
    let (sample, group) = cx
        .background_executor()
        .spawn(async move { samples(reader) })
        .await;
    let first = app.tasks.temporary(
        "coordinate",
        andthen_application::content::Origin::Selection,
    );
    let result = show(cx, first.clone()).await;
    let expected = [references(&first)[0], references(&sample)[0]];
    show(cx, sample.clone()).await;
    click(cx, result, "combine-previous").await;
    let joined = input(cx, result, 2).await;
    assert_eq!(references(&joined), expected);
    close_result(cx, result).await;
    let result = show(cx, sample).await;
    click(cx, result, "builtin.saveSelected").await;
    let saved = receipt(cx, result, Retention::Library).await[0];
    let image = wait(cx, "protected result thumbnail", || {
        panel(cx, result, |panel| {
            let Page::Content(content) = &panel.page else {
                return None;
            };
            let (row, item) = content.view.rows().next()?;
            assert_eq!(item.reference(), saved);
            panel.previews.images.get(&row).cloned()
        })
    })
    .await;
    let pixels = image::load_from_memory(&image.bytes).unwrap().into_rgb8();
    assert_eq!(pixels.get_pixel(2, 2).0, [0; 3]);
    assert_eq!(pixels.get_pixel(2, pixels.height() - 2).0, A[0]);
    eprintln!(
        "GPUI explicitly combined external inputs; result thumbnail confirms the protected composite"
    );
    close_result(cx, result).await;

    visit(cx, library, Section::Images, saved.id()).await;
    let average = measure(cx, library, script, false, Retention::Library).await;
    assert_eq!(average.inputs, [saved]);
    click(cx, library, "close").await;

    let quick = board.copy(cx, group.clone()).await;
    click(cx, quick, "process-quick").await;
    measure(cx, quick, script, false, Retention::Session).await;
    click(cx, quick, "close").await;
    assert!(bubbles::shortcut("closeInput", None));

    // The dedicated copy shows one member at a time. The next two entries
    // are the second member and the complete archived occurrence. A second
    // observation ensures the group was saved before the order was frozen.
    let quick = board.copy(cx, group).await;
    wait(cx, "loaded clipboard history", || {
        bubbles::peek_view().filter(|v| v.ready && v.count > 2)
    })
    .await;
    for index in [1, 2] {
        assert!(bubbles::peek_action("more", ""));
        wait(cx, "next clipboard position", || {
            bubbles::peek_view().filter(|v| v.index == index && v.frame != 0)
        })
        .await;
    }
    click(cx, quick, "process-quick").await;
    let q = measure(cx, quick, script, true, Retention::Library).await;
    click(cx, quick, "close").await;
    assert!(bubbles::shortcut("closeInput", None));
    wait(cx, "closed group preview", || {
        cx.update(|cx| quick.update(cx, |_, _, _| ()).is_err().then_some(()))
    })
    .await;
    let first = q.inputs[1];
    let reader = app.tasks.reader().unwrap();
    let owner = cx
        .background_executor()
        .spawn(async move {
            reader
                .search(&Default::default(), 100, 0)
                .unwrap()
                .hits
                .into_iter()
                .find(|h| h.reference() == Some(first))
                .unwrap()
                .owner
        })
        .await;
    visit(cx, library, Section::Clipboard, owner).await;
    let l = measure(cx, library, script, true, Retention::Library).await;
    click(cx, library, "close").await;
    assert_eq!(q.inputs, l.inputs);
    assert_eq!(measure::counts(), (2, 2));
    History {
        owner,
        average,
        steps: [q, l],
    }
}

impl History {
    pub(super) async fn reopen(
        self,
        cx: &AsyncApp,
        root: &Path,
        worker: std::path::PathBuf,
        script: Uuid,
    ) -> Session {
        let path = root.join("library");
        let (library, history) = cx
            .background_executor()
            .spawn(async move {
                let library = Library::open(&path).unwrap();
                library
                    .store()
                    .read(|db, _| {
                        for job in [&self.average, &self.steps[0], &self.steps[1]] {
                            for result in &job.outputs {
                                assert_eq!(db.inputs(*result)?, job.inputs);
                            }
                            assert_eq!(db.inputs(job.script)?, [*job.outputs.last().unwrap()]);
                        }
                        Ok(())
                    })
                    .unwrap();
                (library, self)
            })
            .await;
        let settings = root.join("settings");
        let profile = Profile::open(&settings);
        let mut session = Session::attach(
            Catalog {
                library,
                settings,
                trial: true,
            },
            profile,
        )
        .unwrap();
        assert!(session.bind_desktop(true, |_, _| true, |_| true));
        let app = session.application();
        app.tasks
            .configure_worker(Some(andthen_application::script::Runner::new(worker, true)));
        measure::register(&app.tasks).unwrap();
        let reader = app.tasks.reader().unwrap();
        let saved = history.average.inputs[0];
        let output = history.steps[0].outputs[0];
        let (sample, selected) = cx
            .background_executor()
            .spawn(async move {
                let hits = reader.search(&Default::default(), 100, 0).unwrap().hits;
                let exact = |reference| {
                    let hit = hits
                        .iter()
                        .find(|hit| hit.reference() == Some(reference))
                        .unwrap();
                    let value = reader.resolve(hit, None).unwrap();
                    assert_eq!(references(&value), [reference]);
                    value
                };
                let sample = exact(saved);
                let frame = reader.rendered(&sample).unwrap();
                assert_eq!(
                    markup::recognition_masks(frame.markup.as_deref(), 64, 64).unwrap(),
                    [Rect::new(0., 32., 64., 32.)]
                );
                (sample, exact(output))
            })
            .await;
        let result = show(cx, selected).await;
        script_one(cx, result, script, "-88", Retention::Library).await;
        close_result(cx, result).await;
        assert_eq!(measure::counts(), (2, 2));
        let result = show(cx, sample).await;
        measure(cx, result, script, false, Retention::Library).await;
        close_result(cx, result).await;

        app.library
            .local_dates(|_| ("Today".into(), "12:00".into()), library::calendar_day);
        cx.update(|cx| shell::show("library", true, cx));
        let window = wait(cx, "reopened color library", || {
            cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()))
        })
        .await;
        visit(cx, window, Section::Clipboard, history.owner).await;
        let repeated = measure(cx, window, script, true, Retention::Library).await;
        assert_eq!(repeated.inputs, history.steps[0].inputs);
        click(cx, window, "close").await;
        cx.update(|cx| window.update(cx, |_, w, _| w.remove_window()).unwrap());
        assert_eq!(measure::counts(), (3, 3));
        println!(
            "H9a exact history, protected channels, ordered lineage and Worker continuation passed"
        );
        session
    }
}
