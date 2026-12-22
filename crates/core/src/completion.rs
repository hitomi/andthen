//! OpenAI-compatible chat replies. The platform supplies decoded lines and
//! handles transport errors. Neither credentials nor request data enter here.
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    More,
    Done,
    Malformed,
    Service,
    EventError,
    Incomplete,
    Empty,
    Interrupted,
    Http(u16),
}

/// Deliver the fragment before checking status. A truncated response may end
/// with a last useful fragment in the same chunk as its finish_reason.
pub struct Update<'a> {
    pub fragment: &'a str,
    pub status: Status,
}

#[derive(Deserialize)]
struct Chunk {
    choices: Option<Vec<Choice>>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    delta: Option<Message>,
    message: Option<Message>,
    finish_reason: Option<String>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
}

// Never expose provider messages, including on unknown errors. Proxies can
// echo sensitive input or credentials even on an HTTP 200 response.
fn provider_error(error: &Value) -> Status {
    for name in ["status", "code", "type"] {
        let Some(value) = error.get(name) else {
            continue;
        };
        let number = value
            .as_f64()
            .filter(|n| n.fract() == 0.0)
            .map(|n| n as u16)
            .or_else(|| value.as_str()?.parse::<u16>().ok());
        if let Some(code @ 400..=599) = number {
            return Status::Http(code);
        }
        match value.as_str() {
            Some("invalid_api_key" | "authentication_error") => return Status::Http(401),
            Some("rate_limit_exceeded" | "rate_limit_error" | "insufficient_quota") => {
                return Status::Http(429);
            }
            Some("model_not_found" | "context_length_exceeded" | "invalid_request_error") => {
                return Status::Http(400);
            }
            _ => {}
        }
    }
    Status::Service
}

#[derive(Default)]
pub struct Decoder {
    started: bool,
    streaming: bool,
    stopped: bool,
    received: bool,
    terminal: bool,
    pending: String,
    object_depth: usize,
    fragment: String,
}

impl Decoder {
    /// Pass one line without its terminator, or None at EOF. A blank line is
    /// not EOF. Only More permits another call.
    pub fn push(&mut self, line: Option<&str>) -> Update<'_> {
        self.fragment.clear();
        let status = if self.terminal {
            Status::Malformed
        } else if let Some(line) = line {
            let line = if self.started {
                line
            } else {
                self.started = true;
                line.strip_prefix('\u{feff}').unwrap_or(line)
            };
            self.line(line)
        } else {
            self.finish()
        };
        self.terminal = status != Status::More;
        Update {
            fragment: &self.fragment,
            status,
        }
    }

    fn line(&mut self, line: &str) -> Status {
        if line.is_empty() {
            return if self.streaming && !self.pending.is_empty() {
                Status::Malformed
            } else {
                Status::More
            };
        }
        if let Some(event) = line.strip_prefix("event:") {
            return if event.trim_matches(crate::whitespace) == "error" {
                Status::EventError
            } else {
                Status::More
            };
        }
        if line.starts_with(':') || line.starts_with("id:") || line.starts_with("retry:") {
            return Status::More;
        }
        let Some(field) = line.strip_prefix("data:") else {
            if self.streaming {
                return Status::Malformed;
            }
            self.pending.push_str(line);
            self.pending.push('\n');
            return Status::More;
        };
        if !self.streaming && !self.pending.is_empty() {
            return Status::Malformed;
        }
        self.streaming = true;
        let raw = field.trim_matches(crate::whitespace);
        if raw == "[DONE]" {
            self.stopped = true;
            return self.finish();
        }
        if raw.is_empty() {
            return Status::More;
        }

        // Accept consecutive chunks without blank separators. Inspect only
        // the new line for nesting, so a multiline object is decoded once.
        // A valid JSON string cannot span a literal SSE newline.
        let mut quoted = false;
        let mut escaped = false;
        for byte in raw.bytes() {
            match byte {
                _ if escaped => escaped = false,
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                b'{' if !quoted => self.object_depth += 1,
                b'}' if !quoted => self.object_depth = self.object_depth.saturating_sub(1),
                _ => {}
            }
        }
        if !self.pending.is_empty() {
            self.pending.push('\n');
        }
        self.pending.push_str(raw);
        if self.object_depth == 0 && raw.ends_with('}') {
            return self.chunk();
        }
        Status::More
    }

    fn chunk(&mut self) -> Status {
        let decoded = serde_json::from_str::<Chunk>(&self.pending);
        self.pending.clear();
        let Ok(chunk) = decoded else {
            return Status::Malformed;
        };
        if let Some(error) = chunk.error {
            return provider_error(&error);
        }
        let Some(choices) = chunk.choices else {
            return Status::Malformed;
        };
        let Some(choice) = choices.into_iter().next() else {
            return Status::More;
        };
        if let Some(error) = choice.error {
            return provider_error(&error);
        }
        let text = if self.streaming {
            choice.delta.and_then(|message| message.content)
        } else {
            None
        }
        .or_else(|| choice.message.and_then(|message| message.content));
        if let Some(value) = text.filter(|s| !s.is_empty()) {
            if self.stopped {
                return Status::Malformed;
            }
            self.received = true;
            self.fragment = value;
        }
        match choice.finish_reason.as_deref() {
            Some("stop") => self.stopped = true,
            Some(_) => return Status::Incomplete,
            None => {}
        }
        // A stop reason ends content but the server may still send an error.
        Status::More
    }

    fn finish(&mut self) -> Status {
        if !self.pending.is_empty() {
            if self.streaming {
                return Status::Malformed;
            }
            let status = self.chunk();
            if status != Status::More {
                return status;
            }
            self.stopped = true;
        }
        if !self.received {
            Status::Empty
        } else if !self.stopped {
            Status::Interrupted
        } else {
            Status::Done
        }
    }
}
