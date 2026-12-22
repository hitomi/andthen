use super::*;
use andthen_application::{
    capture::scene::{
        self,
        freeze::{Freeze, Mode},
    },
    local::{Library, Session},
    preferences::Profile,
    startup::Catalog,
    workspace::{CAPTURE_BUDGET, Prepare},
};
use andthen_core::input::shortcuts::workspace::{Command, Exit, lifecycle::Service};
use std::{cell::RefCell, fs, time::Duration};

#[test]
fn missing_icon_restores_the_library_and_warns_on_install_and_restart() {
    let mut restores = 0;
    let mut issues = Vec::new();
    for active in [false, true, false] {
        tray_registered(active, || restores += 1, |issue| issues.push(issue));
        if active {
            assert_eq!((restores, issues.len()), (1, 1));
        }
    }
    assert_eq!((restores, issues.len()), (2, 2));
    assert!(!issues[0].is_empty());
    assert_eq!(issues[0], issues[1]);
}

#[test]
fn unavailable_queue_and_invalid_display_do_not_authorize_a_capture() {
    let pressed = Instant::now();
    let trigger = |screen| Trigger {
        generation: 42,
        key: None,
        pressed,
        screen,
    };
    let (tx, rx) = async_channel::unbounded();
    drop(rx);
    let mut failures = Vec::new();
    for sender in [None, Some(&tx)] {
        trigger(Some(1)).submit(sender, |issue| failures.push(issue));
    }
    assert_eq!(failures.len(), 2);
    assert!(failures.iter().all(|issue| !issue.is_empty()));
    assert!(trigger(None).display(pressed).is_err());
    let last = pressed + CAPTURE_BUDGET;
    assert_eq!(trigger(Some(1)).display(last), Ok(1));
    assert!(
        trigger(Some(1))
            .display(last + Duration::from_nanos(1))
            .is_err()
    );
}

#[test]
fn zero_windows_capture_cancel_retry_and_exit_vote_share_one_workspace() {
    thread_local! {
        static SERVICES: RefCell<Vec<Service>> = const { RefCell::new(Vec::new()) };
    }
    let root = std::env::temp_dir().join(format!("AndThen-resident-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let settings = root.join("settings");
    fs::create_dir(&settings).unwrap();
    let profile = Profile::open(&settings);
    let catalog = Catalog {
        library: Library::open(&root.join("library")).unwrap(),
        settings,
        trial: true,
    };
    assert_eq!(close_window(false, || false), Close::Stay);
    let mut session = Session::attach(catalog, profile).unwrap();
    assert!(session.bind_desktop(
        true,
        |op, _| {
            SERVICES.with_borrow_mut(|steps| steps.push(op));
            false
        },
        |op| op == Exit::Confirm as i32 || op == Exit::FlushPins as i32,
    ));
    DesktopWorkspace::start_services();
    let generation = DesktopWorkspace::generation().unwrap();
    assert!(DesktopWorkspace::history_paused());
    assert_eq!(close_window(false, || true), Close::Stay);
    assert_eq!(close_window(true, || false), Close::Stay);

    // No GPUI handle is supplied. Replace the physical display with its id,
    // but ask the current application to begin each real freeze.
    struct Camera<'a>(&'a Trigger<u32>, RefCell<Option<Freeze>>);
    impl ActivationPort for Camera<'_> {
        fn input(&self, action: &str, _: Option<Shortcut>) -> Option<bool> {
            assert_eq!(action, "closeInput");
            Some(true)
        }
        fn prepare(&self, op: Prepare) -> bool {
            op == Prepare::Capturing && scene::capturing()
        }
        fn execute(&self, op: Command) -> bool {
            match op {
                Command::CheckScreen => true,
                Command::Capture => {
                    assert_eq!(self.0.display(self.0.pressed), Ok(3));
                    let scene = DesktopWorkspace::application().unwrap().editors.desktop();
                    let job = Freeze::begin(scene, Mode::Select, None, false, vec![]).unwrap();
                    assert!(self.1.replace(Some(job)).is_none());
                    true
                }
                _ => panic!("unexpected activation {op:?}"),
            }
        }
    }
    let (tx, rx) = async_channel::unbounded();
    let issue = |id, key| {
        Trigger {
            generation: id,
            key,
            screen: Some(3),
            pressed: Instant::now(),
        }
        .submit(Some(&tx), |_| panic!("live queue rejected activation"));
        let event = rx.try_recv().unwrap();
        let camera = Camera(&event, RefCell::default());
        let result = event.activate(&camera, |token, sequence| {
            assert_eq!((token, sequence), (77, Ok(Sequence(9))));
            Some((
                "截图".into(),
                Shortcut {
                    code: 65,
                    modifiers: 7,
                },
            ))
        });
        assert!(result.is_none());
        assert!(rx.is_empty());
        camera.1.take()
    };
    let scene = session.application().editors.desktop();
    let first = issue(generation, None).unwrap();
    assert!(first.pending());
    assert!(scene.retire());
    let key = Some((77, Ok(Sequence(9))));
    assert!(issue(0, key).is_none());
    let retry = issue(generation, key).unwrap();
    assert!(!first.pending());
    assert!(retry.pending());
    assert!(scene.retire());
    drop((first, retry, scene));

    let lease = session.application().library.begin_transfer();
    assert!(!DesktopWorkspace::should_terminate());
    assert_eq!(close_window(false, || false), Close::Denied);
    assert_eq!(DesktopWorkspace::generation(), Some(generation));
    DesktopWorkspace::start_services();
    let count = |step| SERVICES.with_borrow(|steps| steps.iter().filter(|&&op| op == step).count());
    assert_eq!(count(Service::BindKeys), 1);
    assert_eq!(count(Service::StartClipboard), 1);
    assert_eq!(count(Service::ReleaseKeys), 0);
    assert_eq!(count(Service::StopClipboard), 0);
    drop(lease);
    assert_eq!(close_window(false, || false), Close::Quit);
    drop(session);
    assert!(DesktopWorkspace::generation().is_none());
    assert_eq!(count(Service::ReleaseKeys), 1);
    assert_eq!(count(Service::StopClipboard), 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(error) = fs::remove_dir_all(&root) {
        assert!(
            Instant::now() < deadline,
            "temporary library cleanup: {error}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}
