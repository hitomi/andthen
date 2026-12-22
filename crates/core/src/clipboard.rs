use super::whitespace;
use serde::{Deserialize, Serialize};

/// Unknown categories must fail decoding instead of becoming a request for all items.
#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ClipboardCategory {
    #[default]
    All,
    Text,
    Image,
    Files,
    Favorites,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardFilter<'a> {
    pub query: &'a str,
    pub category: ClipboardCategory,
}

impl<'a> ClipboardFilter<'a> {
    pub fn term(self) -> &'a str {
        self.query.trim_matches(whitespace)
    }

    pub fn is_filtered(self) -> bool {
        self.category != ClipboardCategory::All || !self.term().is_empty()
    }
}
