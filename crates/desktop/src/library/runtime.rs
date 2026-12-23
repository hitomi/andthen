//! A single desktop session owns the active catalog on either OS. Each
//! switch borrows that session exclusively, without holding a RefCell borrow
//! across I/O or a re-entrant native dialog.
use super::{calendar_day, label, notes};
use crate::shell;
use andthen_application::{
    local::Session, notes::DesktopNoteEvent, preferences::Profile, startup::Catalog,
    workspace::DesktopWorkspace,
};
use andthen_core::input::shortcuts::workspace::lifecycle::Service;
use gpui::AsyncApp;
use std::{cell::RefCell, rc::Rc};

pub(crate) struct Hooks {
    pub service: fn(Service, bool) -> bool,
    pub exit: fn(i32) -> bool,
    pub credentials: fn(),
    pub recording: fn(),
    pub note: fn(u64, DesktopNoteEvent),
    pub dates: fn(f64) -> (String, String),
    pub movie: fn(&str) -> bool,
    pub switched: fn(),
    pub reload: fn(&mut AsyncApp),
}
impl Hooks {
    fn bind(&self) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        app.tasks.connect(andthen_application::operations::Devices {
            video: Some(crate::playback::frame),
            clipboard_layout: if cfg!(windows) {
                andthen_application::input::output::Layout::Windows
            } else {
                andthen_application::input::output::Layout::Mac
            },
            codes: Some(|pixels, seal, done| {
                crate::platform::read_codes(
                    pixels,
                    seal,
                    0,
                    Box::new(move |result| {
                        done(result.map(|found| {
                            found
                                .codes
                                .into_iter()
                                .map(|(text, _)| text.into())
                                .collect()
                        }))
                    }),
                )
            }),
            recognize: crate::platform::read_material,
            copy_intent: crate::platform::copy_intent,
            write: crate::platform::write_materials,
        });
        app.tasks.install_player(crate::playback::handoff);
        app.tasks
            .install_editor(andthen_application::content::media::EditorPort {
                measure: crate::capture::paint::measure,
                open: crate::capture::host::open_admitted,
            });
        (self.credentials)();
        app.library
            .media_dates(self.dates, calendar_day, self.movie);
        app.recorder.observe(self.recording);
        notes::bind(self.note)
    }
}
#[derive(Clone)]
pub(crate) struct Connection(Rc<Owner>);
struct Owner {
    session: RefCell<Option<Session>>,
    hooks: Hooks,
}
pub(crate) struct Checkout<'a> {
    owner: &'a Owner,
    session: Option<Session>,
}
impl Checkout<'_> {
    pub(crate) fn session(&mut self) -> &mut Session {
        self.session.as_mut().expect("session checked out")
    }
}
impl Drop for Checkout<'_> {
    fn drop(&mut self) {
        self.owner.session.replace(self.session.take());
    }
}
impl Connection {
    // The operation probe already bound its trial workspace and synthetic
    // devices. Never start a second session or rebind native services.
    #[cfg(all(feature = "operation-probe", target_os = "macos"))]
    pub(crate) fn trial(session: Session) -> Self {
        assert!(DesktopWorkspace::is_trial());
        assert!(std::ptr::eq(
            DesktopWorkspace::application().unwrap().as_ref(),
            session.application()
        ));
        Self(Rc::new(Owner {
            session: RefCell::new(Some(session)),
            hooks: Hooks {
                service: |_, _| unreachable!(),
                exit: |_| unreachable!(),
                credentials: || unreachable!(),
                recording: || unreachable!(),
                note: |_, _| unreachable!(),
                dates: |_| unreachable!(),
                movie: |_| unreachable!(),
                switched: || unreachable!(),
                reload: |_| unreachable!(),
            },
        }))
    }

    pub(crate) fn open(catalog: Catalog, profile: Profile, hooks: Hooks) -> Option<Self> {
        let mut session = Session::attach(catalog, profile).ok()?;
        if !session.bind_desktop(crate::english(), hooks.service, hooks.exit) || !hooks.bind() {
            return None;
        }
        Some(Self(Rc::new(Owner {
            session: RefCell::new(Some(session)),
            hooks,
        })))
    }
    pub(crate) fn checkout(&self) -> Option<Checkout<'_>> {
        Some(Checkout {
            owner: &self.0,
            session: Some(self.0.session.take()?),
        })
    }
    pub(crate) async fn switch(&self, path: &str, valid: impl Fn() -> bool, cx: &mut AsyncApp) {
        let ready = || valid() && crate::lifecycle::can_switch(cx);
        let changed = if let Some(mut checkout) = self.checkout() {
            checkout.session().switch(path, ready).await.is_ok()
        } else {
            false
        };
        if !changed {
            if valid() {
                super::routes::notice(
                    label(
                        "切换未完成，仍使用原资料库。",
                        "The original library remains active.",
                    ),
                    false,
                    cx,
                );
            }
            return;
        }
        // Publication has committed. All observers and credential providers
        // must address the new owner before the first refresh or hotkey.
        if !self.0.hooks.bind() {
            crate::platform::notify(label("笔记服务启动失败。", "Could not start notes."));
        }
        cx.update(shell::services_changed);
        DesktopWorkspace::start_services();
        (self.0.hooks.switched)();
        (self.0.hooks.reload)(cx);
    }
}
