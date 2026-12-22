//! Shared search normalization and candidate terms. Exact matching always
//! verifies the original field boundaries before pagination.
use std::{collections::HashSet, fmt::Write};
use unicode_normalization::{UnicodeNormalization, char::decompose_compatible};

/// Fold letter case and width without broad compatibility conversions
/// (e.g. a circled number must not become an ordinary digit).
pub fn normalize(input: &str) -> String {
    if input.is_ascii() {
        return input.to_ascii_lowercase();
    }
    let mut width = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\u{3000}' | '\u{ff01}'..='\u{ffee}') {
            decompose_compatible(ch, |c| width.push(c));
        } else {
            width.push(ch);
        }
    }
    unicase::UniCase::new(width)
        .to_folded_case()
        .nfc()
        .collect()
}

/// One field projection for ingestion, edits, recovery and index rebuild.
/// The 0xff delimiter cannot occur in UTF-8, even inside a pasted NUL.
pub fn fields(bytes: &[u8]) -> Result<Vec<u8>, i32> {
    let mut out = Vec::new();
    project(bytes, |_, field, _| {
        if !out.is_empty() {
            out.push(0xff);
        }
        out.extend_from_slice(normalize(field).as_bytes());
    })?;
    Ok(out)
}

/// A conversation contributes separate fields per turn. A checkpoint
/// belongs to the recovery journal and has no searchable answer.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct TurnFields {
    pub id: uuid::Uuid,
    pub prompt: String,
    pub answer: Option<String>,
    pub failure: Option<String>,
    pub model: String,
    pub status: String,
}

/// Resolve a hit against the same raw fields that produced the search cache.
pub fn project(
    bytes: &[u8],
    mut emit: impl FnMut(&'static str, &str, Option<uuid::Uuid>),
) -> Result<(), i32> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Fields {
        title: String,
        text: String,
        source: Option<String>,
        url: Option<String>,
        ocr: Option<String>,
        #[serde(default)]
        comment: String,
        #[serde(default)]
        file_paths: Vec<String>,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        search_terms: Vec<String>,
        #[serde(default)]
        turns: Vec<TurnFields>,
    }
    let f: Fields = serde_json::from_slice(bytes).map_err(|_| -2)?;
    let mut seen = HashSet::new();
    for turn in &f.turns {
        if turn.id.is_nil() || !seen.insert(turn.id) {
            return Err(-2);
        }
        for (name, field) in [
            ("prompt", Some(turn.prompt.as_str())),
            ("answer", turn.answer.as_deref()),
            ("failure", turn.failure.as_deref()),
            ("model", Some(turn.model.as_str())),
            ("status", Some(turn.status.as_str())),
        ] {
            if let Some(field) = field.filter(|s| !s.is_empty()) {
                emit(name, field, Some(turn.id));
            }
        }
    }
    for (name, value) in [
        ("title", Some(f.title)),
        ("text", f.turns.is_empty().then_some(f.text)),
        ("source", f.source),
        ("url", f.url),
        ("ocr", f.ocr),
        ("comment", Some(f.comment)),
    ] {
        if let Some(value) = value.filter(|s| !s.is_empty()) {
            emit(name, &value, None);
        }
    }
    for (name, values) in [
        ("filePaths", f.file_paths),
        ("tags", f.tags),
        ("searchTerms", f.search_terms),
    ] {
        for value in values.iter().filter(|s| !s.is_empty()) {
            emit(name, value, None);
        }
    }
    Ok(())
}

#[derive(Default)]
struct Terms {
    seen: HashSet<(char, Option<char>)>,
    output: String,
}
impl Terms {
    fn push(&mut self, a: char, b: Option<char>, separator: &str) {
        if !self.seen.insert((a, b)) {
            return;
        }
        if !self.output.is_empty() {
            self.output.push_str(separator)
        }
        write!(self.output, "{:x}", a as u32).unwrap();
        if let Some(b) = b {
            write!(self.output, "z{:x}", b as u32).unwrap()
        }
    }

    fn query_part(&mut self, part: &[char]) {
        if let [c] = part {
            self.push(*c, None, " AND ");
        }
        for pair in part.windows(2) {
            self.push(pair[0], Some(pair[1]), " AND ")
        }
    }
}

pub fn document(fields: &[u8]) -> String {
    let mut result = Terms::default();
    for field in fields.split(|b| *b == 0xff) {
        let mut previous = None;
        for ch in String::from_utf8_lossy(field).chars() {
            result.push(ch, None, " ");
            if let Some(p) = previous {
                result.push(p, Some(ch), " ")
            }
            previous = Some(ch);
        }
    }
    result.output
}

pub fn query(text: &str) -> String {
    let mut result = Terms::default();
    let mut chars = text.chars();
    let first: Vec<_> = chars.by_ref().take(17).collect();
    result.query_part(&first);
    if chars.next().is_some() {
        let mut last: Vec<_> = text.chars().rev().take(17).collect();
        last.reverse();
        result.query_part(&last);
    }
    result.output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folds_width_case_and_composed_text_without_losing_symbols() {
        assert_eq!(
            normalize("ＦｏＯ　ｶﾞ é Straße"),
            normalize("fOO ガ e\u{301} STRASSE")
        );
        assert_eq!(normalize("中文①\0ß"), "中文①\0ss");
        assert_ne!(normalize("①"), normalize("1"));
    }
    #[test]
    fn keeps_scalar_boundaries() {
        assert_eq!(document(b"aa\xffbc"), "61 61z61 62 63 62z63");
        assert_eq!(query("我我我"), "6211z6211");
        assert_eq!(query("🌳"), "1f333");
        assert_eq!(query("ab\0"), "61z62 AND 62z0");
        let needle = format!("{}-{}", "甲".repeat(17), "乙".repeat(17));
        assert_eq!(query(&needle), "7532z7532 AND 4e59z4e59");
    }
}
