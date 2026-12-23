use super::*;
use crate::workspace::Application;
use delivery::{Outcome, Transfer};
use std::{fs, path::PathBuf};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("andthen-runtime-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn open(&self, existing: bool) -> Application {
        Application::new(Live::open(&self.0.join("library"), existing, 4096).unwrap())
    }
    fn offline<T>(&self, body: impl FnOnce() -> T) -> T {
        let (here, away) = (self.0.join("library"), self.0.join("away"));
        fs::rename(&here, &away).unwrap();
        let result = body();
        fs::rename(away, here).unwrap();
        result
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn caps() -> Capabilities {
    Capabilities {
        editor: true,
        clipboard_write: true,
        library: true,
        export_target: true,
        scripts: true,
        ..Default::default()
    }
}
fn submit(tasks: &Tasks, input: Selection, id: OperationId) -> Submission {
    let choice = tasks
        .available(&input, &caps())
        .into_iter()
        .find(|choice| choice.offer.id == id)
        .unwrap();
    assert_eq!(choice.offer.status, Status::Ready);
    tasks
        .submit(Uuid::new_v4(), &choice, input, HashMap::new(), &caps())
        .unwrap()
}
fn note(tasks: &Tasks) -> Run {
    submit(
        tasks,
        tasks.temporary("draft", Origin::Selection),
        OperationId::Builtin(Builtin::SaveNote),
    )
    .test_job()
    .unwrap()
}

#[test]
fn fresh_note_is_a_writable_input_even_when_readback_is_unavailable() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    tasks.content.fail_readback.store(true, Ordering::Release);
    let State::Complete(saved) = tasks.finish(note(tasks).execute_builtin()).unwrap() else {
        panic!()
    };
    let item = saved.single().unwrap();
    assert_eq!(item.text(), Some("draft"));
    assert!(item.writable_note());
    let input = saved.select(&[0]).unwrap();
    assert!(
        tasks
            .action(OperationId::Native("removeEmptyLines"), &input)
            .is_some()
    );
    let from_disk = tasks
        .reader()
        .unwrap()
        .select(item.reference(), None, None)
        .unwrap();
    // A new load has its own instance. It must expose the same content
    // revision and support the same next operation as the commit receipt.
    let stored = from_disk.single().unwrap();
    assert_eq!(item.reference(), stored.reference());
    assert_eq!(item.origin(), stored.origin());
    assert_eq!(item.text(), stored.text());
    assert_eq!(item.representation(), stored.representation());
    assert!(stored.writable_note());
    for source in [input, from_disk] {
        let run = submit(tasks, source, OperationId::Native("removeEmptyLines"))
            .test_job()
            .unwrap();
        let State::Complete(output) = tasks.finish(run.execute_builtin()).unwrap() else {
            panic!()
        };
        assert_eq!(output.single().unwrap().text(), Some("draft"));
    }
}

#[test]
fn late_observer_recovers_the_committed_batch_without_reexecuting() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let queue = jobs::bind();
    let run = note(tasks);
    let id = run.id();
    let observer = tasks.subscribe(id).unwrap();
    tasks
        .content
        .fail_certification
        .store(true, Ordering::Release);
    tasks.finish(run.execute_builtin()).unwrap();
    tasks
        .content
        .fail_certification
        .store(false, Ordering::Release);
    tasks.content.fail_readback.store(true, Ordering::Release);
    let snapshot = observer.snapshot().unwrap();
    assert_eq!(snapshot.persistence, Persistence::Stored);
    let ready = snapshot.ready.unwrap();
    let frozen = ready.select(&[0]).unwrap();
    let (key, _) = frozen.single().unwrap().publication().unwrap();
    let live = tasks.live.get().unwrap();
    let original = live.receipt(key).unwrap().unwrap().outputs()[0];
    assert_eq!(frozen.single().unwrap().text(), Some("draft"));
    assert!(matches!(snapshot.state, State::CommittedUnavailable(_)));
    assert!(tasks.retry_save(id).is_err() && tasks.pending().is_empty());
    assert!(tasks.rerun(id, Uuid::new_v4(), &caps()).is_err());
    observer.reread().unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert!(matches!(
        observer.snapshot().unwrap().state,
        State::CommittedUnavailable(_)
    ));
    tasks.content.fail_readback.store(false, Ordering::Release);
    observer.reread().unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let State::Complete(saved) = observer.snapshot().unwrap().state else {
        panic!()
    };
    assert_eq!(saved.single().unwrap().reference(), original);
    assert_eq!(frozen.single().unwrap().retention(), Retention::Session);
    assert!(observer.reread().is_err());
    assert!(queue.is_empty());
    jobs::shutdown();
}
fn stored(tasks: &Tasks, text: &str) -> Selection {
    tasks
        .reader()
        .unwrap()
        .import_utf8(access::Intent::Confirm, || Ok(text.as_bytes().to_vec()))
        .unwrap()
}
fn copy(tasks: &Tasks, input: Selection) -> Transfer {
    let Submission::Delivery(batch) = submit(tasks, input, OperationId::Builtin(Builtin::Copy))
    else {
        panic!()
    };
    tasks.release(batch.id());
    batch.prepare(0).unwrap()
}

fn settle_async(tasks: &Tasks) {
    let notice = jobs::runtime().unwrap().block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(5), tasks.incoming.recv())
            .await
            .unwrap()
            .unwrap()
    });
    tasks.apply(notice);
}

#[test]
fn closing_one_view_keeps_the_temporary_result_available_to_other_views() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let run = submit(
        tasks,
        tasks.temporary("two\n\n", Origin::Selection),
        OperationId::Native("removeEmptyLines"),
    )
    .test_job()
    .unwrap();
    let id = run.id();
    let first = tasks.subscribe(id).unwrap();
    let remaining = tasks.subscribe(id).unwrap();
    drop(first);
    let state = remaining.snapshot().unwrap().state;
    assert!(matches!(state, State::Running));

    // Lose the direct completion, as when the initiating view has closed.
    drop(run.execute_builtin());
    let rt = jobs::runtime().unwrap();
    let updated = rt.block_on(remaining.changed()).unwrap();
    assert_eq!(updated.persistence, Persistence::Temporary);
    let State::Complete(results) = updated.state else {
        panic!("remaining view did not receive the result")
    };
    let item = results.single().unwrap();
    assert_eq!(item.text(), Some("two"));
    assert!(item.publication().is_none());
    let late = tasks.subscribe(id).unwrap();
    drop(remaining);
    let output = rt.block_on(late.results()).unwrap();
    assert_eq!(output.single().unwrap().text(), Some("two"));
    drop(late);
    assert!(tasks.observe(id).is_none());
}

#[test]
fn only_closing_the_last_script_view_requests_cancellation() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let op = Uuid::new_v4();
    tasks
        .replace_scripts(vec![Definition::script(
            op,
            "test".into(),
            1,
            "return input".into(),
            vec![],
            true,
        )])
        .unwrap();
    let run = submit(
        tasks,
        tasks.temporary("one", Origin::Selection),
        OperationId::Script(op),
    )
    .test_job()
    .unwrap();
    let source = tasks.subscribe(run.id()).unwrap();
    let other = tasks.subscribe(run.id()).unwrap();
    drop(other);
    assert!(!run.cancel.cancelled());
    drop(source);
    assert!(run.cancel.cancelled());
    drop(run);
    assert!(!tasks.blocks_close());
}

#[test]
fn queue_drop_retry_and_explicit_abandon_do_not_lose_unobserved_publications() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let rt = jobs::runtime().unwrap();
    let queue = jobs::bind();
    let ticket = app
        .save_selection(tasks.temporary("frozen", Origin::Selection))
        .unwrap();
    let id = ticket.id();
    drop(ticket);
    root.offline(|| rt.block_on(queue.try_recv().unwrap()).unwrap());
    let [first] = tasks.pending()[..] else {
        panic!("missing pending publication")
    };
    assert_eq!(first.execution(), Some(id));
    assert!(!tasks.cancel(id));
    assert!(tasks.blocks_close());
    jobs::shutdown();
    assert!(tasks.retry(first).is_err());
    assert!(tasks.abandon(first).is_err());
    let [next] = tasks.pending()[..] else {
        panic!("a rejected queue must retain all outputs")
    };
    let retry_queue = jobs::bind();
    let again = tasks.retry(next).unwrap().unwrap();
    assert!(tasks.retry(next).is_err());
    assert_eq!(again.id(), id);
    drop(retry_queue.try_recv().unwrap());
    assert!(matches!(
        again.snapshot().unwrap().state,
        State::PendingSave(_)
    ));
    drop(again);
    let retry = tasks.retry(tasks.pending()[0]).unwrap().unwrap();
    rt.block_on(retry_queue.try_recv().unwrap()).unwrap();
    let result = rt.block_on(retry.results()).unwrap();
    assert_eq!(result.single().unwrap().text(), Some("frozen"));
    assert!(result.single().unwrap().writable_note());
    drop(retry);
    assert!(!tasks.blocks_close());
    assert!(tasks.pending().is_empty());
    let write = note(tasks);
    let id = write.id();
    tasks.release(id);
    let failure = root.offline(|| write.execute_builtin());
    drop(failure);
    let ticket = tasks.pending()[0];
    assert!(tasks.blocks_close());
    tasks.abandon(ticket).unwrap();
    assert!(tasks.abandon(ticket).is_err());
    assert!(!tasks.blocks_close());
    jobs::shutdown();
}

#[test]
fn cancellation_cannot_erase_a_commit_and_a_switch_excludes_late_work() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let write = note(tasks);
    let id = write.id();
    let receipt = write.execute_builtin();
    assert!(tasks.cancel(id));
    drop(receipt);
    assert!(matches!(tasks.observe(id), Some(State::Complete(_))));
    assert!(tasks.release(id));
    let reader = tasks.reader().unwrap();
    let gate = tasks.close_vote().unwrap();
    assert!(tasks.close_vote().is_none());
    assert!(
        reader
            .begin(Origin::Import, access::Intent::Confirm)
            .is_err()
    );
    drop(gate);
    drop(
        reader
            .begin(Origin::Import, access::Intent::Confirm)
            .unwrap(),
    );
    let write = note(tasks);
    let delivery = copy(tasks, tasks.temporary("before", Origin::Selection));
    tasks.retire();
    assert!(
        delivery
            .dispatch::<()>(|_, _| panic!("old workspace called the device"))
            .is_err()
    );
    assert!(matches!(
        tasks.finish(write.execute_builtin()),
        Err(Error::Retired)
    ));
    assert!(tasks.pending().is_empty());
}

#[test]
fn export_settles_in_any_order_and_retries_only_the_selected_failed_item() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let pair = Selection::new(
        ["one", "two"]
            .into_iter()
            .map(|text| stored(tasks, text).single().unwrap().clone())
            .collect(),
    )
    .unwrap();
    let Submission::Delivery(batch) = submit(tasks, pair, OperationId::Builtin(Builtin::Export))
    else {
        panic!()
    };
    let view = tasks.subscribe(batch.id()).unwrap();
    assert_eq!(batch.len(), 2);
    assert!(batch.prepare(2).is_err());
    let mut calls = vec![];
    for (index, outcome) in [(1, Outcome::Failed), (0, Outcome::Confirmed)] {
        batch
            .prepare(index)
            .unwrap()
            .dispatch(|op, value| {
                assert_eq!(op, Delivery::Export);
                calls.push(value.text().unwrap().to_owned());
                ((), outcome)
            })
            .unwrap()
            .1
            .settle()
            .unwrap();
        assert!(batch.prepare(index).is_err());
        if index == 1 {
            assert!(matches!(view.snapshot().unwrap().state, State::Running));
        }
    }
    let snapshot = view.snapshot().unwrap();
    assert!(matches!(snapshot.state, State::Delivered));
    assert_eq!(snapshot.deliveries.len(), 2);
    assert_eq!(snapshot.deliveries[0].outcome, Outcome::Confirmed);
    assert_eq!(snapshot.deliveries[1].outcome, Outcome::Failed);
    let [ticket] = tasks.pending()[..] else {
        panic!()
    };
    assert!(
        tasks
            .retry_delivery(ticket, &Capabilities::default())
            .is_err()
    );
    assert!(ticket.can_retry() && ticket.needs_folder());
    assert!(matches!(tasks.retry(ticket), Err(Error::Denied)));
    let retry = tasks.retry_delivery(ticket, &caps()).unwrap();
    assert_eq!(retry.len(), 1);
    assert!(tasks.retry_delivery(ticket, &caps()).is_err());
    retry
        .prepare(0)
        .unwrap()
        .dispatch(|_, value| {
            calls.push(value.text().unwrap().to_owned());
            ((), Outcome::Sent)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    assert_eq!(calls, ["two", "one", "two"]);
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.deliveries[0].attempt, 1);
    assert_eq!(snapshot.deliveries[1].attempt, 2);
    assert_eq!(snapshot.deliveries[1].outcome, Outcome::Sent);
    assert!(tasks.pending().is_empty());
    assert!(!tasks.blocks_close());
}

fn sample_image(width: u32) -> crate::content::media::transform::Encoded {
    crate::content::media::transform::Pool::new(&Default::default(), Default::default())
        .png(width, 32, png::ColorType::Rgba, |_, row| row.fill(0))
        .unwrap()
}

fn sample_png(width: u32) -> Arc<[u8]> {
    sample_image(width).png
}

#[test]
fn capture_copy_rejects_the_original_and_retries_from_the_frozen_composite_offline() {
    use crate::{
        images::publication::Render,
        input::{monitor::NativeSnapshot, output::Write},
        library::new_record_id,
    };
    let root = Sandbox::new();
    let live = Live::open(&root.0.join("library"), false, 1 << 28).unwrap();
    let _desktop = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    let tasks = &app.tasks;
    let image = |shade| -> Arc<[u8]> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 32, 32);
        encoder.set_compression(png::Compression::NoCompression);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[shade; 1024])
            .unwrap();
        bytes.into()
    };
    let (pixels, original) = (image(0), image(220));
    assert_eq!(pixels.len(), original.len());
    let mut render = Render::import(
        new_record_id(),
        "Edited".into(),
        "32 × 32 px".into(),
        &pixels,
        b"thumbnail",
    );
    render.original = &original;
    render.origin = Origin::Screenshot;
    let publication = render.publish(&live).unwrap();
    let reference = publication.selection().single().unwrap().reference();
    let saved = tasks
        .reader()
        .unwrap()
        .select(reference, None, None)
        .unwrap();
    let pending = tasks
        .content
        .pending_image(Uuid::new_v4(), pixels.clone(), Origin::Screenshot)
        .unwrap();
    let volume = root.0.join("library/Images-0001.sqlite");
    fs::rename(&volume, root.0.join("offline")).unwrap();
    let rt = jobs::runtime().unwrap();
    for source in [pending, saved] {
        let intent = Uuid::new_v4();
        assert!(matches!(
            rt.block_on(
                tasks
                    .capture_batch(source.clone(), intent, false)
                    .unwrap()
                    .prepare_capture(
                        tasks.history_access(),
                        original.clone(),
                        crate::local::preview_bytes
                    )
            ),
            Err(Error::Stale)
        ));
        let copy = rt
            .block_on(
                tasks
                    .capture_batch(source, intent, true)
                    .unwrap()
                    .prepare_capture(
                        tasks.history_access(),
                        pixels.clone(),
                        crate::local::preview_bytes,
                    ),
            )
            .unwrap();
        let (outcome, report) = copy
            .send(|_, write| {
                let [NativeSnapshot::Image { data, .. }] = write.items else {
                    panic!("expected a single rendered image")
                };
                assert_eq!(data.as_slice(), pixels.as_ref());
                Write::Published {
                    generation: 1,
                    application: None,
                }
            })
            .unwrap();
        assert_eq!(outcome, Outcome::Confirmed);
        report.settle().unwrap();
    }
}

fn completed_capture(tasks: &Rc<Tasks>) -> (Subscription, Completion) {
    let input = tasks
        .reader()
        .unwrap()
        .temporary_image(sample_png(32), None, Origin::Screenshot)
        .unwrap();
    let Submission::Interactive(task) =
        submit(tasks, input, OperationId::Builtin(Builtin::EditImage))
    else {
        panic!()
    };
    let id = task.id();
    let view = tasks.subscribe(id).unwrap();
    assert!(view.snapshot().unwrap().ready.is_none());
    (view, task.publish_image(sample_image(33)))
}

fn published_capture(tasks: &Rc<Tasks>) -> (Subscription, Selection) {
    let (view, completion) = completed_capture(tasks);
    let State::Complete(results) = tasks.finish(completion).unwrap() else {
        panic!()
    };
    (view, results.select(&[0]).unwrap())
}

#[test]
fn cancellation_on_either_side_of_publication_prevents_the_combined_device_call() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    for before_finish in [true, false] {
        let (view, completion) = completed_capture(tasks);
        let id = view.id();
        if before_finish {
            assert!(tasks.cancel(id));
        }
        let State::Complete(results) = tasks.finish(completion).unwrap() else {
            panic!("late cancellation erased the committed content")
        };
        if !before_finish {
            let delivery = tasks
                .capture_batch(results.select(&[0]).unwrap(), Uuid::new_v4(), false)
                .unwrap();
            let copy_id = delivery.id();
            assert_ne!(copy_id, id);
            assert!(tasks.cancel(copy_id));
            assert!(!tasks.cancel(copy_id));
            assert!(matches!(delivery.prepare(0), Err(Error::Stale)));
            tasks.abandon(tasks.pending()[0]).unwrap();
        }
        assert!(!tasks.cancel(id));
        let snapshot = view.snapshot().unwrap();
        assert!(matches!(snapshot.state, State::Complete(_)));
        assert!(snapshot.deliveries.is_empty());
        assert!(tasks.pending().is_empty());
        assert!(!tasks.blocks_close());
        // A fresh, explicit user operation still accepts the same result.
        copy(tasks, results.select(&[0]).unwrap())
            .dispatch(|_, item| {
                assert_eq!(item.reference(), results.single().unwrap().reference());
                ((), Outcome::Confirmed)
            })
            .unwrap()
            .1
            .settle()
            .unwrap();
    }
}

#[test]
fn combined_copy_uses_the_published_frame_and_preserves_it_when_delivery_fails() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let (view, input) = published_capture(tasks);
    let target = input.single().unwrap().reference();
    let intent = Uuid::new_v4();
    let choice = tasks
        .available(&input, &caps())
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(Builtin::Copy))
        .unwrap();
    assert!(
        tasks
            .begin_delivery(intent, &choice, input.clone(), &Default::default())
            .is_err()
    );
    let batch = tasks.capture_batch(input.clone(), intent, false).unwrap();
    let id = batch.id();
    let copy_view = tasks.subscribe(id).unwrap();
    assert!(tasks.capture_batch(input.clone(), intent, false).is_err());
    batch
        .prepare(0)
        .unwrap()
        .dispatch(|op, selected| {
            assert!(!tasks.cancel(id));
            assert_eq!(op, Delivery::Copy);
            assert_eq!(selected.reference(), target);
            assert_eq!(
                &*selected.session_image().unwrap().pixels,
                sample_png(33).as_ref()
            );
            ((), Outcome::Failed)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    let snapshot = view.snapshot().unwrap();
    assert!(
        matches!(snapshot.state,State::Complete(ref result) if result.single().unwrap().reference()==target)
    );
    assert_eq!(
        copy_view.snapshot().unwrap().deliveries[0].outcome,
        Outcome::Failed
    );
    let ticket = tasks.pending()[0];
    assert!(tasks.blocks_close());
    assert!(tasks.capture_batch(input, intent, false).is_err());
    tasks
        .retry_delivery(ticket, &caps())
        .unwrap()
        .prepare(0)
        .unwrap()
        .dispatch(|_, selected| {
            assert_eq!(selected.reference(), target);
            ((), Outcome::Confirmed)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    assert!(tasks.pending().is_empty());
    assert!(!tasks.blocks_close());
    assert!(matches!(view.snapshot().unwrap().state, State::Complete(_)));
}

#[test]
fn combined_copy_and_retries_can_be_cancelled_without_losing_the_publication() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let (view, input) = published_capture(tasks);
    let target = input.single().unwrap().reference();
    let batch = tasks.capture_batch(input, Uuid::new_v4(), false).unwrap();
    let id = batch.id();
    let copy_view = tasks.subscribe(id).unwrap();
    assert!(tasks.cancel(id));
    assert!(!tasks.cancel(id));
    assert!(matches!(batch.prepare(0), Err(Error::Stale)));
    let retry = tasks.retry_delivery(tasks.pending()[0], &caps()).unwrap();
    let prepared = retry.prepare(0).unwrap();
    assert!(tasks.cancel(retry.id()));
    assert!(matches!(
        prepared.dispatch::<()>(|_, _| panic!("cancelled retry called the device")),
        Err(Error::Stale)
    ));
    let snapshot = view.snapshot().unwrap();
    let State::Complete(result) = snapshot.state else {
        panic!("cancellation removed the published capture")
    };
    assert_eq!(
        result.select(&[0]).unwrap().single().unwrap().reference(),
        target
    );
    assert_eq!(
        copy_view.snapshot().unwrap().deliveries[0].outcome,
        Outcome::Failed
    );
    let retry = tasks.retry_delivery(tasks.pending()[0], &caps()).unwrap();
    let (_, report) = retry
        .prepare(0)
        .unwrap()
        .dispatch(|_, selected| {
            assert_eq!(selected.reference(), target);
            assert!(!tasks.cancel(id));
            ((), Outcome::Confirmed)
        })
        .unwrap();
    assert!(!tasks.cancel(id));
    report.settle().unwrap();
    assert_eq!(
        copy_view.snapshot().unwrap().deliveries[0].outcome,
        Outcome::Confirmed
    );
    assert!(tasks.pending().is_empty());
    assert!(!tasks.blocks_close());
}

#[test]
fn cancellation_only_revokes_unsent_export_items_and_survives_view_release() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let pair = Selection::new(
        ["sent", "unsent"]
            .into_iter()
            .map(|text| {
                tasks
                    .temporary(text, Origin::Selection)
                    .single()
                    .unwrap()
                    .clone()
            })
            .collect(),
    )
    .unwrap();
    let Submission::Delivery(batch) = submit(tasks, pair, OperationId::Builtin(Builtin::Export))
    else {
        panic!()
    };
    let id = batch.id();
    let view = tasks.subscribe(id).unwrap();
    let second = batch.prepare(1).unwrap();
    let (_, first) = batch
        .prepare(0)
        .unwrap()
        .dispatch(|_, _| {
            assert!(tasks.cancel(id));
            ((), Outcome::Sent)
        })
        .unwrap();
    assert!(matches!(
        second.dispatch::<()>(|_, _| panic!("cancelled item called the device")),
        Err(Error::Stale)
    ));
    first.settle().unwrap();
    let snapshot = view.snapshot().unwrap();
    assert!(matches!(snapshot.state, State::Delivered));
    assert_eq!(snapshot.deliveries[0].outcome, Outcome::Sent);
    assert_eq!(snapshot.deliveries[1].outcome, Outcome::Failed);
    drop(view);
    assert!(tasks.observe(id).is_none());
    let retry = tasks.retry_delivery(tasks.pending()[0], &caps()).unwrap();
    assert!(tasks.cancel(retry.id()));
    assert!(matches!(retry.prepare(0), Err(Error::Stale)));
    let [pending] = tasks.pending()[..] else {
        panic!("cancelled retry lost its input")
    };
    tasks.abandon(pending).unwrap();
    assert!(!tasks.blocks_close());
}

#[test]
fn receipt_write_failure_repairs_accounting_only_and_unresolved_records_reopen_without_resend() {
    let root = Sandbox::new();
    let mut sent = 0;
    {
        let app = root.open(false);
        let tasks = &app.tasks;
        let saved = stored(tasks, "only 表🌍 selected");
        let selection = Selection::from(saved.single().unwrap().clone().fragment(5..12).unwrap());
        let send = |counter: &mut usize| {
            copy(tasks, selection.clone())
                .dispatch(|_, selected| {
                    assert_eq!(selected.text(), Some("表🌍"));
                    *counter += 1;
                    ((), Outcome::Confirmed)
                })
                .unwrap()
                .1
        };
        let receipt = send(&mut sent);
        assert!(root.offline(|| receipt.settle()).is_err());
        let [item] = tasks.pending()[..] else {
            panic!()
        };
        assert!(item.is_receipt());
        assert!(tasks.blocks_close());
        assert!(tasks.retry_delivery(item, &caps()).is_err());
        assert!(tasks.retry(item).unwrap().is_none());
        settle_async(tasks);
        assert!(tasks.pending().is_empty());
        assert_eq!(sent, 1);
        let lost = send(&mut sent);
        drop(lost);
        assert!(tasks.pending()[0].is_receipt());
        tasks.abandon(tasks.pending()[0]).unwrap();
        assert!(!tasks.blocks_close());
        copy(tasks, selection)
            .dispatch(|_, _| ((), Outcome::Failed))
            .unwrap()
            .1
            .settle()
            .unwrap();
    }
    for pass in 0..2 {
        let app = root.open(true);
        let tasks = &app.tasks;
        let queue = jobs::bind();
        tasks.restore_deliveries(true);
        jobs::runtime()
            .unwrap()
            .block_on(queue.try_recv().unwrap())
            .unwrap();
        jobs::shutdown();
        assert_eq!(sent, 2);
        let pending = tasks.pending();
        assert_eq!(pending.len(), 2);
        let unknown = pending.iter().find(|p| p.is_unknown()).copied().unwrap();
        assert!(tasks.retry_delivery(unknown, &caps()).is_err());
        assert!(tasks.retry(unknown).is_err());
        assert!(!tasks.blocks_close());
        let failure = pending
            .into_iter()
            .find(|p| p.retries_delivery(Delivery::Copy))
            .unwrap();
        let retry = tasks.retry_delivery(failure, &caps()).unwrap();
        let prepared = retry.prepare(0).unwrap();
        if pass == 0 {
            // Recovery has no original execution entry. Even after durable
            // preparation it must be possible to revoke the new device call.
            assert!(tasks.cancel(retry.id()));
            assert!(matches!(
                prepared.dispatch::<()>(|_, _| panic!("cancelled restored retry was sent")),
                Err(Error::Stale)
            ));
            let receipt = tasks
                .pending()
                .into_iter()
                .find(|p| p.is_receipt())
                .unwrap();
            assert!(tasks.retry(receipt).unwrap().is_none());
            settle_async(tasks);
            assert!(!tasks.blocks_close());
        } else {
            prepared
                .dispatch(|_, source| {
                    assert_eq!(source.text(), Some("表🌍"));
                    sent += 1;
                    ((), Outcome::Confirmed)
                })
                .unwrap()
                .1
                .settle()
                .unwrap();
            tasks.abandon(unknown).unwrap();
            settle_async(tasks);
            assert!(tasks.pending().is_empty());
            assert!(!tasks.blocks_close());
        }
    }
    assert_eq!(sent, 3);
    let app = root.open(true);
    assert!(
        app.store()
            .unwrap()
            .read(|db, _| db.pending_deliveries())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_delayed_acknowledgement_does_not_keep_a_completed_export_running() {
    for offline in [false, true] {
        let root = Sandbox::new();
        let app = root.open(false);
        let tasks = &app.tasks;
        let pair = Selection::new(
            ["first", "last"]
                .into_iter()
                .map(|v| stored(tasks, v).single().unwrap().clone())
                .collect(),
        )
        .unwrap();
        let Submission::Delivery(batch) =
            submit(tasks, pair, OperationId::Builtin(Builtin::Export))
        else {
            panic!()
        };
        let view = tasks.subscribe(batch.id()).unwrap();
        batch
            .prepare(0)
            .unwrap()
            .dispatch(|_, _| ((), Outcome::Failed))
            .unwrap()
            .1
            .settle()
            .unwrap();
        let failure = tasks.pending()[0];
        let last = batch
            .prepare(1)
            .unwrap()
            .dispatch(|_, _| ((), Outcome::Confirmed))
            .unwrap()
            .1;
        // Hold the acknowledgement as if the event loop resumed the later
        // device receipt first. Test both successful and failed accounting.
        let delay = || {
            tasks.abandon(failure).unwrap();
            jobs::runtime().unwrap().block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(5), tasks.incoming.recv())
                    .await
                    .unwrap()
                    .unwrap()
            })
        };
        let earlier = if offline {
            root.offline(delay)
        } else {
            delay()
        };
        last.settle().unwrap();
        assert!(matches!(view.snapshot().unwrap().state, State::Delivered));
        assert!(tasks.blocks_close());
        tasks.apply(earlier);
        assert!(!tasks.blocks_close());
        assert_eq!(tasks.pending().len(), usize::from(offline));
    }
}

#[test]
fn a_mixed_export_revalidates_durable_sources_without_journaling_private_items() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let live = app.store().unwrap();
    let saved = stored(tasks, "soon deleted");
    let original = saved.single().unwrap().clone();
    let temporary = tasks.temporary("private", Origin::Selection);
    let pair = Selection::new(vec![original.clone(), temporary.single().unwrap().clone()]).unwrap();
    let Submission::Delivery(batch) = submit(tasks, pair, OperationId::Builtin(Builtin::Export))
    else {
        panic!()
    };
    live.publish_record(false, |repo| {
        repo.remove(&[original.reference().id().to_string().to_uppercase()])
    })
    .unwrap();
    assert!(batch.prepare(0).is_err());
    batch
        .prepare(1)
        .unwrap()
        .dispatch(|_, selected| {
            assert_eq!(selected.text(), Some("private"));
            ((), Outcome::Unknown)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    let pending = tasks.pending();
    assert_eq!(pending.len(), 2);
    assert!(tasks.blocks_close());
    assert!(
        live.read(|db, _| db.pending_deliveries())
            .unwrap()
            .is_empty()
    );
    for item in pending {
        tasks.abandon(item).unwrap();
    }
    assert!(!tasks.blocks_close());
}

#[test]
fn a_frozen_file_or_video_cannot_follow_replacement_but_explicit_paths_remain_text() {
    use andthen_storage::content::{Ingest, Material, freeze_file};
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let path = root.0.join("file.txt");
    fs::write(&path, b"before").unwrap();
    let file = freeze_file(path.clone());
    let grant = access::Access::acquire(Origin::Import, access::Intent::Confirm).unwrap();
    let event = Occurrence {
        id: Uuid::new_v4(),
        reference: ContentRef::new(Uuid::new_v4(), 1).unwrap(),
        timestamp_ms: 1700000000000,
        app: None,
        url: None,
    };
    let receipt = app
        .store()
        .unwrap()
        .ingest_content(
            &Ingest::new(
                Uuid::new_v4(),
                &event,
                Material::Files(std::slice::from_ref(&file)),
                grant,
            ),
            || false,
        )
        .unwrap();
    let files = tasks
        .reader()
        .unwrap()
        .select(receipt.outputs()[0], receipt.event(), None)
        .unwrap();
    let paths = files
        .single()
        .unwrap()
        .clone()
        .represent(Representation::FilePaths)
        .unwrap();
    let video = tasks
        .content
        .accept(Selection::one(Revision::video(
            ContentRef::new(Uuid::new_v4(), 1).unwrap(),
            Origin::Recording,
            Retention::Session,
            file,
        )))
        .unwrap();
    let Submission::Delivery(copy) = submit(tasks, files, OperationId::Builtin(Builtin::Copy))
    else {
        panic!()
    };
    fs::rename(&path, root.0.join("old")).unwrap();
    fs::write(&path, b"after").unwrap();
    assert!(matches!(copy.prepare(0), Err(Error::Stale)));
    let Submission::Delivery(export) = submit(tasks, video, OperationId::Builtin(Builtin::Export))
    else {
        panic!()
    };
    assert!(matches!(export.prepare(0), Err(Error::Stale)));
    let Submission::Delivery(text) =
        submit(tasks, paths.into(), OperationId::Builtin(Builtin::Copy))
    else {
        panic!()
    };
    text.prepare(0)
        .unwrap()
        .dispatch(|_, selected| {
            assert_eq!(selected.text(), path.to_str());
            assert!(selected.files().is_none());
            ((), Outcome::Confirmed)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
}

#[test]
fn workspace_loan_limit_counts_each_borrow_and_returns_capacity_after_release() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    const MIB: usize = 1024 * 1024;
    // Repeated uses of one shared allocation are charged independently.
    let run = submit(
        tasks,
        tasks.temporary("a".repeat(MIB), Origin::Selection),
        OperationId::Native("removeEmptyLines"),
    )
    .test_job()
    .unwrap();
    let proof = run.verify().unwrap();
    let borrow = || run.content.borrow(&run.live, &proof, 0);
    let mut leases = (0..256).map(|_| borrow().unwrap()).collect::<Vec<_>>();
    assert_eq!(tasks.content.loaned_bytes(), 256 * MIB);
    let reader = tasks.reader().unwrap();
    let preview = reader
        .temporary_image(sample_png(32), None, Origin::Screenshot)
        .unwrap();
    assert!(matches!(
        reader.thumbnail(&preview),
        Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)))
    ));
    assert!(matches!(
        borrow(),
        Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)))
    ));
    drop(leases.pop().unwrap());
    assert_eq!(tasks.content.loaned_bytes(), 255 * MIB);
    let last = borrow().unwrap();
    drop(leases);
    assert_eq!(tasks.content.loaned_bytes(), MIB);
    assert_eq!(last.item().text().unwrap().len(), MIB);
    drop(last);
    assert!(reader.thumbnail(&preview).is_ok());
    assert_eq!(tasks.content.loaned_bytes(), 0);
    let id = run.id();
    assert!(tasks.cancel(id));
    assert!(matches!(
        tasks.finish(run.execute_builtin()),
        Ok(State::Cancelled)
    ));
    assert!(tasks.release(id));
    assert!(tasks.observe(id).is_none());
}

#[test]
fn retaining_an_image_keeps_recognition_exclusions_without_its_editable_source() {
    use crate::{images::publication::Render, input::archive, library::new_record_id, markup};
    use andthen_core::Rect;
    use std::io::Cursor;
    let root = Sandbox::new();
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(64, 32)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let pixels: Arc<[u8]> = png.into_inner().into();
    let seal: Arc<[u8]> = archive::encode_seal(&[Rect::new(0.25, 0.25, 0.5, 0.5)])
        .unwrap()
        .into();
    let check = |reader: &Reader, selection: &Selection| {
        let frame = reader.rendered(selection).unwrap();
        assert_eq!(frame.pixels, pixels);
        let seal = frame.markup.as_deref().unwrap();
        archive::validate_seal(seal).unwrap();
        assert_eq!(
            markup::recognition_masks(Some(seal), 64, 32).unwrap(),
            [Rect::new(16., 8., 32., 16.)]
        );
    };
    let retained = {
        let app = root.open(false);
        let tasks = &app.tasks;
        let reader = tasks.reader().unwrap();
        tasks
            .register_transform(
                Definition::ordered(
                    "retain",
                    1,
                    ("保留成图", "Retain render"),
                    &[(Role::Primary, Representation::RenderedImage)],
                    &[Kind::Image],
                    |inputs, _| {
                        let frame = inputs[0].image()?;
                        archive::validate_seal(frame.exclusions().unwrap()).unwrap();
                        Ok(vec![Product::RenderedImage(0)])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        let keep = |input| {
            let run = submit(tasks, input, OperationId::Native("retain"))
                .test_job()
                .unwrap();
            let id = run.id();
            let state = tasks.finish(run.execute_builtin()).unwrap();
            assert!(tasks.release(id));
            state
        };
        let invalid = reader.temporary_image(
            pixels.clone(),
            Some(Arc::from(&b"invalid"[..])),
            Origin::Screenshot,
        );
        assert!(matches!(invalid, Err(Error::Denied)));
        assert!(
            reader
                .temporary_image(Arc::from(&b"bad"[..]), None, Origin::Import)
                .is_err()
        );
        let temp = reader
            .temporary_image(pixels.clone(), Some(seal.clone()), Origin::Screenshot)
            .unwrap();
        {
            let held = (0..4)
                .map(|_| tasks.content.enter_handler().unwrap())
                .collect::<Vec<_>>();
            assert!(tasks.content.enter_handler().is_err());
            drop(held);
            let run = submit(tasks, temp.clone(), OperationId::Native("retain"))
                .test_job()
                .unwrap();
            let id = run.id();
            let proof = run.verify().unwrap();
            let lease = run.content.borrow(&run.live, &proof, 0).unwrap();
            let size = pixels.len() + lease.rendered().unwrap().markup.as_deref().unwrap().len();
            assert_eq!(tasks.content.loaned_bytes(), size);
            let last = run.content.borrow(&run.live, &proof, 0).unwrap();
            assert_eq!(tasks.content.loaned_bytes(), 2 * size);
            assert!(tasks.cancel(id));
            assert_eq!(lease.rendered().unwrap().pixels, pixels);
            assert!(run.verify().is_err());
            drop(lease);
            assert_eq!(tasks.content.loaned_bytes(), size);
            assert_eq!(last.rendered().unwrap().pixels, pixels);
            archive::validate_seal(last.rendered().unwrap().markup.as_deref().unwrap()).unwrap();
            drop(last);
            assert_eq!(tasks.content.loaned_bytes(), 0);
            assert!(matches!(
                tasks.finish(run.execute_builtin()),
                Ok(State::Cancelled)
            ));
            assert!(tasks.release(id));
            assert!(tasks.observe(id).is_none());
            println!(
                "H6 protected image loans {} -> {size} -> 0 bytes, no remaining execution",
                2 * size
            );
        }
        let State::Complete(items) = keep(temp) else {
            panic!("temporary render failed")
        };
        check(&reader, &items.select(&[0]).unwrap());
        let mut render = Render::import(
            new_record_id(),
            "test".into(),
            "64 × 32 px".into(),
            &pixels,
            b"thumbnail",
        );
        render.markup = Some(&seal);
        render.original = b"private original";
        let store = app.store().unwrap();
        let source = render.publish(&store).unwrap().selection();
        let reference = source.single().unwrap().reference();
        let input = reader.select(reference, None, None).unwrap();
        let State::Complete(items) = keep(input) else {
            panic!("persistent render failed")
        };
        check(&reader, &items.select(&[0]).unwrap());
        let result = items.single().unwrap().reference();
        store
            .read(|db, _| {
                assert!(db.read_revision(result)?.unwrap().original.is_none());
                assert_eq!(db.inputs(result)?, [reference]);
                Ok(())
            })
            .unwrap();
        result
    };
    let app = root.open(true);
    let reader = app.tasks.reader().unwrap();
    check(&reader, &reader.select(retained, None, None).unwrap());
}

#[test]
fn asynchronous_import_is_authorized_before_read_and_never_pastes_or_overwrites() {
    use crate::input::incoming::Imported;
    use crate::{
        input::{
            archive,
            monitor::NativeSnapshot,
            output::{ClipboardDevice, CopyIntent, Layout, NativeWrite, Write},
        },
        platform::Sequence,
        workspace::DesktopWorkspace,
    };
    use andthen_core::Rect;
    type Interruption = (u8, Box<dyn FnOnce()>);
    #[derive(Default)]
    struct Board {
        fail: Cell<bool>,
        interrupt: RefCell<Option<Interruption>>,
        on_write: RefCell<Option<Box<dyn FnOnce()>>>,
        reenter: Cell<bool>,
        generation: Cell<u64>,
        positions: RefCell<Vec<crate::input::output::Position>>,
        writes: RefCell<Vec<NativeSnapshot>>,
    }
    impl ClipboardDevice for Board {
        fn sequence(&self) -> Option<Sequence> {
            if let Some((skip, action)) = self.interrupt.take() {
                if skip == 0 {
                    action()
                } else {
                    self.interrupt.replace(Some((skip - 1, action)));
                }
            }
            let value = Some(Sequence(self.generation.get()));
            if self.reenter.replace(false) {
                CopyIntent::issue(value);
            }
            value
        }
        fn layout(&self) -> Layout {
            Layout::Mac
        }
        fn write(&self, items: &[NativeSnapshot], _: CopyIntent) -> NativeWrite {
            if self.fail.replace(false) {
                return NativeWrite::Failed;
            }
            let generation = self.generation.get() + 1;
            self.generation.set(generation);
            self.positions
                .replace(self.layout().positions(items).unwrap());
            self.writes.borrow_mut().extend_from_slice(items);
            if let Some(action) = self.on_write.take() {
                action()
            }
            NativeWrite::Written {
                generation: generation as i64,
                application: None,
                positions: self.layout().positions(items).unwrap(),
            }
        }
    }
    let root = Sandbox::new();
    let board = Board::default();
    let workspace =
        DesktopWorkspace::isolated(Live::open(&root.0.join("inbox"), false, 1 << 26).unwrap());
    let app = DesktopWorkspace::application().unwrap();
    let tasks = &app.tasks;
    let grant = app.authorize_import(Uuid::new_v4()).unwrap();
    let event = Uuid::new_v4();
    let local = CopyIntent::issue(board.sequence());
    let packet = app.begin_import(&grant, Uuid::new_v4()).unwrap();
    let cancel_packet = packet.cancellation();
    let received = packet
        .read(|| Ok(Imported::Text("receive only".into())))
        .unwrap();
    let use_later = received.selection(&app).unwrap();
    assert!(local.accepts(board.sequence()));
    assert!(matches!(received.copy(&app, &board), Err(Error::Denied)));
    assert!(board.writes.borrow().is_empty());
    cancel_packet.cancel();
    assert!(tasks.owns(&use_later));
    assert_eq!(use_later.single().unwrap().text(), Some("receive only"));
    board.reenter.set(true);
    let interrupted = app
        .begin_import(&grant, Uuid::new_v4())
        .and_then(|r| r.with_copy(&board))
        .unwrap()
        .read(|| Ok(Imported::Text("interrupted copy".into())))
        .unwrap();
    assert!(matches!(interrupted.copy(&app, &board), Err(Error::Stale)));
    assert_eq!(
        interrupted
            .selection(&app)
            .unwrap()
            .single()
            .unwrap()
            .text(),
        Some("interrupted copy")
    );
    let independent = app.authorize_import(Uuid::new_v4()).unwrap();
    let received = app
        .begin_import(&independent, Uuid::new_v4())
        .and_then(|r| r.with_copy(&board))
        .unwrap()
        .read(|| Ok(Imported::Text("still available".into())))
        .unwrap();
    independent.revoke();
    assert!(matches!(received.copy(&app, &board), Err(Error::Denied)));
    let retained = received.selection(&app).unwrap();
    assert_eq!(retained.single().unwrap().text(), Some("still available"));
    assert!(tasks.owns(&retained));
    assert_eq!(retained.retention(), Retention::Session);
    assert!(board.writes.borrow().is_empty());
    let first = app
        .begin_import(&grant, event)
        .and_then(|r| r.with_copy(&board))
        .unwrap();
    assert!(matches!(
        app.begin_import(&grant, event)
            .and_then(|r| r.with_copy(&board)),
        Err(Error::Duplicate)
    ));
    let first = std::thread::spawn(move || first.read(|| Ok(Imported::Text("手机 🌳".into()))))
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(
        first.selection(&app).unwrap().retention(),
        Retention::Session
    );
    assert_eq!(
        first.selection(&app).unwrap().single().unwrap().text(),
        Some("手机 🌳")
    );
    assert!(matches!(
        first.copy(&app, &board),
        Ok(Write::Published { generation: 1, .. })
    ));
    let read_back = |generation| {
        let items = [board.writes.borrow().last().unwrap().clone()];
        app.verify_clipboard_read(generation, &board.positions.borrow(), &items)
            .unwrap();
        let [item] = items;
        tasks.reader().unwrap().preview(item).unwrap()
    };
    let text = read_back(1);
    assert!(tasks.owns(&text));
    assert!(!text.same_inputs(&first.selection(&app).unwrap()));
    assert_eq!(text.single().unwrap().text(), Some("手机 🌳"));
    assert!(matches!(
        app.begin_import(&grant, event)
            .and_then(|r| r.with_copy(&board)),
        Err(Error::Duplicate)
    ));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(64, 32)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let pixels: Arc<[u8]> = png.into_inner().into();
    let seal: Arc<[u8]> = archive::encode_seal(&[Rect::new(0.25, 0.25, 0.5, 0.5)])
        .unwrap()
        .into();
    let photo = || {
        Ok(Imported::Image {
            pixels: pixels.clone(),
            protection: Some(seal.clone()),
        })
    };
    let start = || {
        app.begin_import(&grant, Uuid::new_v4())
            .and_then(|r| r.with_copy(&board))
            .unwrap()
    };
    let denied = start().read(photo).unwrap();
    board.fail.set(true);
    assert!(matches!(denied.copy(&app, &board), Ok(Write::Failed)));
    assert!(tasks.pending().is_empty());
    let pending = start();
    let cancel = pending.cancellation();
    let denied = pending.read(photo).unwrap();
    board
        .interrupt
        .replace(Some((1, Box::new(move || cancel.cancel()))));
    assert!(matches!(denied.copy(&app, &board), Ok(Write::Failed)));
    assert!(tasks.pending().is_empty());
    assert_eq!(board.writes.borrow().len(), 1);
    assert!(tasks.owns(&denied.selection(&app).unwrap()));
    let pending = start();
    let cancel = pending.cancellation();
    assert!(
        pending
            .read(|| {
                cancel.cancel();
                photo()
            })
            .is_err()
    );
    let pending = start();
    let cancel = pending.cancellation();
    let after = pending.read(photo).unwrap();
    cancel.cancel();
    assert!(after.copy(&app, &board).is_err());
    let late = start();
    let _local = CopyIntent::issue(board.sequence());
    assert!(matches!(
        late.read(photo).unwrap().copy(&app, &board),
        Err(Error::Stale)
    ));
    let late = start();
    board.generation.set(11);
    assert!(matches!(
        late.read(photo).unwrap().copy(&app, &board),
        Err(Error::Stale)
    ));
    let received = start().read(photo).unwrap();
    let selected = received.selection(&app).unwrap();
    let rendered = tasks.reader().unwrap().rendered(&selected).unwrap();
    assert_eq!(rendered.markup.as_deref(), Some(seal.as_ref()));
    assert!(matches!(
        received.copy(&app, &board),
        Ok(Write::Published { generation: 12, .. })
    ));
    let preview = read_back(12);
    assert!(!preview.same_inputs(&selected));
    let independent = tasks.reader().unwrap().rendered(&preview).unwrap();
    assert_eq!(independent.pixels, rendered.pixels);
    assert!(independent.markup.is_none());
    let copied = preview.single().unwrap();
    let occurrence = copied.occurrence().unwrap();
    assert_eq!(occurrence.reference, copied.reference());
    assert_ne!(copied.reference(), selected.single().unwrap().reference());
    assert_ne!(copied.event(), selected.single().unwrap().event());
    assert_ne!(copied.event(), text.single().unwrap().event());
    assert!(occurrence.app.is_none() && occurrence.url.is_none());
    assert_eq!(preview.retention(), Retention::Session);
    drop(start());
    let pending = start();
    let before = start().read(photo).unwrap();
    let before_revoke = before.selection(&app).unwrap();
    grant.revoke();
    assert!(tasks.owns(&preview) && tasks.owns(&text));
    assert!(
        before
            .selection(&app)
            .unwrap()
            .same_instance(&before_revoke)
    );
    assert!(pending.read(|| panic!("revoked read")).is_err());
    assert!(before.copy(&app, &board).is_err());
    assert!(
        app.begin_import(&grant, Uuid::new_v4())
            .and_then(|r| r.with_copy(&board))
            .is_err()
    );
    let new = app.authorize_import(Uuid::new_v4()).unwrap();
    let stale = app
        .begin_import(&new, Uuid::new_v4())
        .and_then(|r| r.with_copy(&board))
        .unwrap()
        .read(photo)
        .unwrap();
    assert_eq!(
        tasks
            .reader()
            .unwrap()
            .search(&Default::default(), 10, 0)
            .unwrap()
            .total,
        0
    );
    assert!(!tasks.blocks_close());
    let writes = board.writes.borrow();
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0].text(), Some("手机 🌳"));
    assert!(
        matches!(&writes[1],NativeSnapshot::Image{data,..} if data.as_slice()==pixels.as_ref())
    );
    drop(writes);
    let fresh = read_back(12);
    let frame = fresh.single().unwrap().session_image().unwrap();
    assert_eq!(frame.pixels, pixels);
    assert!(frame.markup.is_none());
    let queue = jobs::bind();
    // The user may now opt into a separate save, independent of copying.
    let saved = app
        .begin_import(&new, Uuid::new_v4())
        .and_then(|r| r.with_copy(&board))
        .unwrap()
        .read(photo)
        .unwrap();
    assert!(matches!(
        saved.copy(&app, &board),
        Ok(Write::Published { generation: 13, .. })
    ));
    assert!(matches!(saved.copy(&app, &board), Err(Error::Duplicate)));
    let input = saved.selection(&app).unwrap();
    let choice = tasks
        .menu(&input)
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(Builtin::SaveSelected))
        .unwrap();
    let save = tasks
        .invoke(Uuid::new_v4(), &choice, HashMap::new())
        .unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let State::Complete(result) = save.snapshot().unwrap().state else {
        panic!()
    };
    let saved_image = result.select(&[0]).unwrap();
    assert_eq!(saved_image.retention(), Retention::Library);
    assert_eq!(
        tasks
            .reader()
            .unwrap()
            .rendered(&saved_image)
            .unwrap()
            .markup
            .as_deref(),
        Some(seal.as_ref())
    );
    let packet = Uuid::new_v4();
    let delayed = app
        .begin_import(&new, packet)
        .and_then(|r| r.with_copy(&board))
        .unwrap()
        .read(photo)
        .unwrap();
    let revoked = new.clone();
    let owner = app.clone();
    let last = Rc::new(Cell::new(None));
    let local = last.clone();
    board.on_write.replace(Some(Box::new(move || {
        assert!(matches!(
            owner
                .begin_import(&revoked, packet)
                .and_then(|r| r.with_copy(&Board::default())),
            Err(Error::Duplicate)
        ));
        revoked.revoke();
        local.set(Some(CopyIntent::issue(Some(Sequence(14)))));
    })));
    assert!(matches!(
        delayed.copy(&app, &board),
        Ok(Write::Published { generation: 14, .. })
    ));
    assert!(last.get().unwrap().accepts(board.sequence()));
    assert!(tasks.owns(&delayed.selection(&app).unwrap()));
    assert_eq!(board.writes.borrow().len(), 4);
    assert_eq!(
        tasks
            .reader()
            .unwrap()
            .search(&Default::default(), 10, 0)
            .unwrap()
            .total,
        1
    );
    assert!(tasks.pending().is_empty());
    jobs::shutdown();
    let fresh = app.authorize_import(Uuid::new_v4()).unwrap();
    let late_read = app
        .begin_import(&fresh, Uuid::new_v4())
        .and_then(|r| r.with_copy(&board))
        .unwrap();
    let retired = app
        .begin_import(&fresh, Uuid::new_v4())
        .and_then(|r| r.with_copy(&board))
        .unwrap()
        .read(photo)
        .unwrap();
    drop(workspace);
    assert!(late_read.read(|| panic!("read after switch")).is_err());
    assert!(retired.copy(&app, &board).is_err());
    assert!(stale.copy(&app, &board).is_err());
}

#[test]
fn pending_output_is_usable_and_retry_never_upgrades_an_existing_selection() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let queue = jobs::bind();
    let task = app
        .save_selection(tasks.temporary("定稿", Origin::Selection))
        .unwrap();
    root.offline(|| jobs::drive(queue.try_recv().unwrap()).unwrap());
    let snapshot = task.snapshot().unwrap();
    assert!(matches!(snapshot.state, State::PendingSave(_)));
    let first = snapshot.ready.unwrap().select(&[0]).unwrap();
    let view = tasks.open(std::slice::from_ref(&first)).unwrap();
    let row = view.rows().next().unwrap().0;
    let picked = tasks.pick(&[view.row(row)]).unwrap();
    let State::Complete(branch) = root.offline(|| {
        let run = submit(tasks, picked.clone(), OperationId::Native("splitLines"))
            .test_job()
            .unwrap();
        tasks.finish(run.execute_builtin()).unwrap()
    }) else {
        panic!("could not continue pending content")
    };
    assert_eq!(branch.single().unwrap().text(), Some("定稿"));
    assert_eq!(branch.single().unwrap().retention(), Retention::Session);
    // A copy before durable registration still records the authorized
    // publication position, and attaches to its future receipt.
    copy(tasks, picked.clone())
        .dispatch(|_, _| ((), Outcome::Confirmed))
        .unwrap()
        .1
        .settle()
        .unwrap();
    let retry = tasks.retry(tasks.pending()[0]).unwrap().unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let State::Complete(saved) = retry.snapshot().unwrap().state else {
        panic!("not saved")
    };
    assert_eq!(saved.single().unwrap().retention(), Retention::Library);
    assert_eq!(picked.single().unwrap().retention(), Retention::Session);
    assert_ne!(
        saved.single().unwrap().reference(),
        picked.single().unwrap().reference()
    );
    let sent = copy(tasks, picked.clone());
    sent.dispatch(|_, item| {
        assert_eq!(item.retention(), Retention::Session);
        ((), Outcome::Confirmed)
    })
    .unwrap()
    .1
    .settle()
    .unwrap();
    let reconciling = tasks
        .before_delete(&[saved.single().unwrap().reference().id()])
        .unwrap();
    root.offline(|| {
        drop(reconciling);
        assert!(tasks.blocks_close());
        assert!(!picked.valid());
    });
    let _ = tasks.blocks_close();
    assert!(picked.valid());
    let before_delete = copy(tasks, saved.select(&[0]).unwrap());
    let id = saved.single().unwrap().reference().id();
    {
        let _deletion = tasks.before_delete(&[id]).unwrap();
        drop(tasks.before_delete(&[id]).unwrap());
        assert!(!picked.valid());
    }
    assert!(picked.valid());
    {
        let _deletion = tasks.before_delete(&[id]).unwrap();
        app.store()
            .unwrap()
            .publish_record(false, |repo| repo.remove(&[id.to_string().to_uppercase()]))
            .unwrap();
    }
    assert!(!picked.valid());
    assert!(
        before_delete
            .dispatch::<()>(|_, _| panic!("deleted source reached device"))
            .is_err()
    );
    assert!(tasks.pending().is_empty());
    assert!(tasks.pick(&[view.row(row)]).is_err());
    assert_eq!(branch.single().unwrap().text(), Some("定稿"));
    assert!(!tasks.blocks_close());
    jobs::shutdown();
}

#[test]
fn one_copy_consumes_an_ordered_list_and_reopens_the_whole_failed_item() {
    let root = Sandbox::new();
    {
        let app = root.open(false);
        let tasks = &app.tasks;
        let a = stored(tasks, "甲");
        let b = stored(tasks, "乙");
        let view = tasks.open(&[a, b]).unwrap();
        let rows = view.rows().map(|(r, _)| view.row(r)).collect::<Vec<_>>();
        let selection = tasks
            .pick(&[rows[1].clone(), rows[0].clone(), rows[1].clone()])
            .unwrap();
        let batch = match submit(tasks, selection, OperationId::Builtin(Builtin::Copy)) {
            Submission::Delivery(batch) => batch,
            _ => panic!(),
        };
        assert_eq!(batch.len(), 1);
        let subscription = tasks.subscribe(batch.id()).unwrap();
        batch
            .prepare(0)
            .unwrap()
            .dispatch_many(|op, items| {
                assert_eq!(op, Delivery::Copy);
                assert_eq!(
                    items.iter().map(|s| s.text().unwrap()).collect::<Vec<_>>(),
                    ["乙", "甲", "乙"]
                );
                ((), Outcome::Failed)
            })
            .unwrap()
            .1
            .settle()
            .unwrap();
        let result = subscription.snapshot().unwrap();
        assert_eq!(result.deliveries.len(), 1);
        assert!(matches!(result.state, State::Delivered));
        let pending = app
            .store()
            .unwrap()
            .read(|db, _| db.pending_deliveries())
            .unwrap();
        assert_eq!(pending[0].materials.len(), 3);
        let materials = &pending[0].materials;
        assert_eq!(materials[0].source_position, 0);
        assert_eq!(materials[2].source_position, 2);
        let mut repeated = materials[0].clone();
        repeated.source_position = 2;
        assert_eq!(repeated, materials[2]);
    }
    let app = root.open(true);
    let tasks = &app.tasks;
    let queue = jobs::bind();
    tasks.restore_deliveries(true);
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    jobs::shutdown();
    let retry = tasks.retry_delivery(tasks.pending()[0], &caps()).unwrap();
    retry
        .prepare(0)
        .unwrap()
        .dispatch_many(|_, items| {
            assert_eq!(
                items.iter().map(|s| s.text().unwrap()).collect::<Vec<_>>(),
                ["乙", "甲", "乙"]
            );
            ((), Outcome::Confirmed)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    assert!(tasks.pending().is_empty());
}

#[test]
fn rolled_back_delete_keeps_failed_device_receipt_and_retry() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let source = stored(tasks, "正文");
    let transfer = copy(tasks, source.clone());
    let guard = tasks
        .before_delete(&[source.single().unwrap().reference().id()])
        .unwrap();
    assert!(transfer.dispatch::<()>(|_, _| panic!("suspended")).is_err());
    drop(guard);
    assert!(source.valid());
    let pending = tasks.pending();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].is_receipt());
    tasks.retry(pending[0]).unwrap();
    settle_async(tasks);
    assert!(tasks.pending()[0].retries_delivery(Delivery::Copy));
    jobs::shutdown();
}

#[test]
fn lost_batch_receipt_deleting_first_position_invalidates_every_alias_but_not_branches() {
    resolve_pending_batch(BatchResolution::DeleteInTransaction);
}

#[test]
fn library_confirmation_retires_a_lost_batch_without_reviving_the_deleted_selection() {
    resolve_pending_batch(BatchResolution::DeleteByReview);
}

#[test]
fn closing_sources_and_abandoning_an_uncommitted_batch_preserves_accepted_input() {
    resolve_pending_batch(BatchResolution::Abandon);
}

enum BatchResolution {
    DeleteInTransaction,
    DeleteByReview,
    Abandon,
}

fn resolve_pending_batch(resolution: BatchResolution) {
    use crate::workspace::DesktopWorkspace;
    use andthen_core::browse::navigation::{Mode, Section, Selection as RowSelection};
    use andthen_storage::content::{CommitFact, OutputState};
    let root = Sandbox::new();
    let live = Live::open(&root.0.join("library"), false, 4096).unwrap();
    let _workspace = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    let tasks = &app.tasks;
    let queue = jobs::bind();
    thread_local! {static INTERRUPT:Cell<Option<Box<dyn FnOnce()>>>=Cell::new(None);}
    tasks
        .register_transform(
            Definition::transform(
                "testBatch",
                1,
                ("多项", "Batch"),
                Quantity::ZeroOrMore,
                |text, cx| {
                    INTERRUPT.take().expect("unexpected recomputation")();
                    text.lines().map(|s| cx.text(s)).collect()
                },
            )
            .unwrap(),
        )
        .unwrap();
    let owner = tasks.clone();
    INTERRUPT.set(Some(Box::new(move || {
        owner.set_library_writable(false).unwrap()
    })));
    let run = submit(
        tasks,
        stored(tasks, "甲\n乙"),
        OperationId::Native("testBatch"),
    )
    .test_job()
    .unwrap();
    let id = run.id();
    let first = tasks.subscribe(id).unwrap();
    let other = tasks.subscribe(id).unwrap();
    assert!(matches!(
        tasks.finish(run.execute_builtin()).unwrap(),
        State::PendingSave(_)
    ));
    tasks.set_library_writable(true).unwrap();
    // Keep the worker's return in flight. Only Publish's frozen positions
    // are visible to a second window, even if the writer has just committed.
    let key = tasks.executions.borrow()[&id]
        .publication
        .current()
        .unwrap()
        .key;
    let temporary = other.snapshot().unwrap().ready.unwrap();
    let selection = temporary.select(&[0, 1, 0]).unwrap();
    let view = tasks.open(std::slice::from_ref(&selection)).unwrap();
    let rows = view
        .rows()
        .map(|(pos, _)| view.row(pos))
        .collect::<Vec<_>>();
    let a = tasks.pick(&rows[..1]).unwrap();
    let b = tasks.pick(&rows[1..2]).unwrap();
    let split = |input: &Selection| {
        tasks
            .menu(input)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Native("splitLines"))
            .unwrap()
    };
    let choice = split(&a);
    let start = || tasks.invoke(Uuid::new_v4(), &choice, HashMap::new());
    if matches!(resolution, BatchResolution::Abandon) {
        let [ticket] = tasks.pending()[..] else {
            panic!("expected only the parent publication")
        };
        assert_eq!(ticket.execution(), Some(id));
        let accepted = start().unwrap();
        // The queued job has not borrowed its input yet. Neither source
        // window nor the original result selection will remain open.
        drop((first, other, temporary, selection, rows, view, a, b, choice));
        assert_eq!(live.commit_fact(key).unwrap(), CommitFact::Uncommitted);
        tasks.abandon(ticket).unwrap();
        assert_eq!(live.commit_fact(key).unwrap(), CommitFact::Retired);
        assert!(tasks.pending().is_empty());
        assert!(tasks.retry(ticket).is_err());
        assert!(tasks.abandon(ticket).is_err());
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let State::Complete(output) = accepted.snapshot().unwrap().state else {
            panic!("abandoning the parent revoked an accepted downstream input")
        };
        assert_eq!(output.single().unwrap().text(), Some("甲"));
        assert_eq!(live.commit_fact(key).unwrap(), CommitFact::Retired);
        assert!(tasks.pending().is_empty());
        assert!(!tasks.blocks_close());
        jobs::shutdown();
        return;
    }
    let completed = start().unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let State::Complete(branch) = completed.snapshot().unwrap().state else {
        panic!()
    };
    let branch = branch.select(&[0]).unwrap();
    assert_eq!(live.commit_fact(key).unwrap(), CommitFact::Uncommitted);
    let mut writes = 0;
    copy(tasks, b.clone())
        .dispatch(|_, item| {
            writes += 1;
            assert_eq!(item.text(), Some("乙"));
            ((), Outcome::Confirmed)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    assert_eq!(writes, 1);
    let not_borrowed = start().unwrap();
    let mut response = tasks.retry_save(id).unwrap().execute_builtin();
    let refs = live.receipt(key).unwrap().unwrap().outputs().to_vec();
    assert_eq!(refs.len(), 2);
    assert_ne!(a.single().unwrap().reference(), refs[0]);
    let persistent = tasks.reader().unwrap().select(refs[0], None, None).unwrap();
    response.guard.receipt = None;
    drop(response);
    assert!(matches!(
        first.snapshot().unwrap().state,
        State::PendingSave(_)
    ));
    let old = tasks.pending()[0];
    if matches!(resolution, BatchResolution::DeleteByReview) {
        let library = &app.library;
        library.local_dates(|_| Default::default(), |_, _| 20261221.);
        library.visit(Section::Library, Some(refs[0].id()));
        let page = library
            .request_page(live.clone(), Mode::Refresh, false)
            .unwrap()
            .unwrap();
        assert!(
            library
                .accept_page(page.recv_blocking().unwrap())
                .unwrap()
                .accepted
        );
        library.set_selection(RowSelection::single(Some(refs[0].id())));
        assert_eq!(library.chosen_ids(), Some(vec![refs[0].id().into_bytes()]));
        let sheet = app.present_removal(None);
        assert!(a.valid() && persistent.valid());
        assert!(matches!(
            app.confirm_removal(&sheet),
            crate::removal::Applied::Changed(_)
        ));
        assert!(library.chosen_ids().is_none());
    } else {
        let _deleting = tasks.before_delete(&[refs[0].id()]).unwrap();
        assert!(!a.valid() && !persistent.valid());
        assert!(b.valid() && branch.valid());
        live.publish_record(false, |repo| {
            repo.remove(&[refs[0].id().to_string().to_uppercase()])
        })
        .unwrap();
    }
    assert!(matches!(
        other.snapshot().unwrap().state,
        State::CommittedUnavailable(_)
    ));
    assert_eq!(other.reread(), Err(Error::Deleted));
    assert!(matches!(
        tasks.open_results(&temporary),
        Err(Error::Deleted)
    ));
    assert!(temporary.select(&[0]).is_err());
    assert!(tasks.pick(&rows[2..]).is_err());
    assert!(!persistent.valid() && !a.valid() && !selection.valid());
    assert!(start().is_err());
    assert!(tasks.pending().is_empty() && tasks.retry(old).is_err() && tasks.abandon(old).is_err());
    assert_eq!(live.commit_fact(key).unwrap(), CommitFact::Committed);
    assert_eq!(live.output_state(key, 0).unwrap(), OutputState::Deleted);
    assert_eq!(
        live.output_state(key, 1).unwrap(),
        OutputState::Available(refs[1])
    );
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert!(matches!(
        not_borrowed.snapshot().unwrap().state,
        State::Failed(_)
    ));
    tasks.reconcile().unwrap();
    tasks.reconcile().unwrap();
    assert_eq!(writes, 1);
    for (input, expected) in [(branch, "甲"), (b, "乙")] {
        let run = tasks
            .invoke(Uuid::new_v4(), &split(&input), HashMap::new())
            .unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let State::Complete(output) = run.snapshot().unwrap().state else {
            panic!()
        };
        assert_eq!(output.single().unwrap().text(), Some(expected));
    }
    assert!(!tasks.blocks_close());
    jobs::shutdown();
}

#[test]
fn paste_records_the_board_and_external_send_independently() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let caps = Capabilities {
        paste_target: true,
        ..caps()
    };
    let input = stored(tasks, "一次");
    for (written, insert, paused) in [
        (Outcome::Failed, None, false),
        (Outcome::Unknown, None, false),
        (Outcome::Confirmed, Some(Outcome::Sent), false),
        (Outcome::Confirmed, Some(Outcome::Failed), false),
        (Outcome::Confirmed, Some(Outcome::Unknown), false),
        (Outcome::Confirmed, Some(Outcome::Sent), true),
    ] {
        let intent = Uuid::new_v4();
        let choice = tasks
            .available(&input, &caps)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::Paste))
            .unwrap();
        let batch = tasks
            .begin_delivery(intent, &choice, input.clone(), &caps)
            .unwrap();
        if paused {
            batch.no_trace();
        }
        let watch = tasks.subscribe(batch.id()).unwrap();
        let report = batch
            .prepare(0)
            .unwrap()
            .paste(|| written, || insert.expect("unexpected send"))
            .unwrap();
        report.settle().unwrap();
        let receipt = watch.snapshot().unwrap().deliveries[0];
        assert_eq!(receipt.outcome, insert.unwrap_or(written));
        assert_eq!(receipt.clipboard_confirmed, written == Outcome::Confirmed);
        let steps = app
            .store()
            .unwrap()
            .read(|db, _| db.delivery_steps(intent, 0, receipt.attempt))
            .unwrap();
        let mut expected = vec![Some(written)];
        if insert.is_some() {
            expected.push(insert);
        }
        if paused {
            expected.clear();
        }
        assert_eq!(steps, expected);
    }
}

#[test]
fn paste_repairs_only_the_original_steps_and_reopens_without_a_second_device_permit() {
    let caps = Capabilities {
        paste_target: true,
        ..caps()
    };
    for (reserved, sent) in [
        (false, None),
        (true, None),
        (true, Some(Outcome::Sent)),
        (true, Some(Outcome::Unknown)),
    ] {
        let root = Sandbox::new();
        let intent = Uuid::new_v4();
        let mut writes = 0;
        let mut inserts = 0;
        let expected = sent.unwrap_or(Outcome::Failed);
        {
            let app = root.open(false);
            let tasks = &app.tasks;
            let live = app.store().unwrap();
            let input = stored(tasks, "synthetic paste");
            let choice = tasks
                .available(&input, &caps)
                .into_iter()
                .find(|c| c.offer.id == OperationId::Builtin(Builtin::Paste))
                .unwrap();
            let batch = tasks.begin_delivery(intent, &choice, input, &caps).unwrap();
            let watch = tasks.subscribe(batch.id()).unwrap();
            let transfer = batch.prepare(0).unwrap();
            let paste = || {
                transfer.paste(
                    || {
                        writes += 1;
                        if reserved && sent.is_none() {
                            // Commit the reservation but withhold its permit. A
                            // repeated request for the same attempt must fail.
                            live.begin_insertion(intent, 0, 1).unwrap();
                        }
                        Outcome::Confirmed
                    },
                    || {
                        inserts += 1;
                        sent.expect("unconfirmed reservation admitted an insertion")
                    },
                )
            };
            let report = if reserved {
                paste()
            } else {
                root.offline(paste)
            }
            .unwrap();
            assert!(root.offline(|| report.settle()).is_err());
            let receipt = watch.snapshot().unwrap().deliveries[0];
            assert!(receipt.clipboard_confirmed && receipt.pending_record);
            assert_eq!(receipt.outcome, expected);
            assert_eq!(
                live.read(|db, _| db.delivery_steps(intent, 0, 1)).unwrap(),
                if reserved {
                    vec![Some(Outcome::Confirmed), None]
                } else {
                    vec![None]
                }
            );
            let [repair] = tasks.pending()[..] else {
                panic!()
            };
            assert!(repair.is_receipt() && tasks.blocks_close());
            if sent.is_none() {
                assert!(repair.label(false).contains("复制成功，未发送粘贴"));
            }
            assert!(tasks.retry_delivery(repair, &caps).is_err());
            assert!(tasks.retry(repair).unwrap().is_none());
            settle_async(tasks);
            assert!(tasks.retry(repair).is_err());
            let repaired = watch.snapshot().unwrap().deliveries[0];
            assert_eq!(
                repaired,
                delivery::Receipt {
                    pending_record: false,
                    ..receipt
                }
            );
            assert!(!tasks.blocks_close());
        }
        let app = root.open(true);
        let tasks = &app.tasks;
        let queue = jobs::bind();
        tasks.restore_deliveries(true);
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        jobs::shutdown();
        assert_eq!(
            app.store()
                .unwrap()
                .read(|db, _| db.delivery_steps(intent, 0, 1))
                .unwrap(),
            [Some(Outcome::Confirmed), Some(expected)]
        );
        if expected == Outcome::Sent {
            assert!(tasks.pending().is_empty());
        } else {
            let [item] = tasks.pending()[..] else {
                panic!()
            };
            assert!(item.label(false).contains("复制成功"));
            assert_eq!(item.is_unknown(), expected == Outcome::Unknown);
            assert!(!item.can_retry());
            assert!(tasks.retry_delivery(item, &caps).is_err());
            assert!(tasks.retry(item).is_err());
            tasks.abandon(item).unwrap();
            settle_async(tasks);
            assert!(tasks.pending().is_empty());
        }
        assert_eq!((writes, inserts), (1, usize::from(sent.is_some())));
    }
}

#[test]
fn direct_intake_reconciles_one_commit_before_reopening_the_exact_protected_source() {
    use crate::content::sources::imports::FAIL_NEXT_READ;
    let root = Sandbox::new();
    let pixels = sample_png(64);
    let seal: Arc<[u8]> =
        crate::input::archive::encode_seal(&[andthen_core::Rect::new(0.1, 0.25, 0.4, 0.5)])
            .unwrap()
            .into();
    let (reference, event) = {
        let app = root.open(false);
        let reader = app.tasks.reader().unwrap();
        let begin = |intent| reader.begin(Origin::Import, intent).unwrap();
        let image = |intent| {
            begin(intent).image_from(
                pixels.clone(),
                Some(seal.clone()),
                Some("Synthetic".into()),
                Some("https://example.test/fixture".into()),
                1234,
            )
        };
        let private = image(access::Intent::Preview).unwrap();
        assert_eq!(private.retention(), Retention::Session);
        assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 0);
        FAIL_NEXT_READ.set(true);
        let Err(Error::CommittedUnavailable(receipt)) = image(access::Intent::Confirm) else {
            panic!("a failed read must not restart the import")
        };
        assert!(!app.tasks.blocks_close());
        assert!(app.tasks.pending().is_empty());
        let original = reader.reread(&receipt).unwrap();
        let selected = original.single().unwrap();
        let chosen = selected.occurrence().unwrap();
        assert_eq!(chosen.app.as_deref(), Some("Synthetic"));
        assert_eq!(chosen.url.as_deref(), Some("https://example.test/fixture"));
        assert_ne!(private.single().unwrap().event(), Some(chosen.id));
        assert_eq!(
            reader.reread(&receipt).unwrap().single().unwrap().event(),
            Some(chosen.id)
        );
        assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 1);
        let other = Sandbox::new();
        assert!(matches!(
            other.open(false).tasks.reader().unwrap().reread(&receipt),
            Err(Error::Retired)
        ));
        (selected.reference(), chosen.id)
    };
    let app = root.open(true);
    let reader = app.tasks.reader().unwrap();
    let input = reader.select(reference, None, None).unwrap();
    assert_eq!(input.single().unwrap().event(), Some(event));
    let frame = reader.rendered(&input).unwrap();
    assert_eq!(frame.pixels, pixels);
    // The source mask spans x = 6.4..32.0. The protected composite rounds outward.
    let aligned = crate::input::archive::encode_seal(&[andthen_core::Rect::new(
        6. / 64.,
        0.25,
        26. / 64.,
        0.5,
    )])
    .unwrap();
    assert_eq!(frame.markup.as_deref(), Some(aligned.as_slice()));
    let source = reader
        .begin(Origin::Import, access::Intent::Confirm)
        .unwrap();
    let result = root.offline(|| source.text("pending text", None, None, 4567));
    assert!(matches!(result, Err(Error::ImportPending(_))));
    let [item] = app.tasks.pending()[..] else {
        panic!()
    };
    assert!(app.tasks.blocks_close());
    let queue = jobs::bind();
    app.tasks.retry(item).unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert!(app.tasks.retry(item).is_err());
    assert!(app.tasks.pending().is_empty());
    assert!(!app.tasks.blocks_close());
    assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 2);
    jobs::shutdown();
}

#[test]
fn mixed_pending_owners_block_exit_retry_independently_and_reject_old_tickets() {
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let reader = tasks.reader().unwrap();
    let queue = jobs::bind();
    let input = reader
        .begin(Origin::Import, access::Intent::Confirm)
        .unwrap();
    let save = app
        .save_selection(tasks.temporary("first", Origin::Selection))
        .unwrap();
    root.offline(|| {
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        assert!(matches!(
            input.text("second", None, None, 7890),
            Err(Error::ImportPending(_))
        ));
    });
    drop(save);
    let tickets = tasks.pending();
    assert_eq!(tickets.len(), 2);
    let note = *tickets.iter().find(|p| p.execution().is_some()).unwrap();
    let intake = *tickets.iter().find(|p| p.execution().is_none()).unwrap();
    let other = Sandbox::new();
    let unrelated = other.open(false);
    for item in tickets {
        assert!(unrelated.tasks.retry(item).is_err());
        assert!(unrelated.tasks.abandon(item).is_err());
    }
    let vote = tasks.close_vote().unwrap();
    assert!(tasks.blocks_close());
    assert!(tasks.retry(note).is_err());
    drop(vote);
    let replay = tasks.retry(note).unwrap().unwrap();
    drop(replay);
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert!(tasks.retry(note).is_err());
    assert_eq!(tasks.pending(), vec![intake]);
    assert!(tasks.blocks_close());
    assert!(tasks.retry(intake).unwrap().is_none());
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert!(!tasks.blocks_close());
    assert!(tasks.pending().is_empty());
    assert!(tasks.retry(intake).is_err());
    assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 2);
    jobs::shutdown();
}

#[test]
fn accepted_import_survives_disconnect_but_old_write_epoch_cannot_retry() {
    use crate::input::incoming::Imported;
    let root = Sandbox::new();
    let app = root.open(false);
    let tasks = &app.tasks;
    let source = Uuid::new_v4();
    let grant = app.authorize_import(source).unwrap();
    let text = || Ok(Imported::Text("Alpine".to_owned()));
    let message = app
        .begin_import(&grant, Uuid::new_v4())
        .unwrap()
        .read(text)
        .unwrap();
    let input = message.selection(&app).unwrap();
    let action = OperationId::Native("splitLines");
    let ready = |id| {
        tasks
            .available(&input, &caps())
            .iter()
            .any(|c| c.offer.id == id && c.offer.status == Status::Ready)
    };
    let copy = OperationId::Builtin(Builtin::Copy);
    assert!(ready(copy) && ready(action));
    let event = Uuid::new_v4();
    let pending = app.begin_persistent_import(&grant, event).unwrap();
    assert!(matches!(
        root.offline(|| pending.read(text)),
        Err(Error::ImportPending(_))
    ));
    assert!(matches!(
        app.begin_import(&grant, event),
        Err(Error::Duplicate)
    ));
    let [ticket] = tasks.pending()[..] else {
        panic!()
    };
    let processing = submit(tasks, input.clone(), action).test_job().unwrap();
    grant.revoke();
    assert!(app.begin_persistent_import(&grant, Uuid::new_v4()).is_err());
    assert!(ready(copy) && ready(action) && ready(OperationId::Builtin(Builtin::SaveNote)));
    let State::Complete(result) = tasks.finish(processing.execute_builtin()).unwrap() else {
        panic!("disconnect invalidated an accepted item")
    };
    assert_eq!(result.single().unwrap().text(), Some("Alpine"));
    assert_eq!(result.single().unwrap().retention(), Retention::Session);
    let new_grant = app.authorize_import(source).unwrap();
    assert!(tasks.owns(&input));
    tasks.set_library_writable(false).unwrap();
    tasks.set_library_writable(true).unwrap();
    let queue = jobs::bind();
    tasks.retry(ticket).unwrap();
    let _ = jobs::drive(queue.try_recv().unwrap());
    let [new_ticket] = tasks.pending()[..] else {
        panic!()
    };
    assert_ne!(new_ticket, ticket);
    assert!(tasks.retry(ticket).is_err());
    tasks.abandon(new_ticket).unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    jobs::shutdown();
    assert!(tasks.pending().is_empty());
    let reader = tasks.reader().unwrap();
    assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 0);
    let event = Uuid::new_v4();
    let source = app
        .begin_persistent_import(&new_grant, event)
        .unwrap()
        .read_at(Some("Source".into()), None, 12, text)
        .unwrap()
        .selection(&app)
        .unwrap();
    assert_eq!(source.single().unwrap().event(), Some(event));
    assert_eq!(source.retention(), Retention::Library);
    assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 1);
}

mod mixed;
mod recognition;

#[test]
fn committed_import_can_be_reread_after_disconnect_only_in_its_original_workspace() {
    use crate::{content::sources::imports::FAIL_NEXT_READ, input::incoming::Imported};
    let root = Sandbox::new();
    let app = root.open(false);
    let reader = app.tasks.reader().unwrap();
    let grant = app.authorize_import(Uuid::new_v4()).unwrap();
    let event = Uuid::new_v4();
    let ticket = app.begin_persistent_import(&grant, event).unwrap();
    let cancel = ticket.cancellation();
    FAIL_NEXT_READ.set(true);
    let Err(Error::CommittedUnavailable(receipt)) =
        ticket.read(|| Ok(Imported::Text("frozen".into())))
    else {
        panic!()
    };
    let direct = app
        .begin_persistent_import(&grant, Uuid::new_v4())
        .unwrap()
        .read(|| Ok(Imported::Text("direct".into())))
        .unwrap();
    grant.revoke();
    cancel.cancel();
    assert!(receipt.can_reread());
    let reread = reader.reread(&receipt).unwrap();
    for input in [direct.selection(&app).unwrap(), reread.clone()] {
        assert!(app.tasks.owns(&input));
        assert_eq!(input.retention(), Retention::Library);
    }
    assert_eq!(reread.single().unwrap().event(), Some(event));
    assert_eq!(reread.single().unwrap().text(), Some("frozen"));
    let other = Sandbox::new();
    let other_app = other.open(false);
    assert!(other_app.tasks.reader().unwrap().reread(&receipt).is_err());
    assert!(!other_app.tasks.owns(&reread));
    assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 2);
    assert!(app.tasks.pending().is_empty());
}
