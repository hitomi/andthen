//! Lightweight pinned note blocks. Keep offsets in the original document
//! so toggling a box never normalizes CRLF, whitespace or Unicode.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Paragraph,
    Heading,
    Bullet,
    Quote,
    Task,
    Done,
    Code,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Line {
    pub start: usize,
    pub length: usize,
    pub marker: usize,
    pub kind: Kind,
    pub depth: u8,
    pub indent: u8,
}

pub fn parse(text: &str, mut emit: impl FnMut(Line)) {
    let mut fence = None;
    let mut start = 0;
    // Recognize Unicode line breaks and count CRLF as a single separator.
    let lines = text.match_indices([
        '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
    ]);
    for (end, newline) in lines.chain(std::iter::once((text.len(), ""))) {
        if newline == "\n" && end != 0 && text.as_bytes()[end - 1] == b'\r' {
            start = end + 1;
            continue;
        }
        let raw = &text[start..end];
        start = end + newline.len();
        let mut body = raw.trim_start_matches([' ', '\t']);
        let mut indent = (raw.len() - body.len()).min(10) as u8;
        let mut marker = 0;
        let mut depth = 0;
        let kind;
        if let Some(prefix) = fence {
            if body.starts_with(prefix) {
                fence = None;
                continue;
            }
            kind = Kind::Code;
            body = raw;
            indent = 0;
        } else if body.starts_with("```") || body.starts_with("~~~") {
            fence = body.get(..3);
            continue;
        } else if let Some(quote) = body.strip_prefix("> ") {
            body = quote;
            kind = Kind::Quote;
        } else if matches!(body.get(..2), Some("- " | "* " | "+ ")) {
            body = body[2..].trim_start_matches([' ', '\t']);
            if matches!(body.get(..3), Some("[ ]" | "[x]" | "[X]"))
                && body[3..].chars().next().is_none_or(char::is_whitespace)
            {
                marker = end - body.len() + 1;
                kind = if text.as_bytes()[marker] == b' ' {
                    Kind::Task
                } else {
                    Kind::Done
                };
                body = body[3..].trim_start();
            } else {
                kind = Kind::Bullet;
            }
        } else {
            let rest = body.trim_start_matches('#');
            let level = body.len() - rest.len();
            if (1..=6).contains(&level) && rest.starts_with(' ') {
                depth = level as u8;
                kind = Kind::Heading;
                body = &rest[1..];
            } else {
                kind = Kind::Paragraph;
            }
        }
        emit(Line {
            start: end - body.len(),
            length: body.len(),
            marker,
            kind,
            depth,
            indent,
        });
    }
}
