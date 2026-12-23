//! End-to-end contracts against an isolated catalog and an actual QuickJS process.
use andthen_application::{
    content::access::*,
    content::*,
    delivery::{self, Batch},
    operations::*,
    script::Runner,
    workspace::Application,
    workspace::jobs,
    workspace::tasks::*,
};
use andthen_storage::{content::Query, live::Live};
use std::{fs, path::PathBuf, rc::Rc};
use uuid::Uuid;

struct Library(PathBuf);
impl Library {
    fn fresh() -> Self {
        let root = std::env::temp_dir().join(format!("andthen-pipeline-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn open(&self, existing: bool) -> Application {
        NEXT.with(|_| ());
        let app = Application::new(Live::open(&self.0.join("library"), existing, 4096).unwrap());
        app.tasks.configure_worker(Some(runner()));
        app
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}

fn runner() -> Runner {
    Runner::new(env!("CARGO_BIN_EXE_andthen-worker"), true)
}
fn register(pipeline: &Tasks, code: &str) -> OperationId {
    let id = Uuid::new_v4();
    pipeline
        .replace_scripts(vec![Definition::script(
            id,
            "Test".into(),
            1,
            code.into(),
            vec![],
            true,
        )])
        .unwrap();
    OperationId::Script(id)
}
// The workspace owns scheduling and execution. The test event loop can hold a
// particular command across a revocation or window close before driving it.
thread_local! {
    static NEXT: Box<dyn Fn() -> jobs::Job> = {
        let queue = jobs::bind();
        Box::new(move || queue.try_recv().unwrap())
    };
}
fn next() -> jobs::Job {
    NEXT.with(|receive| receive())
}
fn drive(run: &Subscription) -> State {
    jobs::drive(next()).unwrap();
    run.snapshot().unwrap().state
}
fn pending_save(pipeline: &Tasks, id: ExecutionId) -> Pending {
    let [item] = pipeline.pending()[..] else {
        panic!("expected one pending save")
    };
    assert_eq!(item.execution(), Some(id));
    item
}
fn retry(pipeline: &Rc<Tasks>, id: ExecutionId) -> Result<Subscription, Error> {
    pipeline
        .retry(pending_save(pipeline, id))?
        .ok_or(Error::Invalid)
}
fn invoke(pipeline: &Rc<Tasks>, input: &Selection, op: OperationId) -> Subscription {
    let choice = pipeline.action(op, input).unwrap();
    assert_eq!(choice.offer.status, Status::Ready);
    pipeline
        .invoke(Uuid::new_v4(), &choice, Default::default())
        .unwrap()
}
fn completed(state: State) -> Results {
    match state {
        State::Complete(results) => results,
        State::PendingSave(e) | State::Failed(e) => panic!("unexpected error {e:?}"),
        _ => panic!("no result"),
    }
}
fn finish(run: Subscription) -> Selection {
    completed(drive(&run)).select(&[0]).unwrap()
}
fn reference(input: &Selection) -> ContentRef {
    input.single().unwrap().reference()
}
fn text(input: &Selection) -> &str {
    input.single().unwrap().text().unwrap()
}
const NOTE: OperationId = OperationId::Builtin(Builtin::SaveNote);

#[test]
fn reopen_the_exact_result_then_branch_to_a_script_and_an_independent_note() {
    let library = Library::fresh();
    let (first, source, original) = {
        let app = library.open(false);
        let pipeline = &app.tasks;
        let input = pipeline
            .reader()
            .unwrap()
            .begin(Origin::Clipboard, Intent::Copy)
            .unwrap()
            .text(
                "  你好 🌍  ",
                Some("Test".into()),
                Some("https://example.invalid/".into()),
                1720000000000,
            )
            .unwrap();
        assert_eq!(input.retention(), Retention::Library);
        assert_eq!(
            input.single().unwrap().occurrence().unwrap().app.as_deref(),
            Some("Test")
        );
        let op = register(pipeline, "return 'intermediate-' + input.trim()");
        let result = finish(invoke(pipeline, &input, op));
        assert_eq!(text(&result), "intermediate-你好 🌍");
        (reference(&result), reference(&input), result)
    };
    let (second, note) = {
        let app = library.open(true);
        let pipeline = &app.tasks;
        assert!(pipeline.menu(&original).is_empty());
        let reader = pipeline.reader().unwrap();
        let page = reader
            .search(
                &Query {
                    text: "intermediate",
                    ..Default::default()
                },
                10,
                0,
            )
            .unwrap();
        assert_eq!(page.total, 1);
        let hit = &page.hits[0];
        assert_eq!(hit.reference(), Some(first));
        let input = reader.resolve(hit, None).unwrap();
        let op = register(pipeline, "return input + '-branch'");
        let result = finish(invoke(pipeline, &input, op));
        let note = finish(invoke(pipeline, &input, NOTE));
        assert_ne!(reference(&result), reference(&note));
        assert_eq!(text(&note), text(&original));
        assert!(note.single().unwrap().writable_note());
        assert_eq!(text(&result), "intermediate-你好 🌍-branch");
        (reference(&result), reference(&note))
    };
    let app = library.open(true);
    app.store()
        .unwrap()
        .read(|db, _| {
            assert_eq!(db.inputs(first)?, vec![source]);
            assert_eq!(db.inputs(second)?, vec![first]);
            assert_eq!(db.inputs(note)?, vec![first]);
            let children = db.outputs(first)?;
            assert_eq!(children.len(), 2);
            assert!(children.contains(&note) && children.contains(&second));
            Ok(())
        })
        .unwrap();
}

#[test]
fn two_session_scripts_only_persist_the_explicit_note() {
    let library = Library::fresh();
    let note = {
        let app = library.open(false);
        let pipeline = &app.tasks;
        let input = pipeline
            .reader()
            .unwrap()
            .begin(Origin::Selection, Intent::Observe)
            .unwrap()
            .text("private source", Some("hidden".into()), None, 1720000000000)
            .unwrap();
        let op = register(pipeline, "return input.length.toString()");
        let first = finish(invoke(pipeline, &input, op));
        let second = finish(invoke(pipeline, &first, op));
        assert_eq!(text(&second), "2");
        for selection in [&input, &first, &second] {
            assert_eq!(selection.retention(), Retention::Session)
        }
        assert_eq!(
            pipeline
                .reader()
                .unwrap()
                .search(&Query::default(), 100, 0)
                .unwrap()
                .total,
            0
        );
        reference(&finish(invoke(pipeline, &second, NOTE)))
    };
    let app = library.open(true);
    let reader = app.tasks.reader().unwrap();
    let hits = reader.search(&Query::default(), 100, 0).unwrap();
    assert_eq!(hits.total, 1);
    assert_eq!(hits.hits[0].reference(), Some(note));
    assert_eq!(text(&reader.select(note, None, None).unwrap()), "2");
    assert!(
        app.store()
            .unwrap()
            .read(|db, _| db.inputs(note))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn stale_permissions_duplicate_intent_cancel_and_observer_close() {
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let read = reader.begin(Origin::Clipboard, Intent::Copy).unwrap();
    // Restoring permission must not reauthorize an in-flight acquisition.
    pipeline.set_library_writable(false).unwrap();
    pipeline.set_library_writable(true).unwrap();
    assert!(matches!(
        read.text("late", None, None, 1),
        Err(Error::Denied)
    ));
    let op = register(pipeline, "return input");
    let input = pipeline.temporary("text", Origin::Selection);
    let choice = pipeline.action(op, &input).unwrap();
    let intent = Uuid::new_v4();
    let submit = || pipeline.invoke(intent, &choice, Default::default());
    let run = submit().unwrap();
    let id = run.id();
    assert!(matches!(submit(), Err(Error::Duplicate)));
    assert!(pipeline.cancel(id));
    assert!(matches!(pipeline.observe(id), Some(State::Running)));
    assert!(matches!(drive(&run), State::Cancelled));
    drop(run);
    assert!(pipeline.observe(id).is_none());
    register(pipeline, "return 'new'");
    assert!(matches!(submit(), Err(Error::Stale)));
    assert_eq!(reader.search(&Query::default(), 100, 0).unwrap().total, 0);
}

#[test]
fn disconnected_library_retries_publication_even_without_a_worker() {
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let op = register(pipeline, "return input + ' saved'");
    let input = pipeline
        .reader()
        .unwrap()
        .begin(Origin::Clipboard, Intent::Copy)
        .unwrap()
        .text("a", None, None, 1720000000000)
        .unwrap();
    let run = invoke(pipeline, &input, op);
    let id = run.id();
    let root = library.0.join("library");
    let away = library.0.join("detached");
    fs::rename(&root, &away).unwrap();
    let outcome = drive(&run);
    fs::rename(&away, &root).unwrap();
    assert!(matches!(outcome, State::PendingSave(_)));
    let item = pending_save(pipeline, id);
    pipeline.configure_worker(Some(Runner::new(library.0.join("missing-worker"), true)));
    let retry = pipeline.retry(item).unwrap().unwrap();
    assert!(matches!(pipeline.retry(item), Err(Error::Stale)));
    let State::Complete(output) = drive(&retry) else {
        panic!("save did not complete")
    };
    assert_eq!(text(&output.select(&[0]).unwrap()), "a saved");
    assert!(pipeline.pending().is_empty());
    drop(retry);
    drop(run);
    assert!(pipeline.observe(id).is_none());
}

#[test]
fn only_confirmed_failure_can_be_retried_and_missing_receipt_is_not_resent() {
    use delivery::Outcome;
    let library = Library::fresh();
    let intent = Uuid::new_v4();
    let caps = Capabilities {
        clipboard_write: true,
        ..Default::default()
    };
    let copy = |pipeline: &Tasks, intent, input: &Selection| -> Result<Batch, Error> {
        let choice = pipeline
            .available(input, &caps)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Builtin(Builtin::Copy))
            .unwrap();
        pipeline.begin_delivery(intent, &choice, input.clone(), &caps)
    };
    let target = {
        let app = library.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        let input = reader
            .begin(Origin::Clipboard, Intent::Copy)
            .unwrap()
            .text("payload", None, None, 1720000000000)
            .unwrap();
        let batch = copy(pipeline, intent, &input).unwrap();
        let work = batch.prepare(0).unwrap();
        assert!(matches!(batch.prepare(0), Err(Error::Duplicate)));
        let (_, report) = work
            .dispatch(|op, source| {
                assert_eq!(op, Delivery::Copy);
                assert_eq!(source.text(), Some("payload"));
                ((), Outcome::Failed)
            })
            .unwrap();
        report.settle().unwrap();
        let [retry] = pipeline.pending()[..] else {
            panic!("one failed item")
        };
        let fragment = input.single().unwrap().clone().fragment(1..3).unwrap();
        assert!(
            app.store()
                .unwrap()
                .prepare_delivery(intent, 0, 2, Delivery::Copy, &fragment)
                .is_err()
        );
        assert!(
            pipeline
                .retry_delivery(retry, &Capabilities::default())
                .is_err()
        );
        let armed = pipeline
            .retry_delivery(retry, &caps)
            .unwrap()
            .prepare(0)
            .unwrap();
        assert!(pipeline.retry_delivery(retry, &caps).is_err());
        assert!(
            app.store()
                .unwrap()
                .finish_delivery(intent, 0, 1, Outcome::Confirmed)
                .is_err()
        );
        let (_, report) = armed.dispatch(|_, _| ((), Outcome::Confirmed)).unwrap();
        report.settle().unwrap();
        assert!(pipeline.pending().is_empty());
        assert!(copy(pipeline, intent, &input).is_err());
        let transient = pipeline.temporary("memory", Origin::Selection);
        let temp_id = Uuid::new_v4();
        let temp = copy(pipeline, temp_id, &transient)
            .unwrap()
            .prepare(0)
            .unwrap();
        temp.dispatch(|_, _| ((), Outcome::Unknown))
            .unwrap()
            .1
            .settle()
            .unwrap();
        assert!(matches!(
            copy(pipeline, temp_id, &transient),
            Err(Error::Duplicate)
        ));
        assert_eq!(
            app.store()
                .unwrap()
                .read(|db, _| db.unknown_deliveries())
                .unwrap(),
            0
        );
        let interrupted = Uuid::new_v4();
        let started = copy(pipeline, interrupted, &input)
            .unwrap()
            .prepare(0)
            .unwrap();
        drop(started.dispatch(|_, _| ((), Outcome::Sent)).unwrap());
        assert!(pipeline.pending().iter().any(|item| item.is_receipt()));
        (reference(&input), interrupted)
    };
    for _ in 0..2 {
        let app = library.open(true);
        assert_eq!(
            app.store()
                .unwrap()
                .read(|db, _| db.unknown_deliveries())
                .unwrap(),
            1
        );
        let input = app
            .tasks
            .reader()
            .unwrap()
            .select(target.0, None, None)
            .unwrap();
        let batch = copy(&app.tasks, target.1, &input).unwrap();
        assert!(batch.prepare(0).is_err());
    }
}

#[test]
fn recomputation_gets_a_new_identity_and_cannot_cross_a_retired_workspace() {
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let op = register(pipeline, "return input + '!'");
    let input = pipeline.temporary("a", Origin::Selection);
    let first = invoke(pipeline, &input, op);
    let original = first.id();
    let caps = Capabilities {
        scripts: true,
        ..Default::default()
    };
    assert!(matches!(
        pipeline.rerun_dispatch(original, Uuid::new_v4(), &caps),
        Err(Error::Stale)
    ));
    let State::Complete(old) = drive(&first) else {
        panic!()
    };
    let old = old.select(&[0]).unwrap();
    let next = pipeline
        .rerun_dispatch(original, Uuid::new_v4(), &caps)
        .unwrap();
    assert_ne!(next.id(), original);
    assert_eq!(text(&old), "a!");
    let output = finish(next);
    assert_ne!(reference(&output), reference(&old));
    assert_eq!(text(&output), text(&old));
    let reader = pipeline.reader().unwrap();
    let pending = reader.begin(Origin::Clipboard, Intent::Copy).unwrap();
    drop(first);
    drop(app);
    assert!(matches!(
        pending.text("late", None, None, 2),
        Err(Error::Retired)
    ));
    assert!(matches!(
        reader.search(&Query::default(), 1, 0),
        Err(Error::Retired)
    ));
}

#[path = "pipeline/composition.rs"]
mod composition;

#[path = "pipeline/reedit.rs"]
mod reedit;
