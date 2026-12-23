//! One result window per workspace. A transfer retains the source until
//! both the projected material and the new controls have painted.
use super::*;
use crate::quick::active;
use andthen_application::workspace::DesktopWorkspace;
use gpui_component::Root;
use std::cell::{Cell, RefCell};

thread_local! {
    static WINDOW: RefCell<Option<(AnyWindowHandle,WeakEntity<Panel>)>> = const { RefCell::new(None) };
    static OPENING: Cell<bool> = const { Cell::new(false) };
}

enum Source {
    External {
        current: Box<dyn Fn() -> bool>,
        accepted: Box<dyn FnOnce()>,
    },
    Panel(WeakEntity<Panel>, u64, Rc<()>),
}

pub(super) struct Request {
    owner: Rc<Tasks>,
    source: Source,
    input: Selection,
    saving: Option<ExecutionId>,
}

impl Request {
    fn current(&self, cx: &App) -> bool {
        DesktopWorkspace::application().is_some_and(|app| Rc::ptr_eq(&app.tasks, &self.owner))
            && match &self.source {
                Source::External { current, .. } => current(),
                Source::Panel(panel, revision, ticket) => panel.upgrade().is_some_and(|panel| {
                    let id = panel.entity_id();
                    let panel = panel.read(cx);
                    panel.revision == *revision
                        && panel.transferring.ptr_eq(&Rc::downgrade(ticket))
                        && !matches!(panel.host, Host::Popup { token } if !active::processing(token, id))
                        && panel.source_current()
                }),
            }
    }

    fn toolbar(&self, cx: &App) -> Option<(u64, EntityId, &Rc<()>)> {
        let Source::Panel(source, _, ticket) = &self.source else {
            return None;
        };
        let Host::Popup { token } = source.upgrade()?.read(cx).host else {
            return None;
        };
        active::processing_toolbar(token).then_some((token, source.entity_id(), ticket))
    }

    fn prepare(
        self,
        panel: &Panel,
        window: &Window,
        cx: &mut Context<Panel>,
    ) -> Result<(Materials, Self), Error> {
        if !Rc::ptr_eq(&self.owner, &panel.tasks) || !self.current(cx) {
            return Err(Error::Stale);
        }
        let mut inputs = vec![];
        if let Page::Content(Materials {
            selected: Some(selected),
            ..
        }) = &panel.page
            && matches!(self.source, Source::Panel(..))
        {
            inputs.push(selected.clone());
        }
        inputs.push(self.input.clone());
        let mut content = Materials::open(&panel.tasks, &inputs)?;
        // A save receipt belongs to one execution, never to a mixed selection.
        // Observe it independently so closing the source leaves the input intact.
        if inputs.len() == 1
            && let Some(id) = self.saving
        {
            content.watch = Some(Watch::new(panel.tasks.subscribe(id)?, cx));
        }
        if let Some((token, source, ticket)) = self.toolbar(cx)
            && !active::receiving(token, source, ticket, window)
        {
            return Err(Error::Stale);
        }
        Ok((content, self))
    }
}

impl Panel {
    fn receive(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() || self.busy() {
            let message = if self.form.is_some() {
                label(
                    "请先提交或取消结果窗口中的参数。",
                    "Submit or cancel the parameters in Results first.",
                )
            } else {
                label(
                    "结果窗口正忙，请稍后再试。",
                    "Results is busy. Try again shortly.",
                )
            };
            if self.issue.is_some() {
                crate::feedback::show(message.into(), cx);
            } else {
                self.show_issue(message.into(), cx);
            }
            return;
        }
        match request.prepare(self, window, cx) {
            Ok((content, mount)) => {
                #[cfg(target_os = "macos")]
                let handoff = mount.toolbar(cx).is_some();
                self.receiving = Some(mount);
                if matches!(self.page, Page::Reading) {
                    self.page = Page::Content(content);
                    self.changed(cx);
                } else {
                    self.push(Page::Content(content), cx);
                }
                window.focus(&self.focus, cx);
                window.activate_window();
                // GPUI queues makeKeyAndOrderFront. Activate the app after that
                // call, with the receiver already bound to this exact request.
                #[cfg(target_os = "macos")]
                if handoff {
                    let revision = self.revision;
                    cx.spawn(async move |weak, cx| {
                        if weak
                            .read_with(cx, |panel, cx| {
                                panel.revision == revision
                                    && panel.receiving.as_ref().is_some_and(|r| r.current(cx))
                            })
                            .unwrap_or(false)
                        {
                            cx.update(|cx| cx.activate(true));
                        }
                    })
                    .detach();
                }
            }
            Err(e) if matches!(self.page, Page::Reading) => {
                window.remove_window();
                crate::feedback::show(e.message(crate::english()), cx);
            }
            Err(e) => self.failed(e, cx),
        }
    }

    // Called in prepaint, then after this specific frame has been presented.
    pub(super) fn mounted(&mut self, revision: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.revision != revision {
            return;
        }
        let Some(mount) = self.receiving.take() else {
            return;
        };
        if !window.is_visible()
            || !window.is_window_active()
            || !self.focus.contains_focused(window, cx)
            || !mount.current(cx)
            || !matches!(&self.page, Page::Content(c) if c.selected.as_ref().is_some_and(Selection::valid))
        {
            if let Some(previous) = self.back.pop() {
                self.page = previous;
                self.changed(cx);
            } else {
                window.remove_window();
            }
            crate::feedback::show(
                label(
                    "结果窗口未接收内容，请重试。",
                    "Results could not receive the input. Try again.",
                )
                .into(),
                cx,
            );
            return;
        }
        match mount.source {
            Source::External { accepted, .. } => cx.defer(move |_| accepted()),
            Source::Panel(ref source, _, _) => {
                if let Some(source) = source.upgrade()
                    && let Some(done) = source.read(cx).transferred.clone()
                {
                    let target = cx.weak_entity();
                    window.defer(cx, move |window, cx| {
                        // Recheck both endpoints while the ticket is still live.
                        if let Some(target) = target.upgrade()
                            && target.read(cx).revision == revision
                            && window.is_visible()
                            && window.is_window_active()
                            && mount.current(cx)
                        {
                            done();
                        }
                    });
                }
            }
        }
        cx.notify();
    }

    pub(super) fn share(&mut self, revision: u64, row: Option<Uuid>, cx: &mut Context<Self>) {
        if self.host == Host::Results
            || self.busy()
            || self.revision != revision
            || self.transferring.upgrade().is_some()
        {
            return;
        }
        if !self.source_current() {
            return self.failed(Error::Stale, cx);
        }
        let Page::Content(content) = &self.page else {
            return;
        };
        let selection = match row {
            Some(id) => self.tasks.pick(&[content.view.row(id)]),
            None => content.selected.clone().ok_or(Error::Invalid),
        };
        let ticket = Rc::new(());
        self.transferring = Rc::downgrade(&ticket);
        let request = selection.map(|input| Request {
            source: Source::Panel(cx.weak_entity(), revision, ticket),
            owner: self.tasks.clone(),
            input,
            saving: content.watch.as_ref().and_then(|watch| {
                use andthen_application::workspace::tasks::Persistence;
                matches!(
                    watch.subscription.snapshot().ok()?.persistence,
                    Persistence::Saving | Persistence::Pending
                )
                .then(|| watch.subscription.id())
            }),
        });
        match request {
            Ok(request) => cx.defer(move |cx| open(request, cx)),
            Err(e) => self.failed(e, cx),
        }
    }
}

pub(crate) fn open_selection(
    input: Selection,
    current: impl Fn() -> bool + 'static,
    accepted: impl FnOnce() + 'static,
    cx: &mut App,
) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    open(
        Request {
            owner: app.tasks.clone(),
            source: Source::External {
                current: Box::new(current),
                accepted: Box::new(accepted),
            },
            input,
            saving: None,
        },
        cx,
    )
}

pub(super) fn current() -> Option<(AnyWindowHandle, Entity<Panel>)> {
    WINDOW.with_borrow(|slot| {
        let (handle, weak) = slot.as_ref()?;
        Some((*handle, weak.upgrade()?))
    })
}

fn open(request: Request, cx: &mut App) {
    if !request.current(cx) {
        return;
    }
    if let Some((handle, panel)) = current() {
        let _ = handle.update(cx, move |_, window, cx| {
            panel.update(cx, |panel, cx| panel.receive(request, window, cx));
        });
        return;
    }
    if OPENING.replace(true) {
        return crate::feedback::show(
            label(
                "结果窗口正在打开，请稍后再试。",
                "Results is opening. Try again shortly.",
            )
            .into(),
            cx,
        );
    }
    // Native creation normally activates the window before GPUI builds its
    // root. A toolbar transfer must bind the receiver first, even on reuse.
    let show = request.toolbar(cx).is_none();
    if show {
        cx.activate(true);
    }
    let task = cx.open_window(
        WindowOptions {
            show,
            focus: show,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(560.), px(660.)),
                cx,
            ))),
            window_min_size: Some(size(px(420.), px(340.))),
            ..WindowOptions::default()
        },
        move |window, cx| {
            crate::chrome::install(window, cx);
            let panel = cx.new(|cx| {
                let mut panel = Panel::new(request.owner.clone(), window, cx, Host::Results);
                cx.subscribe_in(&cx.entity(), window, |_, _, _: &Closed, window, _| {
                    window.remove_window()
                })
                .detach();
                panel.page = Page::Reading;
                panel.receive(request, window, cx);
                panel
            });
            WINDOW.replace(Some((window.window_handle(), panel.downgrade())));
            cx.new(|cx| Root::new(panel, window, cx))
        },
    );
    cx.spawn(async move |cx| {
        let opened = task.await;
        OPENING.set(false);
        if opened.is_err() {
            cx.update(|cx| {
                crate::feedback::show(
                    label("无法打开结果窗口", "Could not open results").into(),
                    cx,
                )
            });
        }
    })
    .detach();
}

pub(crate) fn retire(cx: &mut App) {
    if let Some((handle, _)) = WINDOW.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}
