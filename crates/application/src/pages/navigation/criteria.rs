//! Compile the section and current user filter once. Calendar boundaries
//! come from the user's locale, so a DST change is not a fixed 24-hour day.
use super::*;
use andthen_core::{
    browse::{
        andthen_browse_fields,
        navigation::{CopyRef, Filter, ItemKind, Mode, Section},
        query::{Query, Stamp},
    },
    search::normalize,
};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Intent {
    #[serde(flatten)]
    pub start: Start,
    pub filter: Option<Filter>,
    #[serde(default)]
    pub lower: f64,
    #[serde(default)]
    pub upper: f64,
    #[serde(default)]
    pub backwards: bool,
}

#[derive(PartialEq)]
pub(super) struct Criteria {
    filter: Filter,
    lower: f64,
    upper: f64,
    source: String,
    tag: String,
    section: Section,
    expected: i32,
}

impl Criteria {
    pub fn new(section: Section, mut filter: Filter, lower: f64, upper: f64) -> Self {
        let kind = match section {
            Section::Clipboard => Some(ItemKind::Clipboard),
            Section::Notes => Some(ItemKind::Note),
            Section::Conversations => Some(ItemKind::Conversation),
            Section::Recordings => Some(ItemKind::Recording),
            _ => filter.kind,
        };
        let expected = kind.map_or(0, |k| k as i32);
        let fields = andthen_browse_fields(expected);
        if !fields.availability {
            filter.online = 0;
        }
        if !fields.source {
            filter.source.clear();
        }
        if !fields.tags {
            filter.tag.clear();
        }
        Self {
            section,
            source: normalize(&filter.source),
            tag: normalize(&filter.tag),
            filter,
            lower,
            upper,
            expected,
        }
    }

    pub fn event_filter(&self) -> bool {
        self.filter.by_date || !self.source.is_empty()
    }

    fn query(&self) -> Query {
        Query {
            lower: self.lower,
            upper: self.upper,
            expected: self.expected,
            online: self.filter.online,
            favorites_only: self.filter.starred || self.section == Section::Favorites,
            images_only: self.section == Section::Images,
            by_date: self.filter.by_date,
            source: !self.source.is_empty(),
            tag: !self.tag.is_empty(),
            status: self.filter.status.is_some(),
        }
    }

    pub fn accepts(&self, event: &CopyRef) -> bool {
        self.query()
            .first_copy(&[Stamp {
                time: f64::from_bits(event.date.0),
                copy: true,
                source_match: event
                    .app
                    .as_deref()
                    .is_some_and(|v| normalize(v).contains(&self.source)),
            }])
            .is_some()
    }

    pub fn read(&self, mode: Mode, backwards: bool) -> Read {
        let query = self.query();
        Read {
            query,
            anchors: vec![],
            target: None,
            custom: None,
            needle: self.filter.query.trim().to_owned(),
            retained: self.filter.retained,
            status: self.filter.status.clone().unwrap_or_default(),
            limit: 0,
            filtered: self.event_filter()
                || query.tag
                || query.status
                || query.online != 0
                || query.favorites_only
                || query.images_only
                || self.filter.kind.is_some(),
            newer: mode == Mode::Newer,
            preview: mode == Mode::Preview,
            backwards,
            conversations: self.section == Section::Conversations,
        }
    }

    pub fn adapter(
        &self,
        store: Arc<Live>,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
        localize: LocalizeDate,
    ) -> Adapter {
        Adapter::Live {
            store,
            cancelled,
            source: self.source.clone(),
            tag: self.tag.clone(),
            localize: Some(localize),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_core::browse::navigation::DateBits;
    use serde_json::json;

    #[test]
    fn manual_source_survives_section_switches_but_not_an_excluding_filter() {
        let key = Uuid::from_u128(4);
        let event = Uuid::from_u128(8);
        let mut state = Navigation::default();
        let copy = CopyRef {
            id: key,
            event,
            date: DateBits(123f64.to_bits()),
            app: Some("Ｓafari".into()),
            url: None,
            format: None,
        };
        let command = json!({"op":"chooseSource","id":key,"copy":copy});
        let (_, change) = state.apply(command.to_string().as_bytes(), &[]).unwrap();
        assert_eq!(change, Change::Selection);
        for section in ["notes", "library"] {
            let command = json!({"op":"navigate","section":section,"current":{"count":100,"compact":false},"managed":true});
            let (reply, _) = state.apply(command.to_string().as_bytes(), &[]).unwrap();
            let wire: serde_json::Value = serde_json::from_slice(&reply).unwrap();
            assert_eq!(wire["copies"], json!([]));
            assert_eq!(state.copy_for(&key).is_some(), section == "library");
        }
        let mut criteria = Criteria::new(Section::Library,serde_json::from_value(json!({
            "query":"","source":"safari","tag":"","starred":false,"byDate":true,"start":0,"end":0,"online":0
        })).unwrap(),123.,124.);
        state.retain_copies(|c| criteria.accepts(c));
        let selected = state.copy_for(&key).unwrap();
        assert_eq!(selected.event, event);
        assert!(selected.url.is_none());
        criteria.upper = 123.;
        state.retain_copies(|c| criteria.accepts(c));
        assert!(state.copy_for(&key).is_none());
    }
}
