//! Hydrate the visible cards, preview and timeline directly from their
//! immutable Rust frame. Use the local OS for time formatting and RTF.
use super::*;
use andthen_application::input::ClipboardFrame;

pub(super) fn thumbnail(ticket: Option<u64>) -> Option<Arc<Image>> {
    let frame = ClipboardFrame::get(ticket?)?;
    let bytes = frame.thumbnail.as_deref()?;
    if bytes.is_empty() {
        return None;
    }
    let kind = if bytes.starts_with(&[0xff, 0xd8]) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    };
    Some(Arc::new(Image::from_bytes(kind, bytes.to_vec())))
}

fn compact(text: &str) -> String {
    let trimmed: String = text
        .chars()
        .take(1024)
        .skip_while(|c| c.is_whitespace())
        .take(180)
        .collect();
    let line = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if !line.is_empty() {
        return line;
    }
    if text.chars().nth(1024).is_some() {
        tr("以空白开头的文本", "Text starts with whitespace").into()
    } else {
        tr("空白文本", "Blank text").into()
    }
}
fn summary(frame: &ClipboardFrame, history: bool) -> String {
    if let Some(path) = frame.files.first() {
        let first = compact(path.rsplit(['/', '\\']).next().unwrap_or(path));
        return match frame.files.len() {
            1 => first,
            n if crate::english() => format!("{first} and {} more", n - 1),
            n => format!("{first} 等 {n} 项"),
        };
    }
    if frame.image.is_some() {
        return frame
            .dimensions
            .as_deref()
            .unwrap_or_else(|| tr("图片", "Image"))
            .to_owned();
    }
    if history {
        for (leading, c) in frame.text.chars().take(1024).enumerate() {
            if !c.is_whitespace() {
                let skip = leading.saturating_sub(24usize);
                let tail: String = frame.text.chars().skip(skip).take(leading - skip).collect();
                let pad = tail
                    .rsplit(['\r', '\n'])
                    .next()
                    .unwrap_or("")
                    .chars()
                    .count();
                return frame.text.chars().skip(leading - pad).take(180).collect();
            }
        }
    }
    compact(&frame.text)
}
fn code(text: &str) -> bool {
    let snippet: String = text.chars().take(300).collect();
    let snippet = snippet.trim_start();
    ["func ", "const ", "=>"]
        .iter()
        .any(|s| snippet.contains(s))
        || ["{", "#!", "let ", "import ", "def ", "class "]
            .iter()
            .any(|s| snippet.starts_with(s))
}
fn format_name(name: &str) -> &str {
    match name {
        "图片" => tr("图片", "Image"),
        "文件" => tr("文件", "Files"),
        "原格式" => tr("原格式", "Original format"),
        "纯文本" => tr("纯文本", "Plain text"),
        other => other,
    }
}
impl State {
    pub(super) fn attach_frames(&mut self) {
        for row in &mut self.rows {
            let Some(frame) = row.frame.and_then(ClipboardFrame::get) else {
                continue;
            };
            if self.mode == "history" {
                row.date = crate::platform::clipboard::date(frame.used, "MMMdjm");
            }
            row.kind = if frame.image.is_some() {
                "image"
            } else if frame.files.is_empty() {
                "text"
            } else {
                "files"
            }
            .into();
            row.text = summary(&frame, self.mode == "history");
            row.code = row.kind == "text" && code(&frame.text);
            row.pinned = frame.pinned;
            row.favorite = frame.favorite;
            row.app = match frame.choice() {
                Some(event) => event.app.clone(),
                None => frame.source.clone(),
            }
            .unwrap_or_default();
        }
        if self.mode == "progress"
            && let Some(token) = self.caption
            && let Some(frame) = ClipboardFrame::get(token)
        {
            self.text = summary(&frame, false);
        }
        for row in self.queue.iter_mut().flatten() {
            if let Some(frame) = row.frame.and_then(ClipboardFrame::get) {
                row.title = summary(&frame, false);
            }
        }
        let Some(preview) = self.preview.as_mut() else {
            return;
        };
        let Some(frame) = preview.frame.and_then(ClipboardFrame::get) else {
            return;
        };
        if matches!(self.mode.as_str(), "peek" | "special" | "selection") {
            preview.title = summary(&frame, false);
            if let Some(app) = frame
                .choice()
                .and_then(|choice| choice.app.as_ref())
                .or(frame.source.as_ref())
            {
                self.target.clone_from(app);
            }
        }
        if self.mode == "history" {
            preview.video = crate::platform::clipboard::movie(&frame.files);
            preview.created = crate::platform::clipboard::date(frame.created, "yMdjm");
            preview.last = crate::platform::clipboard::date(frame.used, "yMdjm");
            preview.files = frame
                .files
                .iter()
                .map(|path| File {
                    path: path.clone(),
                    detail: String::new(),
                    readable: false,
                })
                .collect();
        }
        preview.top = frame.pinned;
        preview.favorite = frame.favorite;
        preview.url = frame
            .choice()
            .and_then(|v| v.url.clone())
            .unwrap_or_default();
        if let Some(bytes) = &frame.metadata
            && let Ok(files) = serde_json::from_slice::<Vec<serde_json::Value>>(bytes)
        {
            for (file, metadata) in preview.files.iter_mut().zip(files) {
                let kind = metadata["type"].as_str().unwrap_or_default();
                let size = metadata["size"].as_u64().map(|n| {
                    if n >= 1_000_000 {
                        format!("{:.1} MB", n as f64 / 1_000_000.)
                    } else if n >= 1000 {
                        format!("{:.1} KB", n as f64 / 1000.)
                    } else {
                        format!("{n} B")
                    }
                });
                file.detail = [Some(kind), size.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
            }
        }
        if preview.kind == "text" {
            preview.text = if self.mode == "peek" {
                frame.text.chars().take(512).collect()
            } else {
                frame.text.clone()
            };
            preview.suggest(&frame);
        } else if matches!(self.mode.as_str(), "peek" | "special") && !frame.files.is_empty() {
            preview.text = summary(&frame, false);
        }
        preview.event_total = frame.event_total;
        preview.event_offset = frame.event_offset;
        preview.events = frame
            .events
            .iter()
            .take(20.min(frame.event_total.saturating_sub(frame.event_offset)))
            .enumerate()
            .map(|(index, event)| Event {
                id: event.id.clone(),
                app: event.app.clone().unwrap_or_default(),
                copy: event.action == "copy",
                date: crate::platform::clipboard::date(event.date + 978307200., "yMdjms"),
                format: format_name(event.format.as_deref().unwrap_or_default()).into(),
                selected: frame.selected == Some(index),
            })
            .collect();
    }
}

impl Preview {
    fn suggest(&mut self, frame: &ClipboardFrame) {
        use crate::platform::clipboard::{date, link};
        use andthen_core::intelligence::Kind;
        let suggestion = frame.suggestion();
        match suggestion.kind {
            Kind::Color => self.suggestion = "color".into(),
            Kind::Email => self.suggestion = "mail".into(),
            Kind::Seconds | Kind::Millis => {
                self.suggestion = "time".into();
                let stamp = suggestion.number as f64;
                let (formatted, suffix) = if suggestion.kind == Kind::Millis {
                    (date(stamp / 1000., "yMMddjmsSSSz"), tr(" · 毫秒", " · ms"))
                } else {
                    (date(stamp, "yMMddjmsz"), tr(" · 秒", " · s"))
                };
                self.suggested = formatted + suffix;
            }
            Kind::None if link(frame.text.trim()) => self.suggestion = "link".into(),
            _ => {}
        }
    }
}

impl Quick {
    pub(super) fn native_details(&self, data: &mut State, cx: &mut Context<Self>) {
        if data.mode != "history" {
            return;
        }
        let Some(preview) = data.preview.as_mut() else {
            return;
        };
        let Some(token) = preview.frame else {
            return;
        };
        let original = preview.kind == "text" && preview.format == "original";
        if !original && preview.files.is_empty() {
            return;
        }
        if let Some(old) =
            self.data.preview.as_ref().filter(|p| {
                p.frame == Some(token) && p.id == preview.id && p.format == preview.format
            })
        {
            preview.rich.clone_from(&old.rich);
            preview.issue.clone_from(&old.issue);
            for (file, previous) in preview.files.iter_mut().zip(&old.files) {
                file.readable = previous.readable;
            }
            return;
        }
        let id = preview.id.clone();
        let format = preview.format.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    use crate::platform::clipboard::readable;
                    let frame = ClipboardFrame::get(token)?;
                    let files = frame
                        .files
                        .iter()
                        .map(|path| readable(path))
                        .collect::<Vec<_>>();
                    if !original {
                        return Some((files, None, false));
                    }
                    #[cfg(windows)]
                    return Some((files, None, false));
                    #[cfg(target_os = "macos")]
                    {
                        use crate::platform::clipboard::{rich_preview, valid_html};
                        let rich = frame.rich_formats().unwrap_or_default();
                        let body = rich
                            .get("public.rtf")
                            .and_then(|v| v.as_data())
                            .and_then(|v| rich_preview(v, &frame.text));
                        let html = body.is_none()
                            && rich
                                .get("public.html")
                                .and_then(|v| v.as_data())
                                .is_some_and(valid_html);
                        Some((files, body, html))
                    }
                })
                .await;
            let Some((files, body, html)) = result else {
                return;
            };
            let _ = weak.update(cx, |this, cx| {
                let Some(preview) = this
                    .data
                    .preview
                    .as_mut()
                    .filter(|p| p.frame == Some(token) && p.id == id && p.format == format)
                else {
                    return;
                };
                if let Some(body) = body {
                    preview.rich = body;
                } else if original {
                    preview.issue = if html {
                        tr(
                            "仅预览纯文本，可选择粘贴原格式。",
                            "Preview shows plain text. Paste the original format if needed.",
                        )
                    } else {
                        tr(
                            "这次复制的原格式缺失或损坏，请切换到纯文本。",
                            "Original format is missing or damaged. Switch to plain text.",
                        )
                    }
                    .into();
                }
                for (file, available) in preview.files.iter_mut().zip(files) {
                    file.readable = available;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl State {
    /// One Rust projection feeds both platform hosts. An asynchronously
    /// delivered image is attached only to the frame that requested it.
    pub(super) fn attach_browser(
        &mut self,
        page: andthen_application::input::history::browser::Projection,
    ) {
        if self.mode == "cycle" {
            self.cycle = andthen_application::input::bubbles::cycle_title(crate::english());
        }
        self.more = page.more;
        self.previous = page.previous;
        if page.issue != 0 && !self.access {
            self.error = match page.issue {
                -14 => tr("此项已删除或变更。", "This item was removed or changed."),
                -603 => tr(
                    "列表已变化，请刷新或重新打开。",
                    "List changed. Refresh or reopen it.",
                ),
                -605 => tr(
                    "未找到本次复制记录，请重新选择。",
                    "This copy could not be found. Select it again.",
                ),
                -604 => tr(
                    "请先清除搜索或筛选，再预览这一项。",
                    "Clear the search or filter before previewing this item.",
                ),
                _ => tr("未能读取剪贴板历史。", "Couldn’t read clipboard history."),
            }
            .into();
        }
        self.query = page.query;
        self.category = page.category;
        self.filtered = self.category != "all" || !self.query.trim().is_empty();
        self.serial = page.serial;
        self.focus = page.focus;
        self.searching = page.searching;
        self.empty = if page.pending {
            tr("等待本次复制入库", "Waiting for this copy to be saved")
        } else if page.blocked {
            tr(
                "原记录已不在列表中",
                "The previous item is no longer listed",
            )
        } else {
            tr("没有匹配的记录", "No matches")
        }
        .into();
        self.rows = page
            .rows
            .into_iter()
            .map(|e| Entry {
                frame: e.frame,
                id: e.key,
                version: e.revision,
                ..Default::default()
            })
            .collect();
        self.queue = page.queue.map(|queue| {
            queue
                .into_iter()
                .map(|e| Queued {
                    frame: e.frame,
                    id: e.key,
                    title: if e.frame.is_none() {
                        tr("此项已删除或变更", "This item was removed or changed").into()
                    } else {
                        String::new()
                    },
                    drag: e.drag,
                    format: e.format.into(),
                })
                .collect()
        });
        let native = self.preview.take();
        if let Some(row) = page.active {
            self.selected = row.key;
            if let Some(id) = page.preview
                && let Some(token) = row.frame
                && let Some(frame) = ClipboardFrame::get(token)
            {
                let mut preview = native
                    .filter(|p| p.frame == Some(token))
                    .unwrap_or_default();
                preview.id = id;
                preview.frame = Some(token);
                preview.kind = if frame.image.is_some() {
                    "image"
                } else if frame.files.is_empty() {
                    "text"
                } else {
                    "files"
                }
                .into();
                preview.format = row.format.into();
                self.preview = Some(preview);
            }
        }
    }
}
