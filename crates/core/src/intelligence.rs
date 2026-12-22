//! Content rules and template execution shared by the desktop platforms.
//! The host supplies snapshots. No keychain, clipboard, storage or network access.
#[cfg(test)]
mod archive;
pub mod attachments;
pub mod conversation;
pub mod launch;
pub mod request;
pub mod source;
mod template;
mod timeline;
pub mod wire;
pub use wire::transport;

pub use conversation::TurnId;
pub use timeline::{
    Phase, StreamEvent, Timeline, TipActions, TipInput, Update, andthen_tip_actions,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use std::{str, sync::LazyLock};

#[repr(u32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    None,
    Color,
    Email,
    Seconds,
    Millis,
    Json,
    Base64,
}

#[repr(C)]
pub struct Suggestion {
    pub kind: Kind,
    pub number: u64,
    pub script: [u8; 16],
}

fn email(value: &str) -> bool {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").unwrap());
    let alnum = |c: char| WORD.is_match(c.encode_utf8(&mut [0; 4]));
    let Some((account, domain)) = value.split_once('@') else {
        return false;
    };
    if account.is_empty()
        || account.len() > 64
        || account.starts_with('.')
        || account.ends_with('.')
        || value.contains("..")
        || !account
            .chars()
            .all(|c| matches!(c, '_' | '.' | '+' | '-') || alnum(c))
    {
        return false;
    }
    let Some((labels, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    (2..=63).contains(&tld.len())
        && tld.bytes().all(|c| c.is_ascii_alphabetic())
        && labels.split('.').all(|s| {
            (1..=63).contains(&s.chars().count())
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.chars().all(|c| c == '-' || alnum(c))
        })
}

fn base64_text(value: &str) -> bool {
    // JavaScript whitespace includes BOM but excludes NEL and zero-width space.
    let mut compact = Vec::with_capacity(value.len());
    for c in value.chars() {
        if (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}' {
            continue;
        }
        if !c.is_ascii() {
            return false;
        }
        compact.push(c as u8);
    }
    // STANDARD requires canonical padding and rejects nonzero trailing bits.
    let Ok(decoded) = STANDARD.decode(compact) else {
        return false;
    };
    let Ok(text) = str::from_utf8(&decoded) else {
        return false;
    };
    static VISIBLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{Cc}\p{Cf}\s]").unwrap());
    !decoded.iter().any(|b| matches!(b,1..=8 |14..=31)) && VISIBLE.is_match(text)
}

fn json_container(value: &str) -> bool {
    // Avoid building an object tree and converting numbers. In particular, 1e400
    // is valid here, as are escaped lone surrogates and duplicate object keys.
    let mut bytes = value.bytes();
    let mut depth = 0usize;
    let mut quoted = false;
    while let Some(b) = bytes.next() {
        match b {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                bytes.next();
            }
            b'[' | b'{' if !quoted => {
                depth += 1;
                if depth > 256 {
                    return false;
                }
            }
            b']' | b'}' if !quoted => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    serde_json::from_str::<serde::de::IgnoredAny>(value).is_ok()
}

pub fn suggest(value: &str) -> Suggestion {
    use crate::actions::library::{DECODE_BASE64, FORMAT_JSON, id};
    let plain = |kind| {
        let script = match kind {
            Kind::Base64 => id(DECODE_BASE64).into_bytes(),
            Kind::Json => id(FORMAT_JSON).into_bytes(),
            _ => [0; 16],
        };
        Suggestion {
            kind,
            number: 0,
            script,
        }
    };
    if value.is_empty() || value.len() >= 1_000_000 {
        return plain(Kind::None);
    }
    if value.len() == 7
        && value.starts_with('#')
        && value[1..].bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Suggestion {
            kind: Kind::Color,
            script: [0; 16],
            number: u64::from_str_radix(&value[1..], 16).unwrap(),
        };
    }
    if value.len() <= 254 && email(value) {
        return plain(Kind::Email);
    }
    if matches!(value.len(), 10 | 13) && value.bytes().all(|c| c.is_ascii_digit()) {
        return Suggestion {
            kind: if value.len() == 10 {
                Kind::Seconds
            } else {
                Kind::Millis
            },
            number: value.parse().unwrap(),
            script: [0; 16],
        };
    }
    if value
        .trim_start_matches([' ', '\t', '\r', '\n'])
        .starts_with(['[', '{'])
    {
        return plain(if json_container(value) {
            Kind::Json
        } else {
            Kind::None
        });
    }
    plain(if base64_text(value) {
        Kind::Base64
    } else {
        Kind::None
    })
}

#[test]
fn suggestions_identify_the_exact_builtin_script_without_host_lookup() {
    use crate::actions::library::{DECODE_BASE64, FORMAT_JSON, id};
    for (text, kind, target) in [
        ("eHl6", Kind::Base64, id(DECODE_BASE64).into_bytes()),
        ("[42]", Kind::Json, id(FORMAT_JSON).into_bytes()),
        ("#FF3344", Kind::Color, [0; 16]),
        ("[", Kind::None, [0; 16]),
    ] {
        let result = suggest(text);
        assert_eq!(result.kind, kind);
        assert_eq!(result.script, target);
    }
}

pub use template::{
    CAPTURE_MENU, Expansion, TemplateUsage, expand, template_allowed, template_menu,
    template_preview, template_preview_with_inputs, template_references, template_tip,
    template_usage,
};
pub(crate) use template::{template_image_field, template_variables};

#[repr(C)]
pub struct PromptData {
    data: *mut u8,
    length: usize,
}

impl PromptData {
    pub const INVALID: Self = Self {
        data: std::ptr::null_mut(),
        length: 0,
    };

    /// # Safety
    /// This descriptor must be INVALID or the original allocation returned
    /// by owned(), with no aliases or outstanding borrows. Consume once.
    pub unsafe fn into_bytes(self) -> Option<Vec<u8>> {
        if self.data.is_null() {
            return None;
        }
        let slice = std::ptr::slice_from_raw_parts_mut(self.data, self.length);
        Some(unsafe { Box::from_raw(slice) }.into_vec())
    }

    pub fn owned(output: Vec<u8>) -> Self {
        Self {
            length: output.len(),
            data: Box::into_raw(output.into_boxed_slice()).cast(),
        }
    }
}
