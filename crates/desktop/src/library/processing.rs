//! The library owns only the source lease and the lifetime of its view.
use super::*;
use crate::operations::{Closed, Host, Panel};
use andthen_application::{
    pages::delivery::ActiveSource, workspace::DesktopWorkspace, workspace::tasks::Error,
};
use std::ops::Range;

pub(super) fn import_text(dropped: Option<std::path::PathBuf>, cx: &mut App) {
    receive(cx, move |cx, app| {
        let reader = app.tasks.reader();
        let files = dropped.is_none().then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(label("导入并保存 UTF-8 文本", "Import and save UTF-8 text").into()),
            })
        });
        async move {
            let reader = reader?;
            let path = match files {
                Some(files) => match files.await {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => paths.remove(0),
                    Ok(Ok(None)) => return Ok(None),
                    _ => return Err(Error::UnreadableFile),
                },
                None => dropped.ok_or(Error::UnreadableFile)?,
            };
            Ok(Some(move || reader.import_confirmed_text_file(path)))
        }
    });
}

/// Acquire a source on its owning window, then read it off the UI thread.
/// Only this boundary owns the picker, refresh, and handoff to the panel.
pub(super) fn receive<F, Read>(
    cx: &mut App,
    prepare: impl FnOnce(&mut App, std::rc::Rc<andthen_application::workspace::Application>) -> F,
) where
    F: Future<Output = Result<Option<Read>, Error>> + 'static,
    Read: FnOnce() -> Result<andthen_application::content::Selection, Error> + Send + 'static,
{
    use andthen_application::content::Retention;
    let Some(binding) = routes::Binding::active() else {
        return;
    };
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let Some(picker) = app.library.reserve_import_picker() else {
        return;
    };
    let prepared = prepare(cx, app.clone());
    cx.spawn(async move |cx| {
        let result = match prepared.await {
            _ if !binding.current() => return,
            Ok(None) => return,
            Err(e) => Err(e),
            Ok(Some(read)) => cx.background_executor().spawn(async move { read() }).await,
        };
        drop(picker);
        if !binding.attached() {
            return;
        }
        let stored = result.as_ref().is_ok_and(|input| {
            input
                .items()
                .iter()
                .any(|item| item.retention() == Retention::Library)
        }) || matches!(result, Err(Error::CommittedUnavailable(_)));
        if stored || matches!(result, Err(Error::ImportPending(_) | Error::Deleted)) {
            cx.update(super::refresh);
        }
        if !binding.current() {
            return;
        }
        match result {
            input @ (Ok(_) | Err(Error::CommittedUnavailable(_))) => {
                let unread = input.is_err();
                let displayed = cx.update(|cx| {
                    crate::shell::with_library(cx, |library, window, cx| {
                        if library.processing.is_some() {
                            return false;
                        }
                        let panel = cx.new(|cx| {
                            let mut panel = Panel::new(app.tasks.clone(), window, cx, Host::Dialog);
                            panel.open(
                                Ok(move || input),
                                move || binding.current(),
                                None,
                                window,
                                cx,
                            );
                            panel
                        });
                        library.present_processing(panel, window, cx);
                        true
                    })
                    .unwrap_or(false)
                });
                if !displayed && !stored {
                    routes::notice(
                        label(
                            "请先关闭正在处理的内容，再接收新内容。",
                            "Close the current action before receiving new content.",
                        ),
                        false,
                        cx,
                    );
                } else if !displayed {
                    routes::notice(
                        label(
                            "已保存到资料库，当前处理内容未改变。",
                            "Saved to the library. The current input is unchanged.",
                        ),
                        true,
                        cx,
                    );
                } else if stored && !unread {
                    routes::notice(label("已保存到资料库。", "Saved to the library."), true, cx);
                }
            }
            Err(error) => routes::notice(error.message(crate::english()), false, cx),
        }
    })
    .detach();
}

impl Library {
    pub(super) fn process_button(&self, source: ActiveSource, cx: &mut Context<Self>) -> Button {
        tool(
            "process-selection",
            IconName::Workflow,
            label("处理所选内容", "Process selection"),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_processing(Some(source.clone()), window, cx);
        }))
    }

    pub(super) fn pending_button(&self, cx: &mut Context<Self>) -> Button {
        let pending =
            DesktopWorkspace::application().is_some_and(|app| !app.tasks.pending().is_empty());
        tool(
            "pending-operations",
            IconName::Layers,
            label("待处理任务", "Pending actions"),
        )
        .when(pending, |button| {
            button.bg(cx.theme().primary.opacity(0.16))
        })
        .on_click(cx.listener(|this, _, window, cx| this.open_processing(None, window, cx)))
    }

    pub(super) fn reading_visible(&self) -> bool {
        self.data.section == "clipboard"
            && self.data.detail.as_ref().is_some_and(|detail| {
                !detail.text.is_empty()
                    && !self.images.contains_key(&detail.id)
                    && detail.ocr.is_empty()
                    && detail.tags.is_empty()
                    && detail.comment.is_empty()
            })
    }

    fn text_range(&self, cx: &App) -> Result<Option<Range<usize>>, Error> {
        let editor = match self.data.section.as_str() {
            "notes" => {
                if let Some(view) = &self.note_preview {
                    let view = view.read(cx);
                    let range = view.selected_source_range();
                    if range.is_none() && !view.selected_text().is_empty() {
                        return Err(Error::Invalid);
                    }
                    return Ok(range);
                }
                &self.note
            }
            "clipboard" if self.reading_visible() => &self.reading,
            _ => return Ok(None),
        };
        let state = editor.read(cx);
        let ranges = state.selections();
        let [(range, _)] = ranges.as_slice() else {
            return Err(Error::Invalid);
        };
        if state.is_composing() {
            return Err(Error::Stale);
        }
        let detail = self.data.detail.as_ref().ok_or(Error::Stale)?;
        if detail.id != self.data.focus || state.value() != detail.text {
            return Err(Error::Stale);
        }
        Ok((!range.is_empty()).then(|| range.clone()))
    }

    pub(super) fn open_processing(
        &mut self,
        source: Option<ActiveSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.process_with(source, None, window, cx)
    }

    pub(super) fn process_with(
        &mut self,
        source: Option<ActiveSource>,
        shortcut: Option<crate::operations::Shortcut>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = DesktopWorkspace::application() else {
            return;
        };
        if self.processing.is_some() {
            return;
        }
        // Moving focus can end a marked text session or collapse a selection.
        // Read its exact UTF-8 range while the original editor still owns it.
        let input = source.map(|source| {
            if source.hit().is_some() {
                let read = source.selection_job(None, None);
                return (source, read);
            }
            // Gallery rows only carry an id placeholder. Only compare a
            // baseline when the detail pane actually displays a body.
            let displayed = match self.data.section.as_str() {
                "notes" | "clipboard" => self
                    .data
                    .detail
                    .as_ref()
                    .map(|detail| (detail.version, detail.text.clone().into())),
                _ => None,
            };
            let read = self
                .text_range(cx)
                .and_then(|range| source.selection_job(range, displayed));
            (source, read)
        });
        let panel = cx.new(|cx| {
            let mut panel = Panel::new(app.tasks.clone(), window, cx, Host::Dialog);
            if let Some((source, read)) = input {
                panel.open(read, move || source.is_selected(), shortcut, window, cx);
            }
            panel
        });
        self.present_processing(panel, window, cx);
    }

    fn present_processing(
        &mut self,
        panel: Entity<Panel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(&panel, window, |this, _, _: &Closed, window, cx| {
            this.processing = None;
            window.focus(&this.browsing, cx);
            cx.notify();
        })
        .detach();
        self.processing = Some(panel);
        cx.notify();
    }
}

#[cfg(feature = "operation-probe")]
impl Library {
    pub(crate) fn note_editor(&self) -> Entity<TextareaState> {
        self.note.clone()
    }
    pub(crate) fn operation_panel<'a>(&self, cx: &'a App) -> Option<&'a Panel> {
        Some(self.processing.as_ref()?.read(cx))
    }
}
