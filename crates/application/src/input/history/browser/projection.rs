use super::*;

pub struct Item {
    pub key: String,
    pub revision: i64,
    pub frame: Option<u64>,
    pub format: &'static str,
    pub drag: String,
}

pub struct Projection {
    pub rows: Vec<Item>,
    pub active: Option<Item>,
    pub preview: Option<String>,
    pub queue: Option<Vec<Item>>,
    pub category: String,
    pub query: String,
    pub blocked: bool,
    pub pending: bool,
    pub more: bool,
    pub previous: bool,
    pub searching: bool,
    pub serial: usize,
    pub focus: usize,
    pub issue: i32,
}

pub(super) fn key(entry: Entry) -> String {
    let event = if entry.has_event {
        Uuid::from_bytes(entry.event)
    } else {
        Uuid::nil()
    };
    format!(
        "{}/{}/{}/{}",
        Uuid::from_bytes(entry.id),
        entry.version,
        event,
        format(entry)
    )
}
fn format(entry: Entry) -> &'static str {
    if entry.plain {
        "plain"
    } else if entry.original {
        "original"
    } else {
        ""
    }
}
impl Item {
    fn new(entry: Entry, frame: Option<u64>, drag: String) -> Self {
        Self {
            key: key(entry),
            revision: entry.version,
            frame,
            format: format(entry),
            drag,
        }
    }
}
impl Browser {
    pub(super) fn drag(&self, entry: Entry) -> String {
        format!(
            "{}/{}/{}",
            self.owner,
            self.book.revision(),
            Uuid::from_bytes(entry.id)
        )
    }
    pub(super) fn preview_key(&self) -> Option<String> {
        let p = self.preview.as_ref()?;
        Some(format!("{}/{}", p.token, key(self.plan(p))))
    }
    pub(super) fn row(&self, index: usize) -> &Card {
        let card = &self.cards[index];
        self.preview
            .as_ref()
            .filter(|p| p.entry.id == card.entry.id && p.entry.version == card.entry.version)
            .unwrap_or(card)
    }
    pub(super) fn cache_captions(&mut self) {
        let entries = self.book.selection().unwrap_or_default();
        let wanted: HashMap<_, _> = entries.iter().map(|e| (e.id, *e)).collect();
        self.captions
            .retain(|id, card| wanted.get(id) == Some(&card.entry));
        if wanted.is_empty() {
            return;
        }
        let visible: HashSet<_> = self.cards.iter().map(|c| c.entry.id).collect();
        for (id, entry) in wanted {
            if !visible.contains(&id)
                && !self.captions.contains_key(&id)
                && let Ok(frame) = load::caption(self.session, entry)
            {
                self.captions.insert(id, Card::new((entry, frame)));
            }
        }
    }
    pub fn project(&self) -> Projection {
        let mut visible = HashMap::new();
        let rows = (0..self.cards.len())
            .map(|i| {
                let card = self.row(i);
                visible.insert(card.entry.id, card);
                Item::new(self.plan(card), Some(card.token), String::new())
            })
            .collect();
        let active = self
            .detail()
            .map(|c| Item::new(self.plan(c), Some(c.token), String::new()));
        let queue = self.book.selection().map(|entries| {
            entries
                .iter()
                .map(|&e| {
                    let token = visible
                        .get(&e.id)
                        .copied()
                        .or_else(|| self.captions.get(&e.id))
                        .filter(|c| c.entry.version == e.version)
                        .map(|c| c.token);
                    Item::new(e, token, self.drag(e))
                })
                .collect()
        });
        Projection {
            rows,
            active,
            preview: self.preview_key(),
            queue,
            category: self.category.clone(),
            query: self.query.clone(),
            blocked: self.focus.blocked,
            pending: self.focus.waiting,
            more: self.more,
            previous: self.previous,
            searching: self.searching,
            serial: self.serial,
            focus: self.editor,
            issue: self.issue,
        }
    }
}
