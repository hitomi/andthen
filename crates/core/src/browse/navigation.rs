//! A workspace owns a single navigator. Inactive sections never depend on
//! live UI objects. Only metadata, never thumbnails or copy payloads, is saved.
use super::{
    Cursor, SelectionAction,
    workflow::{self, Request},
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const PAGE: usize = 100;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Section {
    #[default]
    Library,
    Favorites,
    Images,
    Clipboard,
    Notes,
    Conversations,
    Recordings,
    FollowUps,
    Storage,
}

impl Section {
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
    const ALL: [Self; 9] = [
        Self::Library,
        Self::Favorites,
        Self::Images,
        Self::Clipboard,
        Self::Notes,
        Self::Conversations,
        Self::Recordings,
        Self::FollowUps,
        Self::Storage,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::Favorites => "favorites",
            Self::Images => "images",
            Self::Clipboard => "clipboard",
            Self::Notes => "notes",
            Self::Conversations => "conversations",
            Self::Recordings => "recordings",
            Self::FollowUps => "followUps",
            Self::Storage => "storage",
        }
    }
}

// Foundation Date is an exact IEEE-754 interval relative to 2001-01-01.
// Use its bits so a navigation round trip cannot change filter equality or
// which side of a local date boundary a copy lands on.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct DateBits(pub u64);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyRef {
    pub id: Uuid,
    pub event: Uuid,
    pub date: DateBits,
    pub app: Option<String>,
    pub url: Option<String>,
    pub format: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[repr(i32)]
pub enum ItemKind {
    Capture = 1,
    Clipboard,
    Note,
    Recording,
    Conversation,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Filter {
    pub query: String,
    pub source: String,
    pub tag: String,
    // The platform supplies its stable archived status value, never a
    // localized label. It is not interpreted by the navigation layer.
    pub status: Option<String>,
    pub kind: Option<ItemKind>,
    pub online: i32,
    pub starred: bool,
    #[serde(default)]
    pub retained: bool,
    pub by_date: bool,
    pub start: DateBits,
    pub end: DateBits,
}

#[derive(Default, Clone, Serialize, PartialEq, Eq, Debug)]
pub struct Selection {
    pub chosen: Vec<Uuid>,
    pub focus: Option<Uuid>,
    pub anchor: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    filter: Option<Filter>,
    compact: bool,
    #[serde(default)]
    copies: Vec<CopyRef>,
    #[serde(default)]
    chosen: Vec<Uuid>,
    anchor: Option<Uuid>,
    focus: Option<Uuid>,
    top: Option<Uuid>,
    count: usize,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            filter: None,
            compact: false,
            copies: vec![],
            chosen: vec![],
            anchor: None,
            focus: None,
            top: None,
            count: PAGE,
        }
    }
}

impl Filter {
    pub fn restricted(&self) -> bool {
        !self.source.is_empty()
            || !self.tag.is_empty()
            || self.status.is_some()
            || self.online != 0
            || self.kind.is_some()
            || self.retained
            || self.starred
            || self.by_date
    }
}

impl Snapshot {
    fn set_selection(&mut self, selection: Selection) {
        self.chosen = selection.chosen;
        self.focus = selection.focus;
        self.anchor = selection.anchor;
    }

    fn jump(&mut self, id: Uuid) {
        self.copies.retain(|entry| entry.id != id);
        self.filter = None;
        self.set_selection(Selection::single(Some(id)));
        self.top = None;
        self.count = PAGE;
    }

    fn remove(&mut self, deleted: &HashSet<Uuid>) {
        self.copies.retain(|entry| !deleted.contains(&entry.id));
        self.chosen.retain(|id| !deleted.contains(id));
        // A view can have no focus intentionally. If its focused record
        // was actually deleted, prefer the surviving range anchor. Selection
        // order is unspecified, so choose a deterministic fallback.
        if self.focus.is_some_and(|id| deleted.contains(&id)) {
            self.focus = self
                .anchor
                .filter(|id| self.chosen.contains(id))
                .or_else(|| self.chosen.iter().copied().min());
        }
        if self.anchor.is_some_and(|id| deleted.contains(&id)) {
            self.anchor = self.focus;
        }
        self.top = self.top.filter(|id| !deleted.contains(id));
    }
}

impl Selection {
    pub fn single(id: Option<Uuid>) -> Self {
        Self {
            chosen: id.into_iter().collect(),
            focus: id,
            anchor: id,
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Refresh,
    Filter,
    Newer,
    Older,
    Preview,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub mode: Mode,
    #[serde(default)]
    count: usize,
    #[serde(default)]
    more: bool,
    #[serde(default)]
    newer: bool,
    pub previewing: bool,
    #[serde(default)]
    same_filter: bool,
    focus: Option<Uuid>,
    pub top: Option<Uuid>,
    #[serde(default)]
    pub drafts: Vec<Uuid>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub ignored: bool,
    pub running: bool,
    pub generation: u64,
    pub limit: usize,
    pub reuse: bool,
    pub preserve: bool,
    pub target: Option<Uuid>,
    pub delay: usize,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    pub generation: u64,
    #[serde(skip)]
    success: bool,
    #[serde(skip)]
    page: usize,
    focus: Option<Uuid>,
    anchor: Option<Uuid>,
    pub preview: Option<Uuid>,
    pub destination: Option<Uuid>,
    pub old_first: Option<Uuid>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    chosen: Vec<Uuid>,
    pub current: bool,
    pub accepted: bool,
    count: usize,
    focus: Option<Uuid>,
    anchor: Option<Uuid>,
    pub preview: Option<Uuid>,
    replace_scroll: bool,
    scroll: Option<Uuid>,
    pub dismiss_info: bool,
}

impl Start {
    pub fn new(mode: Mode, previewing: bool) -> Self {
        Self {
            mode,
            previewing,
            ..Self::default()
        }
    }
}

impl Finished {
    pub fn new(generation: u64, preview: Option<Uuid>) -> Self {
        Self {
            generation,
            preview,
            ..Self::default()
        }
    }
}

impl Receipt {
    /// A managed page only returns host effects. The potentially large
    /// selection has already moved into Navigation before publication.
    pub fn presentation(&self) -> serde_json::Result<Vec<u8>> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Effects {
            current: bool,
            accepted: bool,
            preview: Option<Uuid>,
            replace_scroll: bool,
            scroll: Option<Uuid>,
            dismiss_info: bool,
        }
        serde_json::to_vec(&Effects {
            current: self.current,
            accepted: self.accepted,
            preview: self.preview,
            replace_scroll: self.replace_scroll,
            scroll: self.scroll,
            dismiss_info: self.dismiss_info,
        })
    }
}

#[derive(Default)]
pub struct Navigation {
    filter: Option<Filter>,
    compact: bool,
    section: Section,
    selection: Selection,
    copies: HashMap<Uuid, CopyRef>,
    source_version: u64,
    count: usize,
    memory: HashMap<Section, Snapshot>,
    destination: Option<Uuid>,
    request: Request,
    mode: Mode,
    target: Option<Uuid>,
}

impl Navigation {
    pub fn filter(&self) -> Option<&Filter> {
        self.filter.as_ref()
    }

    pub fn set_query(&mut self, text: String) -> bool {
        let Some(filter) = &mut self.filter else {
            return false;
        };
        filter.query = text;
        true
    }

    pub fn set_filter(&mut self, filter: Filter) {
        self.filter = Some(filter);
    }

    pub fn compact(&self) -> bool {
        self.compact
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn set_selection(&mut self, value: Selection) {
        self.selection = value;
    }

    pub fn cancel(&mut self) {
        self.request = workflow::request(self.request, 0, false, false, false, false, false);
    }

    fn navigate(&mut self, current: Snapshot, section: Section, id: Option<Uuid>) -> Snapshot {
        self.cancel();
        self.memory.insert(self.section, current);
        self.section = section;
        let mut next = self.memory.remove(&section).unwrap_or_default();
        if let Some(id) = id {
            next.jump(id);
        }
        self.destination = id.or(next.top).or(next.focus);
        next
    }

    fn delete(&mut self, mut current: Snapshot, rows: impl IntoIterator<Item = Uuid>) -> Snapshot {
        self.cancel();
        let deleted: HashSet<_> = rows.into_iter().collect();
        self.destination = self.destination.filter(|id| !deleted.contains(id));
        for saved in self.memory.values_mut() {
            saved.remove(&deleted);
        }
        current.remove(&deleted);
        current
    }

    pub fn section(&self) -> Section {
        self.section
    }

    pub fn running(&self) -> bool {
        self.request.running
    }

    pub fn copy_for(&self, id: &Uuid) -> Option<&CopyRef> {
        self.copies.get(id)
    }

    pub fn source_version(&self) -> u64 {
        self.source_version
    }

    pub fn set_copy(&mut self, id: Uuid, copy: Option<CopyRef>) {
        if let Some(copy) = copy {
            if copy.id != id || !f64::from_bits(copy.date.0).is_finite() {
                return;
            }
            self.copies.insert(id, copy);
        } else if self.copies.remove(&id).is_none() {
            return;
        }
        self.source_version = self.source_version.wrapping_add(1);
    }

    pub fn retain_copies(&mut self, keep: impl Fn(&CopyRef) -> bool) {
        let before = self.copies.len();
        self.copies.retain(|_, copy| keep(copy));
        if before != self.copies.len() {
            self.source_version = self.source_version.wrapping_add(1);
        }
    }

    /// Only UI facts (scroll position and preview visibility) come from the
    /// host. Pagination and the active limit follow the last accepted page.
    pub fn begin(&mut self, mut input: Start, more: bool, newer: bool, same_filter: bool) -> Plan {
        input.count = self.count.max(PAGE);
        input.more = more;
        input.newer = newer;
        input.same_filter = same_filter;
        let plan = self.start_current(input);
        if plan.running {
            self.count = plan.limit;
        }
        plan
    }

    pub fn start_current(&mut self, mut input: Start) -> Plan {
        input.focus = self.selection.focus;
        self.start(input)
    }

    pub fn start(&mut self, input: Start) -> Plan {
        use Mode::*;
        match input.mode {
            Older if self.request.running || !input.more || input.previewing => {
                return Plan {
                    ignored: true,
                    ..Plan::default()
                };
            }
            Newer if self.request.running || !input.newer => {
                return Plan {
                    ignored: true,
                    ..Plan::default()
                };
            }
            _ => {}
        }
        let reset = input.mode == Filter;
        let limit = match input.mode {
            Filter => PAGE,
            Older | Newer => input.count.saturating_add(PAGE),
            _ => input.count,
        };
        if reset {
            self.destination = None;
        }
        self.mode = input.mode;
        let active = !matches!(self.section, Section::Storage | Section::FollowUps);
        self.request = workflow::request(
            self.request,
            limit,
            active,
            self.mode == Preview,
            matches!(self.mode, Filter | Refresh),
            input.same_filter,
            reset,
        );
        self.target = input
            .focus
            .or(self.destination)
            .or(input.top.filter(|_| !reset))
            .filter(|id| !input.drafts.contains(id));
        Plan {
            ignored: false,
            running: self.request.running,
            generation: self.request.generation,
            limit: self.request.limit,
            reuse: self.request.reuse,
            preserve: self.request.preserve,
            target: self.target,
            delay: if reset { 130 } else { 0 },
        }
    }

    /// Resolve against the selection at delivery, including changes made
    /// while the query ran. An acknowledged read error has no page to adopt.
    pub fn finish_current<'a>(
        &mut self,
        mut input: Finished,
        page: Option<impl ExactSizeIterator<Item = &'a Uuid> + Clone>,
        drafts: &'a [[u8; 16]],
    ) -> Receipt {
        input.focus = self.selection.focus;
        input.anchor = self.selection.anchor;
        let success = page.is_some();
        let mut receipt = self.resolve_frame(input, page, drafts, None);
        if success && receipt.accepted {
            self.count = receipt.count;
            self.selection.chosen = std::mem::take(&mut receipt.chosen);
            self.selection.focus = receipt.focus;
            self.selection.anchor = receipt.anchor;
        }
        receipt
    }

    pub fn finish_frame<'a>(
        &mut self,
        input: Finished,
        page: Option<impl ExactSizeIterator<Item = &'a Uuid> + Clone>,
        drafts: &'a [[u8; 16]],
        selected: &[[u8; 16]],
    ) -> Receipt {
        self.resolve_frame(input, page, drafts, Some(selected))
    }

    /// A missing frame denotes a failed read. A successful empty frame may
    /// still have draft rows. No page-sized array of IDs crosses the ABI.
    fn resolve_frame<'a>(
        &mut self,
        mut input: Finished,
        page: Option<impl ExactSizeIterator<Item = &'a Uuid> + Clone>,
        drafts: &'a [[u8; 16]],
        selected: Option<&[[u8; 16]]>,
    ) -> Receipt {
        if !self.request.running || self.request.generation != input.generation {
            return Receipt::default();
        }
        let Some(page) = page else {
            input.success = false;
            input.page = 0;
            return self.finish(input, &[], &mut []);
        };
        input.success = true;
        input.page = page.len();
        let rows = page.chain(drafts.iter().map(Uuid::from_bytes_ref));
        let wanted: HashSet<_> = match selected {
            Some(ids) => ids.iter().map(Uuid::from_bytes_ref).collect(),
            None => self.selection.chosen.iter().collect(),
        };
        let mut mask: Vec<_> = rows
            .clone()
            .map(|id| u8::from(wanted.contains(id)))
            .collect();
        self.finish(input, rows, &mut mask)
    }

    fn finish<'a>(
        &mut self,
        input: Finished,
        rows: impl IntoIterator<Item = &'a Uuid> + Clone,
        chosen: &mut [u8],
    ) -> Receipt {
        if !self.request.running || self.request.generation != input.generation {
            return Receipt::default();
        }
        let same = self.target == input.focus && self.target == input.preview;
        let accepted = workflow::finish(&mut self.request, input.generation, same, input.success);
        let mut out = Receipt {
            current: true,
            accepted,
            ..Receipt::default()
        };
        if !accepted || !input.success {
            return out;
        }
        let visible = |candidate: Option<Uuid>| {
            candidate.filter(|id| rows.clone().into_iter().any(|r| r == id))
        };
        let index = |id: Option<Uuid>| {
            id.and_then(|id| rows.clone().into_iter().position(|r| *r == id))
                .unwrap_or(usize::MAX)
        };
        let mut cursor = Cursor {
            focus: index(input.focus),
            anchor: index(input.anchor),
        };
        out.preview = visible(input.preview);
        if self.mode == Mode::Preview
            && let Some(id) = visible(input.destination)
        {
            let dest = index(Some(id));
            chosen.fill(0);
            chosen[dest] = 1;
            cursor = Cursor::at(dest);
            out.preview = Some(id);
            out.replace_scroll = true;
            out.scroll = Some(id);
        }
        cursor = cursor.select(
            chosen,
            SelectionAction {
                page: input.page,
                target: usize::MAX,
                refresh: true,
                gallery: matches!(
                    self.section,
                    Section::Library | Section::Favorites | Section::Images
                ),
                had_focus: input.focus.is_some(),
                draft: false,
                shift: false,
                toggle: false,
            },
        );
        out.count = PAGE.max(input.page);
        for (i, (id, &marked)) in rows.clone().into_iter().zip(chosen.iter()).enumerate() {
            if i == cursor.focus {
                out.focus = Some(*id);
            }
            if i == cursor.anchor {
                out.anchor = Some(*id);
            }
            if marked != 0 {
                out.chosen.push(*id);
            }
        }
        if let Some(dest) = self.destination.take() {
            out.replace_scroll = true;
            out.scroll = visible(Some(dest)).or_else(|| visible(self.target));
        } else if self.mode == Mode::Filter {
            out.replace_scroll = true;
            out.scroll = out.focus;
        }
        if self.mode == Mode::Newer
            && let Some(first) = visible(input.old_first)
        {
            out.replace_scroll = true;
            out.scroll = Some(first);
        }
        out.dismiss_info = cursor.focus >= input.page || out.chosen.len() != 1;
        out
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Command {
    Source {
        id: Uuid,
    },
    ChooseSource {
        id: Uuid,
        copy: Option<CopyRef>,
    },
    Select {
        id: Option<Uuid>,
    },
    Visit {
        section: Section,
        id: Option<Uuid>,
    },
    Prune,
    Navigate {
        current: Snapshot,
        section: Section,
        id: Option<Uuid>,
        #[serde(default)]
        managed: bool,
    },
    Delete {
        current: Snapshot,
        #[serde(default)]
        managed: bool,
    },
    Start(Start),
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Selection,
    Navigate,
    Invalidate,
}

impl Navigation {
    /// The desktop keeps the active filter and layout here too. Only a
    /// section switch must restore the native calendar and filter bindings.
    pub fn visit(&mut self, section: Section, id: Option<Uuid>) {
        self.move_active(|nav, row| nav.navigate(row, section, id));
    }

    pub fn prune(&mut self, ids: &[Uuid]) {
        self.move_active(|nav, row| nav.delete(row, ids.iter().copied()));
    }

    fn move_active(&mut self, action: impl FnOnce(&mut Self, Snapshot) -> Snapshot) {
        let current = Snapshot {
            filter: self.filter.take(),
            compact: self.compact,
            ..Snapshot::default()
        };
        let next = self.swap_snapshot(current, action);
        self.filter = next.filter;
        self.compact = next.compact;
        self.selection = Selection {
            chosen: next.chosen,
            focus: next.focus,
            anchor: next.anchor,
        };
    }

    fn transition_active(
        &mut self,
        action: impl FnOnce(&mut Self, Snapshot) -> Snapshot,
        visiting: bool,
    ) -> serde_json::Result<Vec<u8>> {
        self.move_active(action);
        if !visiting {
            return serde_json::to_vec(&true);
        }
        #[derive(Serialize)]
        struct View {
            filter: Option<Filter>,
        }
        // Search is owned by the GPUI field. Only the calendar form is
        // needed by the platform for local day boundaries on section changes.
        let mut filter = self.filter.clone();
        if let Some(form) = &mut filter {
            form.query.clear();
        }
        serde_json::to_vec(&View { filter })
    }

    fn swap_snapshot(
        &mut self,
        mut current: Snapshot,
        update: impl FnOnce(&mut Self, Snapshot) -> Snapshot,
    ) -> Snapshot {
        current.set_selection(std::mem::take(&mut self.selection));
        current.copies = self.copies.drain().map(|(_, copy)| copy).collect();
        current.count = self.count.max(PAGE);
        let mut next = update(self, current);
        self.count = next.count;
        self.copies.extend(next.copies.drain(..).map(|c| (c.id, c)));
        self.source_version = self.source_version.wrapping_add(1);
        next
    }

    // Synchronous readers still own an editable snapshot.
    fn transition(
        &mut self,
        current: Snapshot,
        managed: bool,
        update: impl FnOnce(&mut Self, Snapshot) -> Snapshot,
    ) -> serde_json::Result<Vec<u8>> {
        let next = if managed {
            self.swap_snapshot(current, update)
        } else {
            update(self, current)
        };
        let data = serde_json::to_vec(&next);
        if managed {
            self.selection = Selection {
                chosen: next.chosen,
                focus: next.focus,
                anchor: next.anchor,
            };
        }
        data
    }

    /// Synchronous readers and the desktop queue share one generation
    /// and section history. Only a section change discards the current page.
    pub fn apply(&mut self, input: &[u8], rows: &[Uuid]) -> serde_json::Result<(Vec<u8>, Change)> {
        self.apply_with_prune(input, rows, || None)
    }

    /// The committed removal is borrowed only while pruning its IDs.
    /// A missing transaction must never be interpreted as a successful clear.
    pub fn apply_with_prune(
        &mut self,
        input: &[u8],
        rows: &[Uuid],
        committed: impl FnOnce() -> Option<std::rc::Rc<Vec<[u8; 16]>>>,
    ) -> serde_json::Result<(Vec<u8>, Change)> {
        let command: Command = serde_json::from_slice(input)?;
        let changed = match command {
            Command::Select { .. } | Command::Source { .. } | Command::ChooseSource { .. } => {
                Change::Selection
            }
            Command::Navigate { .. } | Command::Visit { .. } => Change::Navigate,
            _ => Change::Invalidate,
        };
        let data = match command {
            Command::Source { id } => serde_json::to_vec(&self.copy_for(&id)),
            Command::ChooseSource { id, copy } => {
                self.set_copy(id, copy);
                serde_json::to_vec(&true)
            }
            Command::Select { id } => {
                self.set_selection(Selection::single(id));
                serde_json::to_vec(self.selection())
            }
            Command::Visit { section, id } => {
                self.transition_active(|nav, row| nav.navigate(row, section, id), true)
            }
            Command::Prune if rows.is_empty() => {
                let keys = committed().ok_or_else(|| {
                    <serde_json::Error as serde::de::Error>::custom("no committed removal")
                })?;
                self.transition_active(
                    |nav, row| nav.delete(row, keys.iter().copied().map(Uuid::from_bytes)),
                    false,
                )
            }
            Command::Prune => {
                self.transition_active(|nav, row| nav.delete(row, rows.iter().copied()), false)
            }
            Command::Navigate {
                current,
                section,
                id,
                managed,
            } => self.transition(current, managed, |nav, row| nav.navigate(row, section, id)),
            Command::Delete { current, managed } => {
                self.transition(current, managed, |nav, row| {
                    nav.delete(row, rows.iter().copied())
                })
            }
            Command::Start(input) => serde_json::to_vec(&self.start(input)),
            Command::Cancel => {
                self.cancel();
                serde_json::to_vec(&true)
            }
        }?;
        Ok((data, changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }
    fn start(mode: Mode) -> Start {
        Start {
            mode,
            count: 100,
            more: true,
            newer: true,
            previewing: false,
            same_filter: true,
            focus: Some(id(2)),
            top: Some(id(1)),
            drafts: vec![],
        }
    }
    fn finish(generation: u64) -> Finished {
        Finished {
            generation,
            success: true,
            page: 2,
            focus: Some(id(2)),
            anchor: Some(id(1)),
            preview: None,
            destination: None,
            old_first: None,
        }
    }
    fn snapshot() -> Snapshot {
        Snapshot {
            compact: true,
            count: 201,
            filter: Some(Filter {
                query: "encoded".into(),
                source: "来源".into(),
                tag: "标签".into(),
                status: None,
                kind: Some(ItemKind::Clipboard),
                online: 0,
                starred: false,
                retained: false,
                by_date: true,
                start: DateBits(1f64.to_bits()),
                end: DateBits(2f64.to_bits()),
            }),
            copies: vec![CopyRef {
                id: id(1),
                event: id(10),
                date: DateBits(1.2345678901234567f64.to_bits()),
                app: Some("浏览器".into()),
                url: None,
                format: Some("原格式".into()),
            }],
            chosen: vec![id(1), id(2)],
            focus: Some(id(2)),
            anchor: Some(id(1)),
            top: Some(id(1)),
        }
    }

    #[test]
    fn desktop_restores_filters_and_prunes_inactive_selection_without_exporting_ids() {
        let mut nav = Navigation::default();
        let original = snapshot().filter.unwrap();
        nav.set_filter(original.clone());
        nav.set_compact(true);
        nav.set_selection(Selection {
            chosen: vec![id(1), id(2)],
            anchor: Some(id(1)),
            focus: Some(id(2)),
        });
        let notes = br#"{"op":"visit","section":"notes"}"#;
        nav.apply_with_prune(notes, &[], || panic!("not deleting"))
            .unwrap();
        assert!(nav.filter().is_none());
        let prune = br#"{"op":"prune"}"#;
        assert!(nav.apply(prune, &[]).is_err());
        nav.apply_with_prune(prune, &[], || {
            Some(std::rc::Rc::new(vec![id(2).into_bytes()]))
        })
        .unwrap();
        let (wire, _) = nav
            .apply(br#"{"op":"visit","section":"library"}"#, &[])
            .unwrap();
        let view: serde_json::Value = serde_json::from_slice(&wire).unwrap();
        assert!(nav.compact());
        assert!(nav.filter() == Some(&original));
        assert_eq!(view["filter"]["source"], original.source);
        assert_eq!(view["filter"]["query"], "");
        assert!(view.get("chosen").is_none() && view.get("focus").is_none());
        assert_eq!(nav.selection(), &Selection::single(Some(id(1))));
        let query = nav.start_current(start(Mode::Refresh));
        let receipt =
            nav.finish_current(finish(query.generation), Some([id(1), id(3)].iter()), &[]);
        let effects: serde_json::Value =
            serde_json::from_slice(&receipt.presentation().unwrap()).unwrap();
        assert_eq!(effects["accepted"], true);
        for key in ["chosen", "focus", "anchor", "count"] {
            assert!(effects.get(key).is_none());
        }
        assert_eq!(nav.selection(), &Selection::single(Some(id(1))));
    }

    #[test]
    fn managed_navigation_and_delete_use_the_owned_selection() {
        let mut nav = Navigation::default();
        nav.set_selection(Selection {
            chosen: vec![id(4), id(5)],
            anchor: Some(id(4)),
            focus: Some(id(5)),
        });
        let switch = json!({"op":"navigate","section":"notes","managed":true,
            "current":snapshot(),"id":id(9)});
        let (_, effect) = nav.apply(switch.to_string().as_bytes(), &[]).unwrap();
        assert_eq!(effect, Change::Navigate);
        assert_eq!(nav.selection(), &Selection::single(Some(id(9))));

        let metadata = json!({"compact":false,"copies":[],"count":100});
        let delete = json!({"op":"delete","managed":true,"current":metadata});
        let (reply, effect) = nav
            .apply(delete.to_string().as_bytes(), &[id(5), id(9)])
            .unwrap();
        assert_eq!(effect, Change::Invalidate);
        assert!(
            serde_json::from_slice::<Snapshot>(&reply)
                .unwrap()
                .chosen
                .is_empty()
        );
        assert_eq!(nav.selection(), &Selection::default());

        let back = json!({"op":"navigate","section":"library","managed":true,"current":metadata});
        let (reply, _) = nav.apply(back.to_string().as_bytes(), &[]).unwrap();
        let restored: Snapshot = serde_json::from_slice(&reply).unwrap();
        assert_eq!(restored.chosen, [id(4)]);
        assert_eq!(nav.selection(), &Selection::single(Some(id(4))));
        let legacy = json!({"op":"delete","current":snapshot()});
        let (reply, _) = nav.apply(legacy.to_string().as_bytes(), &[id(1)]).unwrap();
        assert_eq!(
            serde_json::from_slice::<Snapshot>(&reply).unwrap().chosen,
            [id(2)]
        );
    }

    #[test]
    fn read_adopts_the_latest_selection_only_on_success() {
        let mut nav = Navigation::default();
        let select = |value| json!({"op":"select","id":id(value)}).to_string();
        nav.apply(select(1).as_bytes(), &[]).unwrap();
        let older = nav.start_current(start(Mode::Refresh));
        assert_eq!(older.target, Some(id(1)));
        let newer = nav.start_current(start(Mode::Refresh));
        let (wire, effect) = nav.apply(select(3).as_bytes(), &[]).unwrap();
        assert_eq!(effect, Change::Selection);
        assert_eq!(wire, serde_json::to_vec(nav.selection()).unwrap());
        let ids = [id(1), id(2)];
        assert!(
            !nav.finish_current(finish(older.generation), Some(ids.iter()), &[])
                .current
        );
        assert_eq!(nav.selection(), &Selection::single(Some(id(3))));
        let kept = nav.finish_current(
            finish(newer.generation),
            Some(ids.iter()),
            &[id(3).into_bytes()],
        );
        assert!(kept.accepted);
        assert_eq!(kept.focus, Some(id(3)));

        let failed = nav.start_current(start(Mode::Refresh));
        nav.finish_current(
            finish(failed.generation),
            None::<std::slice::Iter<'_, Uuid>>,
            &[],
        );
        assert_eq!(nav.selection(), &Selection::single(Some(id(3))));
        let empty = nav.start_current(start(Mode::Refresh));
        nav.finish_current(finish(empty.generation), Some(ids[..0].iter()), &[]);
        assert_eq!(nav.selection(), &Selection::default());
        nav.apply(select(1).as_bytes(), &[]).unwrap();
        nav.apply(br#"{"op":"select"}"#, &[]).unwrap();
        assert_eq!(nav.selection(), &Selection::default());
    }

    #[test]
    fn restore_and_jump_have_different_filter_and_scroll_rules() {
        let mut nav = Navigation::default();
        let storage = nav.navigate(snapshot(), Section::Storage, None);
        assert!(!nav.start(start(Mode::Refresh)).running);
        let restored = nav.navigate(storage, Section::Library, None);
        assert_eq!(restored.count, 201);
        assert_eq!(
            restored.filter.as_ref().map(|filter| filter.query.as_str()),
            Some("encoded")
        );
        let token = nav.start(start(Mode::Refresh)).generation;
        let reply = nav.finish(finish(token), &[id(1), id(2)], &mut [1, 1]);
        assert_eq!(reply.scroll, Some(id(1)));
        assert_eq!(reply.focus, Some(id(2)));
        assert!(reply.dismiss_info);
        let jumped = nav.navigate(restored, Section::Library, Some(id(1)));
        assert_eq!(jumped.focus, Some(id(1)));
        assert!(jumped.filter.is_none() && jumped.compact && jumped.copies.is_empty());
        assert_eq!(jumped.count, PAGE);
    }

    #[test]
    fn deletion_prunes_saved_sections_and_invalidates_outstanding_results() {
        let mut nav = Navigation::default();
        nav.navigate(snapshot(), Section::Clipboard, None);
        let token = nav.start(start(Mode::Refresh)).generation;
        let current = nav.delete(snapshot(), [id(1)]);
        assert!(current.top.is_none() && current.copies.is_empty());
        assert!(
            !nav.finish(finish(token), &[id(1), id(2)], &mut [1, 1])
                .current
        );
        let restored = nav.navigate(current, Section::Library, None);
        assert_eq!(restored.chosen, vec![id(2)]);
        assert_eq!(restored.anchor, Some(id(2)));
        assert!(restored.copies.is_empty() && restored.top.is_none());
    }

    #[test]
    fn filter_supersedes_a_page_and_preview_cannot_move_a_different_selection() {
        let mut nav = Navigation::default();
        let old = nav.start(start(Mode::Older));
        assert!(old.reuse && old.limit == 200);
        assert!(nav.start(start(Mode::Newer)).ignored);
        let fresh = nav.start(start(Mode::Filter));
        assert!(!fresh.reuse && !fresh.preserve && fresh.delay == 130);
        let ids = [id(2), id(3)];
        let mut selected = [1, 0];
        assert!(
            !nav.finish(finish(old.generation), &ids, &mut selected)
                .current
        );
        assert_eq!(
            nav.finish(finish(fresh.generation), &ids, &mut selected)
                .scroll,
            Some(id(2))
        );
        let token = nav.start(start(Mode::Preview)).generation;
        let reply = nav.finish(
            Finished {
                preview: Some(id(3)),
                destination: Some(id(3)),
                ..finish(token)
            },
            &ids,
            &mut selected,
        );
        assert!(reply.current && !reply.accepted);
        assert_eq!(selected, [1, 0]);
        let token = nav.start(start(Mode::Preview)).generation;
        let reply = nav.finish(
            Finished {
                preview: Some(id(2)),
                destination: Some(id(3)),
                ..finish(token)
            },
            &ids,
            &mut selected,
        );
        assert_eq!(reply.scroll, Some(id(3)));
        assert_eq!(selected, [0, 1]);
    }

    #[test]
    fn saved_section_preserves_timestamps_and_refuses_clipboard_payloads() {
        let mut saved = snapshot();
        let time = (-126_230_400.000_000_01_f64).to_bits();
        saved.copies[0].date = DateBits(time);
        let filter = saved.filter.as_mut().unwrap();
        filter.start = DateBits(time);
        filter.query = "資料\0e\u{301}".into();
        let mut value = serde_json::to_value(saved).unwrap();
        assert_eq!(value["filter"]["start"], time);
        assert_eq!(value["copies"][0]["date"], time);
        assert!(value["copies"][0].get("payload").is_none());
        let decoded: Snapshot = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            decoded.filter.unwrap().query.as_bytes(),
            "資料\0e\u{301}".as_bytes()
        );
        assert_eq!(decoded.copies[0].date.0, time);
        value["copies"][0]["payload"] = json!("not allowed");
        assert!(serde_json::from_value::<Snapshot>(value).is_err());
    }

    #[test]
    fn frame_joins_drafts_without_promoting_them_to_record_rows() {
        let mut nav = Navigation::default();
        nav.navigate(snapshot(), Section::Conversations, None);
        let rows = [id(1), id(2)];
        let drafts = [id(3).into_bytes()];
        let chosen = [id(2).into_bytes(), id(3).into_bytes(), id(4).into_bytes()];
        let generation = nav.start(start(Mode::Refresh)).generation;
        let reply = nav.finish_frame(finish(generation), Some(rows.iter()), &drafts, &chosen);
        assert!(reply.accepted && reply.dismiss_info);
        assert_eq!(reply.focus, Some(id(2)));
        assert_eq!(reply.chosen, [id(2), id(3)]);
        assert!(
            !nav.finish_frame(finish(generation), Some(rows.iter()), &drafts, &chosen)
                .current
        );

        let generation = nav.start(start(Mode::Refresh)).generation;
        let reply = nav.finish_frame(finish(generation), Some(rows[..0].iter()), &drafts, &chosen);
        assert_eq!(reply.focus, Some(id(3)));
        assert_eq!(reply.chosen, [id(3)]);
        assert!(reply.dismiss_info);
        let generation = nav.start(start(Mode::Refresh)).generation;
        let failed = nav.finish_frame(
            finish(generation),
            None::<std::slice::Iter<'_, Uuid>>,
            &drafts,
            &chosen,
        );
        assert!(failed.current && failed.accepted && failed.chosen.is_empty());
    }

    #[test]
    fn navigation_commands_accept_omitted_optional_fields() {
        let parse = |value| serde_json::from_value::<Command>(value).unwrap();
        parse(json!({"op":"navigate","section":"followUps","current":snapshot()}));
        parse(
            json!({"op":"start","mode":"refresh","sameFilter":true,"drafts":[],"count":100,
                     "newer":false,"more":false,"previewing":false}),
        );
        serde_json::from_value::<Finished>(json!({"generation":1})).unwrap();
        parse(json!({"op":"cancel"}));
    }
}
