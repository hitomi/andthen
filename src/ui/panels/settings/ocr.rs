use super::*;
use andthen_next::ocr::{Backend, PaddleModel};

pub(super) enum Download {
    Idle,
    Loading {
        model: PaddleModel,
        percent: u8,
        _task: Task<()>,
    },
    Failed(PaddleModel),
}

fn label(backend: &Backend) -> String {
    match backend {
        Backend::System => t!("settings.ocr.system"),
        Backend::Paddle(PaddleModel::Tiny) => t!("settings.ocr.tiny"),
        Backend::Paddle(PaddleModel::Small) => t!("settings.ocr.small"),
        Backend::Paddle(PaddleModel::Medium) => t!("settings.ocr.medium"),
    }
    .into_owned()
}

impl Settings {
    pub(super) fn ocr_section(&self, cx: &Context<Self>) -> form::Section {
        let title = t!("settings.ocr.engine").into_owned();
        let settings = cx.weak_entity();
        let menu = dropdown(
            "ocr-engine",
            title.clone(),
            cx.global::<Preferences>().ocr,
            [
                Backend::System,
                Backend::Paddle(PaddleModel::Tiny),
                Backend::Paddle(PaddleModel::Small),
                Backend::Paddle(PaddleModel::Medium),
            ],
            label,
            move |backend, cx| {
                let _ = settings.update(cx, |this, cx| this.select_ocr(backend, cx));
            },
        );
        let note = match self.ocr {
            Download::Idle => t!("settings.ocr.hint"),
            Download::Loading { model, percent, .. } => t!(
                "settings.ocr.downloading",
                model = label(&Backend::Paddle(model)),
                percent = percent
            ),
            Download::Failed(model) => t!(
                "settings.ocr.failed",
                model = label(&Backend::Paddle(model))
            ),
        };
        let mut row = setting(title, Some(note.into_owned()), menu, cx);
        if let Download::Loading { percent, .. } = self.ocr {
            row = row.with_progress("ocr-download", percent.into(), cx);
        }
        section("ocr", t!("settings.ocr.title").into_owned(), [row], cx)
    }

    fn select_ocr(&mut self, backend: Backend, cx: &mut Context<Self>) {
        // Replacing the task drops its receiver and cancels the previous download.
        self.ocr = Download::Idle;
        cx.notify();
        let Backend::Paddle(model @ (PaddleModel::Small | PaddleModel::Medium)) = backend else {
            Preferences::update(cx, |p| p.ocr = backend);
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let (send, updates) = async_channel::bounded(1);
            let download = cx.background_spawn(async move {
                model.prepare(|percent| send.force_send(percent).is_ok())
            });
            while let Ok(value) = updates.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Download::Loading { percent, .. } = &mut this.ocr {
                        *percent = value;
                        cx.notify();
                    }
                });
            }
            let result = download.await;
            let _ = this.update(cx, |this, cx| {
                this.ocr = match result {
                    Ok(()) => {
                        Preferences::update(cx, |p| p.ocr = backend);
                        Download::Idle
                    }
                    Err(_) => Download::Failed(model),
                };
                cx.notify();
            });
        });
        self.ocr = Download::Loading {
            model,
            percent: 0,
            _task: task,
        };
    }
}
