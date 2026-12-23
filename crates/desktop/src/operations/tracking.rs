//! A subscription stays attached to its immutable projection in the back
//! stack. A later save may change the receipt but never the selected input.
use super::*;

pub(super) struct Watch {
    pub subscription: andthen_application::workspace::tasks::Subscription,
    _task: Task<()>,
}

impl Watch {
    pub(super) fn new(
        subscription: andthen_application::workspace::tasks::Subscription,
        cx: &mut Context<Panel>,
    ) -> Rc<Self> {
        let wake = subscription.wakeups();
        let id = subscription.id();
        let task = cx.spawn(async move |weak, cx| {
            while wake.recv().await.is_ok() {
                if weak.update(cx, |panel, cx| panel.advance(id, cx)).is_err() {
                    break;
                }
            }
        });
        Rc::new(Self {
            subscription,
            _task: task,
        })
    }
}

impl Panel {
    pub(super) fn watch(
        &mut self,
        subscription: andthen_application::workspace::tasks::Subscription,
        cx: &mut Context<Self>,
    ) {
        let id = subscription.id();
        self.form = None;
        self.running = Some(Watch::new(subscription, cx));
        self.changed(cx);
        self.advance(id, cx);
    }

    fn advance(&mut self, id: ExecutionId, cx: &mut Context<Self>) {
        cx.notify();
        // Only untouched result lists follow the publication receipt. A
        // selection (including one in another window) stays on its own lease.
        for page in self.back.iter_mut().chain(std::iter::once(&mut self.page)) {
            if let Page::Content(Materials {
                watch: Some(watch),
                view,
                selected: None,
            }) = page
                && watch.subscription.id() == id
                && let Ok(andthen_application::workspace::tasks::Snapshot {
                    state: State::Complete(results),
                    ..
                }) = watch.subscription.snapshot()
                && !view.rows().map(|(_, item)| item.reference()).eq(results
                    .items()
                    .iter()
                    .map(andthen_application::content::Selected::reference))
                && let Ok(stored) = self.tasks.open_results(&results)
            {
                *view = stored;
            }
        }
        let Some(watch) = self.running.as_ref().filter(|w| w.subscription.id() == id) else {
            return;
        };
        let snapshot = watch.subscription.snapshot();
        if matches!(&snapshot, Ok(frame) if frame.ready.is_none() && matches!(frame.state, State::Running))
        {
            return;
        }
        let watch = self.running.take();
        self.changed(cx);
        match snapshot {
            Ok(andthen_application::workspace::tasks::Snapshot {
                ready: Some(results),
                ..
            }) => match self.tasks.open_results(&results) {
                Ok(view) => self.push(
                    Page::Content(Materials {
                        view,
                        selected: None,
                        watch,
                    }),
                    cx,
                ),
                Err(error) => self.failed(error, cx),
            },
            Ok(frame) => match frame.state {
                State::Delivered => {
                    let outcomes = frame
                        .deliveries
                        .iter()
                        .map(|receipt| {
                            let text = match receipt.outcome {
                                andthen_application::delivery::Outcome::Confirmed => {
                                    label("已确认", "Confirmed")
                                }
                                andthen_application::delivery::Outcome::Sent => {
                                    label("已发送", "Sent")
                                }
                                andthen_application::delivery::Outcome::Failed => {
                                    label("失败", "Failed")
                                }
                                andthen_application::delivery::Outcome::Unknown => {
                                    label("结果未知", "Unknown outcome")
                                }
                            };
                            let pending = if receipt.pending_record {
                                label(" · 待记账", " · Pending receipt")
                            } else {
                                ""
                            };
                            format!("#{} {text}{pending}", receipt.index + 1)
                        })
                        .collect::<Vec<_>>();
                    self.issue = Some(outcomes.join(" · "));
                }
                State::HandedOff => {
                    self.issue = Some(label("已打开会话", "Conversation opened").into());
                    if self.source_current()
                        && let Some(done) = self.transferred.clone()
                    {
                        cx.defer(move |_| done());
                    }
                }
                State::Cancelled => self.issue = Some(label("已取消", "Cancelled").to_owned()),
                State::CommittedUnavailable(receipt) => {
                    self.failed(Error::CommittedUnavailable(receipt), cx)
                }
                State::Failed(error) | State::PendingSave(error) => self.failed(error, cx),
                _ => self.failed(Error::Missing, cx),
            },
            Err(e) => self.failed(e, cx),
        }
    }
}
