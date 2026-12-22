//! Portable v1 catalog policies. Keep the UTF-8 exact check after candidate
//! selection and before ordering or LIMIT; SQLite case folding is insufficient.
use crate::search;

/// V1 keys are byte identities. Search normalization would collapse distinct
/// copies. The file adapter supplies the existing ordered JSON path bytes.
pub enum ClipboardIdentity<'a> {
    Image(&'a str),
    Paths(&'a [u8]),
    Text(&'a str),
}

impl ClipboardIdentity<'_> {
    pub fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let (prefix, bytes) = match self {
            Self::Image(id) => return format!("image:{id}"),
            Self::Paths(encoded) => ("files:", *encoded),
            Self::Text(text) => ("text:", text.as_bytes()),
        };
        let mut key = String::with_capacity(prefix.len() + 64);
        key.push_str(prefix);
        for byte in Sha256::digest(bytes) {
            write!(&mut key, "{byte:02x}").expect("writing to String");
        }
        key
    }
}

pub const INDEXED_BYTES: usize = 256 * 1024;

pub enum SearchPlan {
    All,
    LongOnly,
    Candidates(String),
}
impl SearchPlan {
    pub fn new(normalized: &str) -> Self {
        if normalized.is_empty() {
            Self::All
        } else if normalized.len() > INDEXED_BYTES {
            Self::LongOnly
        } else {
            Self::Candidates(search::query(normalized))
        }
    }
}

pub fn suffix_probe(needle: &[u8]) -> Option<&[u8]> {
    // Repeated prefixes make instr expensive on pasted blocks. Search for
    // a short suffix first, then verify the full needle from a safe offset.
    (needle.len() >= 1024).then(|| &needle[needle.len() - 32..])
}

/// Existing catalog and image operation IDs are Foundation UUID strings.
pub fn valid_uuid(bytes: &[u8]) -> bool {
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}
