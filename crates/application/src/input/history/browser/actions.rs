use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Ignore,
    Refresh,
    Paste,
    Batch,
    Remove,
    Clear(bool),
    History,
    Native,
}
impl Browser {
    fn revise(&mut self, request: QueueRequest, rows: &[Entry]) -> bool {
        let revision = self.book.revision();
        let accepted = self.book.revise(
            QueueRequest {
                revision,
                ..request
            },
            rows,
        );
        if accepted && self.book.revision() != revision {
            for entry in self.book.selection().unwrap_or_default() {
                if entry.has_event {
                    self.events.insert(entry.id, entry.event);
                }
            }
            self.cache_captions();
        }
        accepted
    }
    pub(super) fn multiple(&mut self, enabled: bool) {
        self.revise(
            QueueRequest {
                operation: book::SYNC,
                enabled,
                ..Default::default()
            },
            &[],
        );
    }
    fn pick(&mut self, id: &str, modifier: &str, confirm: bool) -> Result<Effect> {
        let Some(index) =
            (0..self.cards.len()).find(|&i| projection::key(self.plan(self.row(i))) == id)
        else {
            return Ok(Effect::Ignore);
        };
        let multiple = self.book.selection().is_some();
        if confirm && multiple {
            return Ok(Effect::Ignore);
        }
        let shift = modifier == "range";
        let command = modifier == "toggle";
        if !confirm && (multiple || shift || command) {
            let rows = (0..self.cards.len())
                .map(|i| self.plan(self.row(i)))
                .collect::<Vec<_>>();
            let previous = self.index().map(|i| rows[i]);
            self.revise(
                QueueRequest {
                    operation: book::PICK,
                    source: previous.unwrap_or_default(),
                    prior: previous.is_some(),
                    target: rows[index],
                    shift,
                    command,
                    ..Default::default()
                },
                &rows,
            );
        }
        self.focus.reset();
        self.selected = Some(self.cards[index].entry.id);
        self.load_preview()?;
        Ok(if confirm {
            Effect::Paste
        } else {
            Effect::Refresh
        })
    }
    fn queued(&mut self, op: &str, id: &str, value: &str) -> Result<Effect> {
        let Some(queue) = self.book.selection() else {
            return Ok(Effect::Ignore);
        };
        let Some(&entry) = queue.iter().find(|&&e| self.drag(e) == id) else {
            return Ok(Effect::Ignore);
        };
        let mut request = QueueRequest {
            source: entry,
            target: entry,
            ..Default::default()
        };
        match op {
            "batch" | "removeQueue" if queue.first() == Some(&entry) => {
                if op == "batch" {
                    return Ok(Effect::Batch);
                }
                if self.preview.is_some() {
                    return Ok(Effect::Remove);
                }
            }
            "preview" => {
                load::caption(self.session, entry)?;
                request.operation = book::PREVIEW;
                if !self.revise(request, &[]) {
                    return Err(-604);
                }
                self.focus.reset();
                self.selected = Some(entry.id);
                self.load_preview()?;
                if self.preview.is_none() {
                    self.refresh(true)?;
                }
                return Ok(Effect::Refresh);
            }
            "unqueue" => request.operation = book::REMOVE,
            "move" | "drop" => {
                let Some(&other) = queue.iter().find(|&&e| {
                    if op == "move" {
                        projection::key(e) == value
                    } else {
                        self.drag(e) == value
                    }
                }) else {
                    return Ok(Effect::Ignore);
                };
                request.operation = book::MOVE;
                if op == "move" {
                    request.target = other;
                } else {
                    request.source = other;
                }
            }
            _ => return Ok(Effect::Ignore),
        }
        if self.revise(request, &[]) {
            Ok(Effect::Refresh)
        } else {
            Ok(Effect::Ignore)
        }
    }
    fn edit(&mut self, op: &str, value: &str) -> Result<Effect> {
        let Some(old) = self.active() else {
            return Ok(Effect::Ignore);
        };
        if op == "event" {
            let Some(frame) = self
                .preview
                .as_ref()
                .and_then(|c| ClipboardFrame::get(c.token))
            else {
                return Err(MISSING);
            };
            let Ok(event) = Uuid::parse_str(value) else {
                return Ok(Effect::Ignore);
            };
            if !frame
                .events
                .iter()
                .any(|m| m.action == "copy" && Uuid::parse_str(&m.id) == Ok(event))
            {
                return Ok(Effect::Ignore);
            }
            self.events.insert(old.id, event.into_bytes());
            self.plain.remove(&old.id);
        } else if op == "format" && old.original {
            match value {
                "plain" => {
                    self.plain.insert(old.id);
                }
                "original" => {
                    self.plain.remove(&old.id);
                }
                _ => return Ok(Effect::Ignore),
            }
        } else if op != "retryImage" {
            return Ok(Effect::Ignore);
        }
        self.load_preview()?;
        if let Some(source) = self
            .book
            .selection()
            .and_then(|q| q.iter().find(|e| e.id == old.id))
            .copied()
            && let Some(target) = self.active()
        {
            self.revise(
                QueueRequest {
                    operation: book::UPDATE,
                    source,
                    target,
                    ..Default::default()
                },
                &[],
            );
        }
        Ok(Effect::Refresh)
    }
    fn apply(&mut self, op: &str, id: &str, value: &str) -> Result<Effect> {
        use Effect::*;
        // A mount receipt can arrive after the user selects another card
        // or opens removal review in the same window.
        if op == "finishPreview" {
            return Ok(
                if !self.removing && self.preview_key().as_deref() == Some(id) {
                    Native
                } else {
                    Ignore
                },
            );
        }
        if matches!(op, "close" | "access" | "plainRetry" | "manage") || self.removing {
            return Ok(Native);
        }
        match op {
            "more" | "previous" => self.turn(op == "previous")?,
            "history" => return Ok(History),
            "pick" | "confirm" => return self.pick(id, value, op == "confirm"),
            "focus" if self.mode != CYCLE => {
                self.searching = true;
                self.editor = self.editor.wrapping_add(1);
            }
            "focused" if self.mode == HISTORY && id == self.editor.to_string() => {
                self.searching = false
            }
            "query"
                if (self.mode == HISTORY || self.searching) && id == self.editor.to_string() =>
            {
                let Some((version, text)) = value.split_once(':') else {
                    return Ok(Ignore);
                };
                let Ok(serial) = version.parse::<usize>() else {
                    return Ok(Ignore);
                };
                if serial <= self.serial {
                    return Ok(Ignore);
                }
                self.serial = serial;
                if self.query != text {
                    self.query = text.into();
                    self.reset_results()?;
                }
            }
            "category"
                if self.mode == HISTORY
                    && matches!(id, "all" | "text" | "image" | "files" | "favorites") =>
            {
                self.category = id.into();
                self.reset_results()?;
            }
            "clear"
                if self.mode == HISTORY
                    && (id == "all"
                        || id == "matches"
                            && (self.category != "all" || !self.query.trim().is_empty())) =>
            {
                return Ok(Clear(id == "all"));
            }
            "multiple" if self.mode == HISTORY => self.multiple(self.book.selection().is_none()),
            "removeQueue" | "batch" | "preview" | "drop" | "unqueue" | "move"
                if self.mode == HISTORY =>
            {
                return self.queued(op, id, value);
            }
            _ if self.preview_key().as_deref() == Some(id) => {
                return match op {
                    "paste" if self.book.selection().is_none() => Ok(Paste),
                    "remove" if self.book.selection().is_none() => Ok(Remove),
                    "olderEvents" | "newerEvents" => {
                        let live = self.live()?;
                        if self.revision != Some((live.generation(), live.revision())) {
                            return Err(-603);
                        }
                        let frame = self
                            .preview
                            .as_ref()
                            .and_then(|p| ClipboardFrame::get(p.token))
                            .ok_or(MISSING)?;
                        let offset = if op == "olderEvents" {
                            frame.event_offset + load::EVENT_PAGE
                        } else {
                            frame.event_offset.saturating_sub(load::EVENT_PAGE)
                        };
                        if offset < frame.event_total {
                            self.load_timeline(offset, None)?;
                        }
                        Ok(Refresh)
                    }
                    "format" | "event" | "retryImage" => self.edit(op, value),
                    "copy" | "top" | "favorite" | "pin" | "qr" | "ocr" => Ok(Native),
                    _ => Ok(Ignore),
                };
            }
            _ => return Ok(Ignore),
        }
        Ok(Refresh)
    }
    pub(super) fn reset_results(&mut self) -> Result<()> {
        self.focus.reset();
        self.reset();
        self.refresh(false)
    }
    pub fn perform(&mut self, op: &str, id: &str, value: &str) -> Effect {
        match self.apply(op, id, value) {
            Ok(effect) => {
                if effect == Effect::Refresh {
                    self.issue = 0;
                }
                effect
            }
            Err(code) => {
                self.issue = code;
                Effect::Refresh
            }
        }
    }
}
