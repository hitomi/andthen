//! Video identity and relink decisions on immutable catalog rows.

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Stale,
    Match,
    Exhausted,
    Rename,
    KeepTitle,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Plan {
    pub version: i64,
    pub action: Action,
}

#[derive(PartialEq)]
pub struct Identity<'a> {
    pub id: [u8; 16],
    pub version: i64,
    pub created: f64,
    pub path: &'a str,
    pub recording: bool,
}

pub fn evaluate(expected: Identity<'_>, actual: Identity<'_>, names: Option<(&str, &str)>) -> Plan {
    use unicode_normalization::UnicodeNormalization;
    let stale = Plan {
        version: actual.version,
        action: Action::Stale,
    };
    if expected != actual {
        return stale;
    }
    let Some((title, name)) = names else {
        return Plan {
            version: actual.version,
            action: Action::Match,
        };
    };
    if !actual.recording {
        return stale;
    }
    let Some(version) = actual.version.checked_add(1) else {
        return Plan {
            version: actual.version,
            action: Action::Exhausted,
        };
    };
    let action = if title == name || title.nfd().eq(name.nfd()) {
        Action::Rename
    } else {
        Action::KeepTitle
    };
    Plan { version, action }
}
