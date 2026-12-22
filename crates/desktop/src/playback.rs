//! A single selection owns the library decoder on either desktop. No picker,
//! preview or file inspection may retarget an operation after the row changes.
use crate::library::{PlayerSnapshot, label};
#[cfg(target_os = "macos")]
use crate::platform::macos::library::player as device;
#[cfg(windows)]
use crate::platform::windows::video::library as device;
use andthen_application::{
    pages::Library,
    recording::media::playback::{Access, Action, File, Head, Job, Lease, Player, Sample},
    workspace::DesktopWorkspace,
};
pub(crate) use device::frame;
use gpui::AsyncApp;
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
use uuid::Uuid;

struct Session {
    player: RefCell<Player>,
    output: device::Output,
}
thread_local! { static ACTIVE: RefCell<Option<Rc<Session>>> = const {RefCell::new(None)}; }

pub(crate) fn close() {
    if let Some(owner) = ACTIVE.take() {
        // Outstanding work may retain the session. Release sound and the
        // native layer now, not when a file dialog eventually returns.
        owner.output.stop();
    }
}
fn active() -> Option<Rc<Session>> {
    let owner = ACTIVE.with_borrow(Clone::clone)?;
    if owner.player.borrow().target.current() {
        Some(owner)
    } else {
        close();
        None
    }
}
fn warn(message: &str, cx: &mut AsyncApp) {
    cx.update(|cx| crate::feedback::show(message.to_owned(), cx))
}
pub(crate) fn unavailable() -> &'static str {
    label(
        "播放中断，请检查视频文件及所在磁盘。",
        "Playback interrupted. Check the movie and its drive.",
    )
}

pub(crate) async fn review_video(
    job: Job,
    cx: &mut AsyncApp,
) -> andthen_application::recording::media::playback::Result<File> {
    device::review(job, cx).await?.ticket.file()
}

async fn pin_file(file: File, head: Head, cx: &mut AsyncApp) -> bool {
    if let Some(mounted) = file.pin(head)
        && mounted.recv().await == Ok(true)
    {
        return true;
    }
    warn(
        label(
            "无法贴出视频，请重新选择。",
            "Could not pin the video. Select it again.",
        ),
        cx,
    );
    false
}

impl Session {
    fn current(&self) -> bool {
        ACTIVE.with_borrow(|a| a.as_ref().is_some_and(|s| std::ptr::eq(&**s, self)))
            && self.player.borrow().target.current()
    }
    fn snapshot(&self) -> PlayerSnapshot {
        // Each AVFoundation notification already carried this exact frame.
        // User commands can still request the current playback clock.
        let sample = self.output.snapshot();
        let state = self.player.borrow();
        PlayerSnapshot {
            id: state
                .target
                .id()
                .as_hyphenated()
                .to_string()
                .to_ascii_uppercase(),
            busy: state.busy,
            visible: true,
            issue: state
                .issue()
                .unwrap_or_else(|| {
                    if sample.interrupted {
                        unavailable()
                    } else {
                        ""
                    }
                })
                .into(),
            playing: sample.playing,
            muted: sample.muted,
            looping: sample.looping,
            seconds: sample.seconds,
            duration: sample.duration,
            ..Default::default()
        }
    }
    fn change(&self, cx: &mut AsyncApp) {
        if self.current() {
            let view = self.snapshot();
            cx.update(|cx| crate::library::video_update(view, cx));
        }
    }
    fn failed(&self, issue: &'static str) {
        self.output.stop();
        self.player.borrow_mut().fail(issue);
    }
    fn loaded(self: &Rc<Self>, source: device::Bound, autoplay: bool, cx: &mut AsyncApp) {
        let pending = match self.player.borrow_mut().loaded(Ok(source.file.clone())) {
            Ok((_, pending)) => pending,
            Err(_) => return,
        };
        let owner = Rc::downgrade(self);
        let opened = self.output.open(source, autoplay, cx, move |sample, cx| {
            let Some(session) = owner.upgrade().filter(|s| s.current()) else {
                return;
            };
            if let Err(reason) = sample {
                session.failed(reason);
            }
            session.change(cx);
        });
        if let Err(reason) = opened {
            self.failed(reason)
        } else if pending {
            self.perform("player.pin", "", cx)
        }
    }
    fn perform(self: &Rc<Self>, op: &str, value: &str, cx: &mut AsyncApp) {
        let sample = self.output.sample();
        let action = self
            .player
            .borrow_mut()
            .command(op, value, sample, crate::english());
        match action {
            Action::None => {}
            Action::Close => close(),
            Action::Load(autoplay) => {
                let target = self.player.borrow().target.clone();
                open(target, autoplay, cx);
            }
            Action::Unavailable => {
                warn(self.player.borrow().issue().unwrap_or_else(unavailable), cx)
            }
            Action::Relink => {
                let owner = self.clone();
                cx.spawn(async move |cx| {
                    let result = owner.relink(cx).await;
                    if !owner.current() {
                        return;
                    }
                    owner.player.borrow_mut().busy = false;
                    if let Err(reason) = result {
                        warn(reason, cx)
                    }
                    owner.change(cx)
                })
                .detach()
            }
            Action::Access(destination, job) => {
                let owner = self.clone();
                cx.spawn(async move |cx| {
                    let result = device::review(job, cx).await.and_then(|v| v.ticket.file());
                    if !owner.current() {
                        return;
                    }
                    match result {
                        Err(reason) => owner.failed(reason),
                        Ok(file) if destination == Access::Pin => {
                            let sample = owner.output.sample();
                            if sample.interrupted {
                                warn(unavailable(), cx)
                            } else if pin_file(file, head(sample), cx).await && owner.current() {
                                owner.output.control(Action::Pause);
                            }
                        }
                        Ok(file) => device::deliver(destination, file, cx),
                    }
                    owner.player.borrow_mut().busy = false;
                    owner.change(cx)
                })
                .detach()
            }
            other => self.output.control(other),
        }
    }
    async fn relink(
        &self,
        cx: &mut AsyncApp,
    ) -> andthen_application::recording::media::playback::Result<()> {
        let Some(location) = device::pick(true, cx).await? else {
            return Ok(());
        };
        if !self.current() {
            return Ok(());
        }
        let target = self.player.borrow().target.clone();
        let mut review =
            device::review(Job::relink(target, location.path, crate::english()), cx).await?;
        while self.current() {
            let Some(ticket) = review.ticket.commit().await? else {
                if self.current() {
                    close();
                }
                break;
            };
            review.ticket = ticket;
            cx.background_executor()
                .timer(Duration::from_millis(35))
                .await;
        }
        Ok(())
    }
}

fn head(s: Sample) -> Head {
    Head {
        seconds: s.seconds,
        muted: s.muted,
        looping: s.looping,
    }
}

fn open(target: Arc<Lease>, autoplay: bool, cx: &AsyncApp) -> Rc<Session> {
    close();
    let session = Rc::new(Session {
        player: RefCell::new(Player::new(target.clone())),
        output: Default::default(),
    });
    ACTIVE.replace(Some(session.clone()));
    let owner = Rc::downgrade(&session);
    cx.spawn(async move |cx| {
        if !autoplay {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            if !owner.upgrade().is_some_and(|s| s.current()) {
                return;
            }
        }
        let result = device::bind(Job::preview(target, crate::english()), cx).await;
        let Some(s) = owner.upgrade().filter(|s| s.current()) else {
            return;
        };
        match result {
            Ok(source) => s.loaded(source, autoplay, cx),
            Err(reason) => s.failed(reason),
        }
        s.change(cx)
    })
    .detach();
    session
}
pub(crate) fn sample(library: &Library, data: &mut PlayerSnapshot, cx: &mut AsyncApp) {
    let session = active().or_else(|| {
        if !library.playback_in_list() {
            return None;
        }
        let card = library.active_card().filter(|c| c.video)?;
        Some(open(Lease::acquire(Uuid::from_bytes(card.key))?, false, cx))
    });
    if let Some(session) = session {
        *data = session.snapshot();
    }
}
#[cfg(target_os = "macos")]
pub(crate) fn changed(cx: &mut AsyncApp) {
    if let Some(owner) = active() {
        owner.change(cx);
    }
}
#[cfg(windows)]
pub(crate) fn plane() -> Option<gpui::Entity<crate::platform::windows::video::Plane>> {
    ACTIVE.with_borrow(|a| a.as_ref()?.output.plane())
}

pub(crate) fn perform(op: &str, id: Uuid, value: &str, cx: &mut AsyncApp) {
    if let Some(session) = active().filter(|s| s.player.borrow().target.id() == id) {
        session.perform(op, value, cx)
    } else if op == "player.play"
        && let Some(target) = Lease::acquire(id).filter(|t| t.current())
    {
        open(target, true, cx);
    } else if matches!(op, "player.pin" | "player.finder") {
        let Some(target) = Lease::acquire(id) else {
            return;
        };
        let pin = op == "player.pin";
        let job = if pin {
            Job::preview(target.clone(), crate::english())
        } else {
            Job::reveal(target.clone(), crate::english())
        };
        cx.spawn(async move |cx| {
            let result = device::review(job, cx).await.and_then(|v| v.ticket.file());
            if !target.on_page() {
                return;
            }
            match result {
                Ok(file) if pin => {
                    pin_file(file, Head::default(), cx).await;
                }
                Ok(file) => device::deliver(Access::Reveal, file, cx),
                Err(reason) => warn(reason, cx),
            }
        })
        .detach()
    }
}

pub(crate) fn choose(cx: &mut AsyncApp) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let owner = Rc::downgrade(&app);
    let current =
        move || DesktopWorkspace::application().is_some_and(|a| owner.ptr_eq(&Rc::downgrade(&a)));
    cx.spawn(async move |cx| {
        let location = device::pick(false, cx).await;
        if !current() {
            return;
        }
        let picked = match location {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(reason) => return warn(reason, cx),
        };
        let result = device::review(Job::external(picked.path, crate::english()), cx)
            .await
            .and_then(|v| v.ticket.file());
        if !current() {
            return;
        }
        match result {
            Ok(file) => {
                pin_file(file, Head::default(), cx).await;
            }
            Err(reason) => warn(reason, cx),
        }
    })
    .detach();
}

pub(crate) fn pin_video(path: String, cx: &mut AsyncApp) {
    let Some(store) = DesktopWorkspace::store() else {
        return;
    };
    cx.spawn(async move |cx| {
        let checked = device::review(Job::external(path, crate::english()), cx)
            .await
            .and_then(|r| r.ticket.file());
        if !DesktopWorkspace::store().is_some_and(|current| Arc::ptr_eq(&current, &store)) {
            return;
        }
        match checked {
            Ok(file) => {
                pin_file(file, Head::default(), cx).await;
            }
            Err(reason) => warn(reason, cx),
        }
    })
    .detach();
}
