//! H9d. Only the cutter and clipboard supply synthetic data. All inputs,
//! including archived groups, are selected in the normal operation panels.
mod cutter;
mod print;
use super::*;
use andthen_application::{
    content::ContentRef, content::Reader, content::Representation, content::Retention,
    operations::OperationId, operations::UsePurpose,
};
use andthen_application::{
    input::{ClipboardFrame, bubbles, monitor::NativeSnapshot},
    markup,
};
use andthen_core::Rect;
use color::{close_result, input, receipt, references, script_one, show, visit};

// A punches a 3 x 2 rectangle and an isolated square (14 exposed edges).
// B punches an L of four squares. Two of those overlap A. Both include a
// black registration strip so ignoring the seal changes both answers.
const A: [u8; 8] = [3, 0x73, 0x73, 3, 3, 0x0b, 3, 3];
const B: [u8; 8] = [3, 3, 0x3b, 0x23, 3, 3, 3, 3];

fn samples(reader: Reader) -> (Selection, NativeSnapshot, NativeSnapshot) {
    let connected = std::cell::Cell::new(false);
    assert!(matches!(
        cutter::import(&reader, &connected, || panic!("read before permission")),
        Err(Error::Denied)
    ));
    connected.set(true);
    assert!(matches!(
        cutter::import(&reader, &connected, || {
            connected.set(false);
            A
        }),
        Err(Error::Denied)
    ));
    connected.set(true);
    let read = |rows| cutter::import(&reader, &connected, || rows).unwrap();
    let sample = read(A);
    assert_eq!(sample.retention(), Retention::Session);
    let snapshot = |s: &Selection| {
        let frame = reader.rendered(s).unwrap();
        NativeSnapshot::image(frame.pixels.to_vec().into(), |bytes| {
            Some(("8 × 8".into(), bytes.to_vec()))
        })
    };
    let a = snapshot(&sample);
    (sample, a, snapshot(&read(B)))
}

fn verify(reader: &Reader, selected: &Selection, expected: [u8; 8], internal: bool) {
    let frame = reader.rendered(selected).unwrap();
    assert_eq!(frame.reference, selected.single().unwrap().reference());
    if internal {
        assert_eq!(
            markup::recognition_masks(frame.markup.as_deref(), 8, 8).unwrap(),
            [Rect::new(6., 0., 2., 8.)]
        );
    } else {
        assert!(frame.markup.is_none());
    }
    let pixels = image::load_from_memory(&frame.pixels).unwrap().into_rgb8();
    assert_eq!(pixels.dimensions(), (8, 8));
    for (x, y, pixel) in pixels.enumerate_pixels() {
        let black = expected[y as usize] & (0x80 >> x) != 0;
        assert_eq!(pixel.0, [if black { 0 } else { 255 }; 3]);
    }
}

struct Run {
    inputs: Vec<ContentRef>,
    results: Vec<ContentRef>,
    script: ContentRef,
    chosen: usize,
}

async fn operate(
    cx: &AsyncApp,
    window: AnyWindowHandle,
    script: Uuid,
    pitch: &str,
    expected: &[&str],
    keep: Retention,
) -> Run {
    let multi = expected.len() > 1;
    let (op, chosen) = if multi {
        (print::INK, 1)
    } else {
        (print::CUT, 0)
    };
    let mut selected = input(cx, window, if multi { 2 } else { 1 }).await;
    if multi {
        let ids = references(&selected);
        let (a, b) = (ids[0], ids[1]);
        assert_ne!(a, b);
        let event = selected.items()[0].event().unwrap();
        for (key, order) in [("Move up-1", vec![b, a]), ("Repeat-1", vec![b, a, a])] {
            click(cx, window, key).await;
            selected = input(cx, window, order.len()).await;
            assert_eq!(references(&selected), order);
        }
        for (item, member) in selected.items().iter().zip([1, 0, 0]) {
            assert_eq!(item.event(), Some(event));
            assert_eq!(item.member(), Some(member));
        }
    }
    assert_eq!(selected.retention(), keep);
    let inputs = references(&selected);
    let (reader, view, rows) = panel(cx, window, |p| {
        let choice = p.choices().into_iter().find(|c| c.offer.id == op)?;
        assert_eq!(
            choice.offer.status,
            Status::Parameters(vec!["pitch".into()])
        );
        let Some(uses) = choice.uses() else {
            panic!("expected one plan")
        };
        assert_eq!(uses.len(), inputs.len());
        for (position, slot) in uses.iter().enumerate() {
            assert_eq!(slot.position, position);
            assert_eq!(slot.purpose, UsePurpose::Transform);
            assert_eq!(slot.representation, Representation::RenderedImage);
        }
        let view = p.tasks.open(&[selected]).unwrap();
        let rows = view
            .rows()
            .map(|(id, _)| p.tasks.pick(&[view.row(id)]).unwrap())
            .collect::<Vec<_>>();
        Some((p.tasks.reader().unwrap(), view, rows))
    })
    .unwrap();
    cx.background_executor()
        .spawn(async move {
            for (index, row) in rows.iter().enumerate() {
                verify(
                    &reader,
                    row,
                    if multi && index == 0 { B } else { A },
                    !multi && keep == Retention::Library,
                );
            }
        })
        .await;
    drop(view);
    scenarios::args(cx, window, &op.key(), pitch).await;
    outputs(cx, window, expected).await;
    let results = receipt(cx, window, keep).await;
    assert_eq!(results.len(), expected.len());
    click(cx, window, &format!("result-{chosen}")).await;
    assert_eq!(references(&input(cx, window, 1).await), [results[chosen]]);
    let script = script_one(cx, window, script, expected[chosen], keep).await;
    println!(
        "H9d {op:?} window={:?} pitch={pitch} {inputs:?} -> {expected:?} {results:?} selected={chosen} script={script:?}",
        window.window_id()
    );
    Run {
        inputs,
        results,
        script,
        chosen,
    }
}

async fn close_quick(cx: &AsyncApp, quick: AnyWindowHandle) {
    click(cx, quick, "close").await;
    assert!(bubbles::shortcut("closeInput", None));
    wait(cx, "closed stencil preview", || {
        cx.update(|cx| quick.update(cx, |_, _, _| ()).is_err().then_some(()))
    })
    .await;
}

// Search by occurrence. The second dedicated copy has a different order,
// and older H9 samples are also present in this library.
async fn archived(cx: &AsyncApp, event: Uuid) {
    let view = wait(cx, "stencil clipboard order", || {
        bubbles::peek_view().filter(|v| v.ready)
    })
    .await;
    for index in 1..view.count {
        assert!(bubbles::peek_action("more", ""));
        let view = wait(cx, "stencil preview frame", || {
            bubbles::peek_view().filter(|v| v.index == index && v.frame != 0)
        })
        .await;
        let frame = ClipboardFrame::get(view.frame).unwrap();
        if frame
            .choice()
            .is_some_and(|m| Uuid::parse_str(&m.id).unwrap() == event)
        {
            return;
        }
    }
    panic!("missing archived stencil event {event}");
}

pub(super) struct History {
    owner: Uuid,
    cut: Run,
    ink: [Run; 2],
}

pub(super) async fn exercise(
    cx: &AsyncApp,
    library: AnyWindowHandle,
    board: &devices::Board,
    script: Uuid,
) -> History {
    let app = DesktopWorkspace::application().unwrap();
    print::register(&app.tasks).unwrap();
    let reader = app.tasks.reader().unwrap();
    let (sample, a, b) = cx
        .background_executor()
        .spawn(async move { samples(reader) })
        .await;
    let result = show(cx, sample).await;
    click(cx, result, "builtin.saveSelected").await;
    let saved = receipt(cx, result, Retention::Library).await[0];
    close_result(cx, result).await;
    visit(cx, library, Section::Images, saved.id()).await;
    let cut = operate(cx, library, script, "2", &["28 mm"], Retention::Library).await;
    assert_eq!(cut.inputs, [saved]);
    click(cx, library, "close").await;
    let quick = board
        .copy(cx, NativeSnapshot::Group(vec![a.clone(), b.clone()]))
        .await;
    click(cx, quick, "process-quick").await;
    // The independent copy includes the 2 × 8 reference strip (20 extra edges).
    operate(cx, quick, script, "3", &["102 mm"], Retention::Session).await;
    close_quick(cx, quick).await;

    let reader = app.tasks.reader().unwrap();
    let first_image = a.clone();
    let (owner, event, first) = cx
        .background_executor()
        .spawn(async move {
            let NativeSnapshot::Image { data, .. } = &first_image else {
                unreachable!()
            };
            let hit = reader
                .search(&Default::default(), 256, 0)
                .unwrap()
                .hits
                .into_iter()
                .find(|h| {
                    h.member == Some(0)
                        && reader
                            .resolve(h, None)
                            .and_then(|s| reader.rendered(&s))
                            .is_ok_and(|frame| frame.pixels.as_ref() == data.as_slice())
                })
                .unwrap();
            (hit.owner, hit.event().unwrap(), hit.reference().unwrap())
        })
        .await;
    let quick = board.copy(cx, NativeSnapshot::Group(vec![b, a])).await;
    archived(cx, event).await;
    click(cx, quick, "process-quick").await;
    let q = operate(
        cx,
        quick,
        script,
        "3",
        &["180 mm²", "45 mm²", "0 mm²"],
        Retention::Library,
    )
    .await;
    assert_eq!(q.inputs[1], first);
    close_quick(cx, quick).await;
    visit(cx, library, Section::Clipboard, owner).await;
    let l = operate(
        cx,
        library,
        script,
        "2",
        &["80 mm²", "20 mm²", "0 mm²"],
        Retention::Library,
    )
    .await;
    click(cx, library, "close").await;
    assert_eq!(q.inputs, l.inputs);
    assert_eq!(print::counts(), (2, 2));
    History {
        owner,
        cut,
        ink: [q, l],
    }
}

impl History {
    pub(super) async fn reopen(self, cx: &AsyncApp, script: Uuid) {
        let app = DesktopWorkspace::application().unwrap();
        print::register(&app.tasks).unwrap();
        let reader = app.tasks.reader().unwrap();
        let store = app.store().unwrap();
        let (history, prior) = cx
            .background_executor()
            .spawn(async move {
                store
                    .read(|db, _| {
                        for job in [&self.cut, &self.ink[0], &self.ink[1]] {
                            for output in &job.results {
                                assert_eq!(db.inputs(*output)?, job.inputs);
                            }
                            assert_eq!(db.inputs(job.script)?, [job.results[job.chosen]]);
                        }
                        Ok(())
                    })
                    .unwrap();
                let hits = reader.search(&Default::default(), 256, 0).unwrap().hits;
                let exact = |reference| {
                    let hit = hits
                        .iter()
                        .find(|h| h.reference() == Some(reference))
                        .unwrap();
                    let s = reader.resolve(hit, None).unwrap();
                    assert_eq!(references(&s), [reference]);
                    s
                };
                verify(&reader, &exact(self.cut.inputs[0]), A, true);
                verify(&reader, &exact(self.ink[0].inputs[1]), A, false);
                let prior = [exact(self.cut.results[0]), exact(self.ink[0].results[0])];
                (self, prior)
            })
            .await;
        for (selected, value) in prior.into_iter().zip(["28 mm", "180 mm²"]) {
            let result = show(cx, selected).await;
            script_one(cx, result, script, value, Retention::Library).await;
            close_result(cx, result).await;
        }
        assert_eq!(print::counts(), (2, 2));
        cx.update(|cx| shell::show("library", true, cx));
        let library = wait(cx, "reopened stencil library", || {
            cx.update(|cx| shell::with_library(cx, |_, w, _| w.window_handle()))
        })
        .await;
        visit(cx, library, Section::Images, history.cut.inputs[0].id()).await;
        let cut = operate(cx, library, script, "4", &["56 mm"], Retention::Library).await;
        assert_eq!(cut.inputs, history.cut.inputs);
        click(cx, library, "close").await;
        visit(cx, library, Section::Clipboard, history.owner).await;
        let ink = operate(
            cx,
            library,
            script,
            "4",
            &["320 mm²", "80 mm²", "0 mm²"],
            Retention::Library,
        )
        .await;
        assert_eq!(ink.inputs, history.ink[0].inputs);
        click(cx, library, "close").await;
        cx.update(|cx| library.update(cx, |_, w, _| w.remove_window()).unwrap());
        assert_eq!(print::counts(), (3, 3));
        println!("H9d protected stencil history, distinct layers and Worker continuation passed");
    }
}
