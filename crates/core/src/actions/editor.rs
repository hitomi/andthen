//! Decisions shared by follow-up editors. The host lends identities and
//! editing state, never the code, prompt body or credentials.
use serde::Deserialize;
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize)]
pub struct Toolbar {
    pub ids: Vec<String>,
    pub count: usize,
    pub index: usize,
    pub pinned: Option<bool>,
    pub step: Option<isize>,
}

impl Toolbar {
    pub fn revise(mut self) -> Option<Vec<String>> {
        if self.count > self.ids.len() || self.index >= self.ids.len() {
            return None;
        }
        match (self.pinned, self.step) {
            (Some(true), None) if self.index >= self.count => {
                self.ids.swap(self.count, self.index);
                self.count += 1;
            }
            (Some(false), None) if self.index < self.count => {
                self.ids.remove(self.index);
                self.count -= 1;
            }
            (None, Some(delta)) if self.index < self.count && delta != 0 => {
                let target = self.index.checked_add_signed(delta)?;
                if target >= self.count {
                    return None;
                }
                self.ids.swap(self.index, target);
            }
            _ => return None,
        }
        self.ids.truncate(self.count);
        Some(self.ids)
    }
}

pub fn duplicate_name(base: String, names: Vec<String>) -> String {
    let used: HashSet<_> = names
        .into_iter()
        .map(|name| name.nfc().collect::<String>())
        .collect();
    let mut name = base.clone();
    let mut suffix = 1;
    while used.contains(&name.nfc().collect::<String>()) {
        suffix += 1;
        name = format!("{base} {suffix}");
    }
    name
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Draft {
    present: bool,
    script: bool,
    saved_before: bool,
    persisted: bool,
    changed_elsewhere: bool,
    dirty: bool,
    composing: bool,
    deciding: bool,
}

#[derive(Debug, PartialEq)]
#[repr(C)]
pub struct Plan {
    load_first: bool,
    refresh_script: bool,
    blocked: bool,
    ask_to_save: bool,
    can_duplicate: bool,
    can_cancel_draft: bool,
}
pub fn andthen_draft_plan(draft: Draft) -> Plan {
    let blocked = draft.deciding || draft.composing;
    let synchronize = draft.script && !draft.dirty && !blocked;
    Plan {
        load_first: !blocked
            && (!draft.present || (synchronize && draft.saved_before && !draft.persisted)),
        refresh_script: synchronize && draft.persisted && draft.changed_elsewhere,
        blocked,
        ask_to_save: !blocked && draft.dirty && draft.present,
        can_duplicate: !blocked && !draft.dirty && draft.persisted,
        can_cancel_draft: !blocked && !draft.persisted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_to_another_editor_never_replace_composing_or_dirty_content() {
        let mut state = Draft {
            present: true,
            script: true,
            saved_before: true,
            changed_elsewhere: true,
            persisted: true,
            ..Default::default()
        };
        assert!(andthen_draft_plan(state).refresh_script);
        state.composing = true;
        assert!(!andthen_draft_plan(state).refresh_script);
        state.composing = false;
        state.persisted = false;
        state.dirty = true;
        let plan = andthen_draft_plan(state);
        assert!(plan.ask_to_save && !plan.load_first);
        state.dirty = false;
        assert!(andthen_draft_plan(state).load_first);
    }
    #[test]
    fn order_and_names_span_both_action_types() {
        let make = |index, pinned, step| Toolbar {
            ids: vec!["ai".into(), "js".into(), "other".into()],
            count: 2,
            index,
            pinned,
            step,
        };
        assert_eq!(make(1, None, Some(-1)).revise().unwrap(), ["js", "ai"]);
        assert_eq!(make(0, Some(false), None).revise().unwrap(), ["js"]);
        assert_eq!(
            make(2, Some(true), None).revise().unwrap(),
            ["ai", "js", "other"]
        );
        assert!(make(0, None, Some(-1)).revise().is_none());
        assert_eq!(
            duplicate_name("é".into(), vec!["e\u{301}".into(), "é 2".into()]),
            "é 3"
        );
    }
}
