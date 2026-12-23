use super::*;
use crate::{
    content::Permission, input::incoming::Imported, operations::Devices,
    workspace::DesktopWorkspace,
};

#[test]
fn rendered_pixels_require_process_at_dispatch_for_both_readers() {
    thread_local! {
        static CALLS: Cell<usize> = const { Cell::new(0) };
    }
    let root = Sandbox::new();
    let _workspace =
        DesktopWorkspace::isolated(Live::open(&root.0.join("inbox"), false, 1 << 26).unwrap());
    let app = DesktopWorkspace::application().unwrap();
    let tasks = &app.tasks;
    tasks.connect(Devices {
        video: None,
        clipboard_layout: crate::input::output::Layout::Mac,
        recognize: |pixels, _, done| {
            assert!(!pixels.is_empty());
            CALLS.set(CALLS.get() + 1);
            done(Ok("text".into()));
            Box::new(|| {})
        },
        codes: Some(|pixels, _, done| {
            assert!(!pixels.is_empty());
            CALLS.set(CALLS.get() + 1);
            done(Ok(vec!["code".into()]));
            Box::new(|| {})
        }),
        copy_intent: || panic!("unexpected copy"),
        write: |_, _, _| panic!("unexpected write"),
    });
    let queue = jobs::bind();
    for op in [Builtin::RecognizeText, Builtin::ReadQr] {
        for revoked in [Permission::Process, Permission::Model] {
            let grant = app.authorize_import(Uuid::new_v4()).unwrap();
            let input = app
                .begin_import(&grant, Uuid::new_v4())
                .unwrap()
                .read(|| {
                    Ok(Imported::Image {
                        pixels: sample_png(1024),
                        protection: None,
                    })
                })
                .unwrap()
                .selection(&app)
                .unwrap();
            let choice = tasks
                .menu(&input)
                .into_iter()
                .find(|c| c.offer.id == OperationId::Builtin(op))
                .unwrap();
            let watch = tasks
                .invoke(Uuid::new_v4(), &choice, HashMap::new())
                .unwrap();
            crate::images::recognition::AFTER_RENDER.set(Some(Box::new(move || {
                assert_eq!(CALLS.get(), 0);
                grant.revoke_use(revoked);
            })));
            while let Ok(job) = queue.try_recv() {
                jobs::drive(job).unwrap();
            }
            let allowed = revoked != Permission::Process;
            assert!(!input.allows(revoked));
            assert_eq!(CALLS.take(), usize::from(allowed), "{op:?} {revoked:?}");
            assert_eq!(watch.snapshot().unwrap().ready.is_some(), allowed);
        }
    }
    jobs::shutdown();
}
