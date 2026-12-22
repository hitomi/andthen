//! The filter panel edits a section's live query. Menus carry a local ticket,
//! independently of the catalog revision used to acknowledge a queued edit.
//! Keep dates as civil days: the platform reading the page applies its local
//! calendar, including DST transitions. Search is owned by the search field.
use andthen_core::browse::{FilterFields, andthen_browse_fields};
use serde::{Deserialize, Serialize};

const KINDS: [&str; 5] = ["capture", "clipboard", "note", "recording", "conversation"];
pub const STATUSES: [&str; 5] = ["生成中", "已完成", "已停止", "失败", "已中断"];

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Values {
    pub source: String,
    pub tag: String,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub online: u8,
    pub starred: bool,
    #[serde(default)]
    pub retained: bool,
    pub by_date: bool,
    pub start: String,
    pub end: String,
}

#[derive(Default, Deserialize)]
pub struct Seed {
    pub(crate) scope: String,
    pub(crate) revision: u64,
    pub(crate) today: String,
    pub(crate) values: Values,
}

#[derive(Serialize)]
pub struct Update<'a> {
    pub scope: &'a str,
    pub revision: u64,
    pub values: &'a Values,
}

#[derive(Default)]
pub struct Session {
    section: String,
    state: Seed,
    ticket: u64,
    visible: bool,
}

pub struct Fields {
    pub kinds: &'static [&'static str],
    pub support: FilterFields,
    pub status: bool,
    pub entry: bool,
}

fn valid_day(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
    {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        value[..4].parse::<i32>(),
        value[5..7].parse::<u8>(),
        value[8..].parse::<u8>(),
    ) else {
        return false;
    };
    let Ok(month) = time::Month::try_from(month) else {
        return false;
    };
    year > 0 && time::Date::from_calendar_date(year, month, day).is_ok()
}

impl Session {
    pub fn section(&self) -> &str {
        &self.section
    }
    pub fn values(&self) -> &Values {
        &self.state.values
    }
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub fn ticket(&self) -> u64 {
        self.ticket
    }

    pub fn sync(&mut self, section: &str, seed: Seed) -> bool {
        // A catalog refresh omits the seed while the editor is authoritative.
        if self.section == section && seed.scope.is_empty() {
            return false;
        }
        if self.section != section || self.state.scope != seed.scope {
            self.visible = false;
            self.section = section.to_owned();
        } else if seed.revision < self.state.revision
            || (seed.revision == self.state.revision
                && seed.today == self.state.today
                && seed.values == self.state.values)
        {
            return false;
        }
        self.state = seed;
        true
    }

    pub fn open(&mut self) -> bool {
        if self.state.scope.is_empty()
            || !matches!(
                self.section.as_str(),
                "library"
                    | "favorites"
                    | "images"
                    | "clipboard"
                    | "notes"
                    | "recordings"
                    | "conversations"
            )
        {
            return false;
        }
        self.ticket = self.ticket.wrapping_add(1);
        self.visible = true;
        true
    }

    pub fn close(&mut self, ticket: u64) -> bool {
        if !self.visible || self.ticket != ticket {
            return false;
        }
        self.visible = false;
        true
    }

    pub fn fields(&self) -> Fields {
        let (kinds, fixed): (&[&str], Option<&str>) = match self.section.as_str() {
            "library" | "favorites" => (&KINDS, None),
            "images" => (&KINDS[..2], None),
            "notes" => (&[], Some("note")),
            "recordings" => (&[], Some("recording")),
            "conversations" => (&[], Some("conversation")),
            "clipboard" => (&[], Some("clipboard")),
            _ => (&[], None),
        };
        let kind = fixed.or(self.state.values.kind.as_deref());
        let code = kind
            .and_then(|s| KINDS.iter().position(|k| *k == s))
            .map_or(0, |n| n as i32 + 1);
        Fields {
            kinds,
            support: andthen_browse_fields(code),
            status: self.section == "conversations",
            entry: kind == Some("conversation"),
        }
    }

    pub fn edit(&mut self, ticket: u64, op: &str, value: &str) -> Option<Update<'_>> {
        if !self.visible || self.ticket != ticket {
            return None;
        }
        let fields = self.fields();
        let mut next = self.state.values.clone();
        match op {
            "filters.reset" => {
                self.ticket = self.ticket.wrapping_add(1);
                next = Values {
                    start: self.state.today.clone(),
                    end: self.state.today.clone(),
                    ..Values::default()
                };
            }
            "filters.kind"
                if !fields.kinds.is_empty()
                    && (value.is_empty() || fields.kinds.contains(&value)) =>
            {
                next.kind = (!value.is_empty()).then(|| value.to_owned());
                let code = KINDS
                    .iter()
                    .position(|k| *k == value)
                    .map_or(0, |n| n as i32 + 1);
                let allow = andthen_browse_fields(code);
                if !allow.source {
                    next.source.clear();
                }
                if !allow.tags {
                    next.tag.clear();
                }
                if !allow.availability {
                    next.online = 0;
                }
            }
            "filters.source" if fields.support.source => next.source = value.into(),
            "filters.tag" if fields.support.tags => next.tag = value.into(),
            "filters.status"
                if fields.status && (value.is_empty() || STATUSES.contains(&value)) =>
            {
                next.status = (!value.is_empty()).then(|| value.to_owned())
            }
            "filters.online" if fields.support.availability => {
                next.online = value.parse().ok().filter(|n| *n <= 2)?
            }
            "filters.retained" if matches!(value, "0" | "1") => next.retained = value == "1",
            "filters.starred" if matches!(value, "0" | "1") => next.starred = value == "1",
            "filters.date" if matches!(value, "0" | "1") => next.by_date = value == "1",
            "filters.start" | "filters.end" if next.by_date && valid_day(value) => {
                if op == "filters.start" {
                    next.start = value.into();
                } else {
                    next.end = value.into();
                }
                if next.end < next.start {
                    next.end.clone_from(&next.start);
                }
            }
            _ => return None,
        }
        if next == self.state.values {
            return None;
        }
        self.state.revision = self.state.revision.checked_add(1)?;
        self.state.values = next;
        Some(Update {
            scope: &self.state.scope,
            revision: self.state.revision,
            values: &self.state.values,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> Seed {
        Seed {
            scope: "scope".into(),
            today: "2026-04-01".into(),
            values: Values {
                start: "2024-03-09".into(),
                end: "2024-03-10".into(),
                tag: "插画".into(),
                by_date: true,
                ..Values::default()
            },
            ..Seed::default()
        }
    }
    fn open(section: &str) -> Session {
        let mut s = Session::default();
        s.sync(section, seed());
        assert!(s.open());
        s
    }

    #[test]
    fn filters_reject_old_menus_hidden_fields_and_out_of_range_modes() {
        let mut s = open("images");
        assert_eq!(s.fields().kinds, ["capture", "clipboard"]);
        assert!(s.fields().support.clipboard);
        let ticket = s.ticket();
        for (key, value) in [
            ("filters.start", ""),
            ("filters.kind", "note"),
            ("filters.status", "已完成"),
            ("filters.online", "3"),
        ] {
            assert!(s.edit(ticket, key, value).is_none());
        }
        s.edit(ticket, "filters.reset", "").unwrap();
        assert!(!s.values().by_date);
        assert_eq!(s.values().start, "2026-04-01");
        assert_eq!(s.values().tag, "");
        assert!(s.edit(ticket, "filters.reset", "").is_none());
        let current = s.ticket();
        s.sync("notes", seed());
        assert!(!s.visible());
        assert!(s.open());
        assert!(!s.fields().support.source);
        assert!(s.edit(s.ticket(), "filters.source", "app").is_none());
        assert!(!s.close(current));
        assert!(s.close(s.ticket()));
    }

    #[test]
    fn stale_acknowledgements_never_rewind_composed_text_or_restore_hidden_fields() {
        let mut s = open("library");
        let t = s.ticket();
        assert_eq!(s.edit(t, "filters.source", "终端").unwrap().revision, 1);
        s.sync("library", seed());
        s.sync("library", Seed::default());
        assert_eq!(s.values().source, "终端");
        s.edit(t, "filters.online", "2").unwrap();
        s.edit(t, "filters.kind", "recording").unwrap();
        assert_eq!(s.values().online, 0);
        assert_eq!(s.values().source, "");
        assert_eq!(s.values().tag, "");
        assert!(s.edit(t, "filters.tag", "标签").is_none());
        s.sync(
            "library",
            Seed {
                scope: "replacement".into(),
                ..seed()
            },
        );
        assert!(!s.visible());
        assert!(s.edit(t, "filters.starred", "1").is_none());
    }

    #[test]
    fn civil_dates_remain_ordered_and_search_is_not_part_of_an_edit() {
        let mut s = open("conversations");
        let t = s.ticket();
        assert!(s.fields().status && s.fields().entry);
        assert!(s.edit(t, "filters.status", "Complete").is_none());
        s.edit(t, "filters.status", "已完成").unwrap();
        for day in [
            "2024-02-30",
            "2023-02-29",
            "2024-+2-06",
            "2024-01-02T12:00:00Z",
        ] {
            assert!(s.edit(t, "filters.start", day).is_none());
        }
        let result = s.edit(t, "filters.start", "2024-03-11").unwrap();
        let json = serde_json::to_value(result).unwrap();
        assert_eq!(json["values"]["status"], "已完成");
        assert_eq!(json["values"]["end"], "2024-03-11");
        assert!(json["values"].get("query").is_none());
        assert!(s.edit(t, "filters.end", "2024-03-10").is_none());
        assert!(s.edit(t, "filters.start", "2024-02-29").is_some());
    }
}
