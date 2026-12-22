//! Only observations already admitted by the protected pixel reader may enter
//! here. Keep each OCR engine's reading order, including empty lines.
use andthen_core::{Point, Rect};

pub fn languages(supported: &[String]) -> Vec<String> {
    ["zh-Hans", "zh-Hant", "en-US"]
        .iter()
        .filter_map(|wanted| {
            supported
                .iter()
                .find(|s| s.replace('_', "-").eq_ignore_ascii_case(wanted))
                .cloned()
        })
        .collect()
}

#[derive(Default)]
pub struct Lines {
    text: String,
    started: bool,
}

impl Lines {
    pub fn push(&mut self, line: &str) {
        if self.started {
            self.text.push('\n');
        }
        self.started = true;
        self.text.push_str(line);
    }

    pub fn finish(self) -> String {
        self.text
    }
}

#[derive(Default)]
pub struct Symbols {
    hits: Vec<(String, Rect)>,
    unreadable: bool,
}
impl Symbols {
    /// Full-frame and overlapping tile passes can return the same symbol.
    /// Equal content at two separate locations must remain two selectable hits.
    pub fn add(&mut self, bounds: Rect, text: Option<String>) {
        if ![bounds.x, bounds.y, bounds.right(), bounds.top()]
            .iter()
            .all(|v| v.is_finite())
        {
            return;
        }
        let Some(b) = bounds.intersection(Rect::new(0., 0., 1., 1.)) else {
            return;
        };
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            self.unreadable = true;
            return;
        };
        fn center(b: Rect) -> Point {
            Point::new(b.x + b.width * 0.5, b.y + b.height * 0.5)
        }
        if !self
            .hits
            .iter()
            .any(|(_, other)| other.contains(center(b)) && b.contains(center(*other)))
        {
            self.hits.push((text, b))
        }
    }

    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }
    pub fn unreadable(&self) -> bool {
        self.unreadable && self.hits.is_empty()
    }

    pub fn finish(mut self) -> Vec<(String, Rect)> {
        self.hits.sort_by(|a, b| {
            a.1.y
                .total_cmp(&b.1.y)
                .then_with(|| a.1.x.total_cmp(&b.1.x))
        });
        self.hits
    }
}

/// A single byte segment preserves BOM and embedded NUL where a native
/// string accessor may truncate. Other modes retain the platform decoding.
pub fn qr_text(version: u8, words: &[u8], fallback: &str) -> Option<String> {
    let count_bytes = if version < 10 { 1 } else { 2 };
    if !(1..=40).contains(&version) || words.len() <= count_bytes || words[0] >> 4 != 4 {
        return Some(fallback.into());
    }
    let octet = |i: usize| words[i] << 4 | (words[i + 1] >> 4);
    let count = (0..count_bytes).fold(0, |n, i| (n << 8) | usize::from(octet(i)));
    let end = count_bytes + count;
    if end >= words.len() || words[end] & 15 != 0 {
        return Some(fallback.into());
    }
    match String::from_utf8((count_bytes..end).map(octet).collect()) {
        Ok(value) => Some(value),
        // Never expose a convincing URL prefix followed by a binary suffix.
        Err(bytes) if bytes.as_bytes().contains(&0) => None,
        Err(_) => Some(fallback.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_chinese_with_native_spelling_and_preserves_line_order() {
        let tags = ["ja-JP", "en_US", "ZH_hans", "zh-Hant", "zh-Hans"].map(str::to_owned);
        assert_eq!(languages(&tags), ["ZH_hans", "zh-Hant", "en_US"]);
        assert!(languages(&tags[..1]).is_empty());
        let mut lines = Lines::default();
        for line in ["", "第一行", "A", ""] {
            lines.push(line)
        }
        assert_eq!(lines.finish(), "\n第一行\nA\n");
    }

    #[test]
    fn duplicate_locations_and_unreadable_hits_do_not_hide_other_codes() {
        let mut codes = Symbols::default();
        let first = Rect::new(0.1, 0.2, 0.2, 0.2);
        codes.add(first, None);
        assert!(codes.unreadable());
        codes.add(Rect::new(0.3, 0.7, 0.2, 0.2), Some("second row".into()));
        codes.add(Rect::new(0.5, 0.2, 0.2, 0.2), Some("same".into()));
        codes.add(first, Some("same".into()));
        codes.add(Rect::new(0.11, 0.21, 0.19, 0.2), Some("retry".into()));
        codes.add(Rect::new(f64::NAN, 0.2, 0.2, 0.2), Some("invalid".into()));
        assert!(!codes.unreadable());
        let result = codes.finish();
        assert_eq!(result[0].1.x, 0.1);
        assert_eq!(
            result.into_iter().map(|i| i.0).collect::<Vec<_>>(),
            ["same", "same", "second row"]
        );
    }
    #[test]
    fn single_byte_mode_keeps_bom_nul_and_rejects_binary_truncation() {
        fn encode(bytes: &[u8], long: bool) -> Vec<u8> {
            let mut data = if long {
                vec![0, bytes.len() as u8]
            } else {
                vec![bytes.len() as u8]
            };
            data.extend_from_slice(bytes);
            data.push(0);
            let mut last = 4u8;
            data.into_iter()
                .map(|b| {
                    let byte = last << 4 | b >> 4;
                    last = b;
                    byte
                })
                .collect()
        }
        let text = "\u{feff}图\0像";
        for version in [1, 9, 10, 40] {
            let bytes = encode(text.as_bytes(), version >= 10);
            assert_eq!(qr_text(version, &bytes, "图").as_deref(), Some(text));
            assert_eq!(
                qr_text(version, &bytes[..2], "mixed").as_deref(),
                Some("mixed")
            );
        }
        assert_eq!(qr_text(2, &encode(b"A\0\xff", false), "A"), None);
        assert_eq!(
            qr_text(2, &encode(b"A\xff", false), "legacy").as_deref(),
            Some("legacy")
        );
    }
}
