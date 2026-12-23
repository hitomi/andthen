use super::*;
use crate::{ai::presenter, operations::OperationId, workspace::tasks::State};
use std::cell::RefCell;

thread_local! {
    static QUEUE: RefCell<Option<presenter::Request>> = const { RefCell::new(None) };
}

pub(super) fn accept(request: presenter::Request) -> bool {
    QUEUE.replace(Some(request)).is_none()
}

pub(super) fn prepare(key: u64, port: &Arc<Port>) -> (presenter::Mount, Runner) {
    let request = QUEUE.take().unwrap();
    let scene = directory::launch(
        key,
        &request.ticket.to_string(),
        false,
        request.template,
        request.arguments,
        request.offer,
    )
    .unwrap();
    let runner = Runner::attach(&scene.id, false, scene.tip, port.clone()).unwrap();
    (request.mount, runner)
}

#[test]
fn direct_template_opens_once_and_saves_only_the_selected_answer_fragment() {
    use crate::{
        ai::{chat, session::Origin},
        editor::menu::Projection,
        workspace::jobs,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(address, |_, inbox, port| {
        let app = DesktopWorkspace::application().unwrap();
        let _editor = app.editor();
        Projection::refresh_local();
        let (script, template) = Projection::text(None).selected("0:2").unwrap();
        assert!(!script);
        let input = app
            .tasks
            .temporary("剪贴板原文", crate::content::Origin::Selection);
        let queue = jobs::bind();
        presenter::install(Some(presenter::Present {
            open: accept,
            dismiss: || {},
        }));
        let open = |intent, accepted| {
            assert!(
                app.open_shortcut(
                    input.clone(),
                    Origin::Clipboard,
                    template.clone(),
                    intent,
                    move || accepted
                )
                .unwrap()
            );
        };
        open(Uuid::new_v4(), false);
        let (mount, mut cancelled) = prepare(23, &port);
        assert!(!mount.presented(23, cancelled.view().frame.epoch));
        assert!(cancelled.close());
        directory::abandon(23);
        assert_eq!(port.calls.load(Ordering::SeqCst), 0);

        let intent = Uuid::new_v4();
        open(intent, true);
        let (mount, mut runner) = prepare(24, &port);
        assert!(mount.presented(24, runner.view().frame.epoch));
        assert!(runner.start(|| panic!()));
        assert!(!runner.start(|| panic!()));
        drain(&mut runner, &inbox);
        let frame = runner.view().frame;
        let turn = &frame.turns[0];
        assert_eq!(Uuid::parse_str(&turn.id).unwrap(), intent);
        assert!(turn.prompt.contains("日语"));
        let selection =
            chat::selection(frame.epoch, &frame.id, &turn.id, &turn.answer, Some(0..3)).unwrap();
        assert_eq!(selection.single().unwrap().text(), Some("你"));
        assert_eq!(selection.retention(), crate::content::Retention::Library);
        let save = || chat::save_note(&frame.id, &turn.id, selection.clone());
        let first = save().unwrap();
        assert!(matches!(
            save(),
            Err(crate::workspace::tasks::Error::Duplicate)
        ));
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let stored = jobs::runtime().unwrap().block_on(first.receipt()).unwrap();
        assert_eq!(
            jobs::runtime()
                .unwrap()
                .block_on(save().unwrap().receipt())
                .unwrap(),
            stored
        );
        let note = app
            .tasks
            .reader()
            .unwrap()
            .select(stored, None, None)
            .unwrap();
        assert_eq!(note.single().unwrap().text(), Some("你"));
        assert!(note.single().unwrap().writable_note());
        assert!(runner.close());
        directory::abandon(24);
        presenter::install(None);
        jobs::shutdown();
    });
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].to_string().contains("剪贴板原文"));
}

#[test]
fn a_queued_template_retains_the_admission_until_its_own_live_first_frame() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(address, |_, inbox, port| {
        let app = DesktopWorkspace::application().unwrap();
        let _editor = app.editor();
        let input = app
            .tasks
            .temporary("首帧测试", crate::content::Origin::Selection);
        let template = andthen_core::actions::library::builtin_prompts()[0].id;
        let choice = app
            .tasks
            .menu(&input)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Template(template))
            .unwrap();
        let submit = || {
            app.tasks.invoke(
                Uuid::new_v4(),
                &choice,
                [("language".to_owned(), "日语".to_owned())].into(),
            )
        };
        presenter::install(None);
        assert!(submit().is_err());
        presenter::install(Some(presenter::Present {
            open: accept,
            dismiss: || {},
        }));
        let lost = submit().unwrap();
        let discarded = QUEUE.take().unwrap();
        let ticket = discarded.ticket;
        assert!(matches!(lost.snapshot().unwrap().state, State::Running));
        drop(discarded);
        assert!(app.conversations.take_images(ticket).is_none());
        assert!(matches!(lost.snapshot().unwrap().state, State::Failed(_)));

        for key in 2..=6 {
            let action = submit().unwrap();
            let (mount, mut runner) = prepare(key, &port);
            let frame = runner.view().frame;
            assert!(matches!(action.snapshot().unwrap().state, State::Running));
            assert!(!runner.view().busy);
            match key {
                2 => drop(mount),
                3 => assert!(!mount.presented(key + 100, frame.epoch)),
                4 => assert!(!mount.presented(key, frame.epoch + 1)),
                5 => {
                    assert!(app.tasks.cancel(action.id()));
                    assert!(!mount.presented(key, frame.epoch));
                }
                _ => {
                    drop(action);
                    assert!(!mount.presented(key, frame.epoch));
                    assert!(runner.close());
                    directory::abandon(key);
                    continue;
                }
            }
            assert!(matches!(
                action.snapshot().unwrap().state,
                State::Failed(_) | State::Cancelled
            ));
            assert!(runner.close());
            directory::abandon(key);
        }
        assert_eq!(port.calls.load(Ordering::SeqCst), 0);
        assert!(app.open_ai(input.clone(), "test", None, None, true));
        let (mount, mut preview) = prepare(7, &port);
        assert!(mount.presented(7, preview.view().frame.epoch));
        assert!(!preview.start(|| panic!()));
        assert!(preview.close());
        directory::abandon(7);
        assert_eq!(port.calls.load(Ordering::SeqCst), 0);

        let action = submit().unwrap();
        let (mount, mut runner) = prepare(8, &port);
        assert!(mount.presented(8, runner.view().frame.epoch));
        assert!(matches!(action.snapshot().unwrap().state, State::HandedOff));
        assert!(runner.start(|| panic!()));
        assert!(!runner.start(|| panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(runner.view().answer, "你好！");
        assert!(runner.close());
        directory::abandon(8);

        let source = app.tasks.open(&[input]).unwrap();
        let chosen = app.tasks.pick(&source.picks()).unwrap();
        let fresh = app
            .tasks
            .menu(&chosen)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Template(template))
            .unwrap();
        let stale = app
            .tasks
            .invoke(
                Uuid::new_v4(),
                &fresh,
                [("language".to_owned(), "日语".to_owned())].into(),
            )
            .unwrap();
        let (mount, mut runner) = prepare(10, &port);
        source.invalidate();
        assert!(!mount.presented(10, runner.view().frame.epoch));
        assert!(matches!(stale.snapshot().unwrap().state, State::Failed(_)));
        assert!(runner.close());
        directory::abandon(10);

        let revoked = submit().unwrap();
        let (mount, mut runner) = prepare(9, &port);
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        assert!(!mount.presented(9, runner.view().frame.epoch));
        assert!(matches!(
            revoked.snapshot().unwrap().state,
            State::Failed(_)
        ));
        assert!(runner.close());
        directory::abandon(9);
        assert_eq!(port.calls.load(Ordering::SeqCst), 1);
        presenter::install(None);
    });
    let bodies = server.join().unwrap();
    assert!(bodies[0].to_string().contains("首帧测试"));
}

#[test]
fn note_failure_leaves_one_worker_result_available_for_a_fragment_script_and_live_ai() {
    use crate::{
        content::Origin,
        editor::{fixture as worker, pad},
        workspace::jobs,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(addr, |_, inbox, port| {
        let app = DesktopWorkspace::application().unwrap();
        let editor = app.editor();
        worker::bind(&editor);
        crate::editor::menu::Projection::refresh_local();
        pad::attach(pad::Host {
            reserve: || 450,
            english: || true,
            invalidate: None,
            present: |_| true,
            refresh: |_| {},
            close: pad::closed,
        });
        assert!(app.open_script(app.tasks.temporary("中文", Origin::Selection)));
        pad::presented(450);
        let view = || pad::presentation(450, 450).unwrap();
        let start = view();
        let first = &start.choices.iter().find(|c| c.2).unwrap().0;
        pad::dispatch(
            450,
            &start.document,
            pad::Command::Choose {
                next: first.clone(),
                output: None,
            },
            None,
        )
        .unwrap();
        worker::drive();
        let result = view();
        let full = result.output.unwrap();
        assert_eq!(full, "5Lit5paH");
        let send = |command| pad::dispatch(450, &result.document, command, None);
        app.tasks.content.fail_notes.store(true, Ordering::Release);
        send(pad::Command::Note(result.revision.clone())).unwrap();
        worker::drive();
        assert!(view().unsaved);
        let [pending] = app.tasks.pending()[..] else {
            panic!()
        };
        assert!(pad::output_selection(450, &result.document, &result.revision, None).is_some());
        assert!(matches!(
            send(pad::Command::Expand(Default::default())),
            Some((_, pad::Effect::Expand))
        ));
        let fragment =
            pad::output_selection(450, &result.document, &result.revision, Some((&full, 0..4)))
                .unwrap();
        assert_eq!(fragment.single().unwrap().text(), Some("5Lit"));
        presenter::install(Some(presenter::Present {
            open: accept,
            dismiss: || {},
        }));
        let template = andthen_core::actions::library::builtin_prompts()[0].id;
        let choice = app
            .tasks
            .menu(&fragment)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Template(template))
            .unwrap();
        let action = app
            .tasks
            .invoke(
                Uuid::new_v4(),
                &choice,
                [("language".to_owned(), "日语".to_owned())].into(),
            )
            .unwrap();
        let (mount, mut runner) = prepare(110, &port);
        assert!(mount.presented(110, runner.view().frame.epoch));
        assert!(matches!(action.snapshot().unwrap().state, State::HandedOff));
        assert!(runner.start(|| panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(runner.view().answer, "你好！");
        assert!(runner.close());
        directory::abandon(110);
        presenter::install(None);
        assert!(view().unsaved);
        send(pad::Command::Choose {
            next: first.clone(),
            output: Some(result.revision.clone()),
        })
        .unwrap();
        worker::drive();
        let next = view();
        assert_ne!(next.revision, result.revision);
        assert!(next.output.is_some(), "{}", next.issue);
        assert!(!next.unsaved);
        assert_eq!(app.tasks.pending(), [pending]);
        app.tasks.content.fail_notes.store(false, Ordering::Release);
        let _resumed = app.tasks.retry(pending).unwrap();
        worker::drive();
        assert_eq!(view().output, next.output);
        assert!(!view().note_saved);
        assert!(app.tasks.pending().is_empty());
        assert!(app.tasks.retry(pending).is_err());
        pad::closed(450);
        jobs::shutdown();
    });
    let bodies = server.join().unwrap();
    assert_eq!(bodies.len(), 1);
    let body = bodies[0].to_string();
    assert!(body.contains("5Lit") && !body.contains("5paH") && !body.contains("中文"));
}
