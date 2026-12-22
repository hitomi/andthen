//! Materialize GPUI rows from the application frame plus unsaved edits.
//! Thumbnails remain shared until GPUI needs a new image for a new version.
use super::Detail;
use super::{Row, Snapshot, label};
use andthen_application::pages::{Card, Library, SavedNote, Title};

pub(super) fn title(value: &Title) -> String {
    match value {
        Title::Text(text) => text.clone(),
        Title::Image => label("图片", "Image").to_owned(),
        Title::Untitled => label("未命名笔记", "Untitled Note").to_owned(),
    }
}

impl Row {
    fn card(card: &Card, note: Option<&SavedNote>, source: Option<&str>) -> Self {
        Self {
            id: card.id.clone(),
            kind: card.kind.clone(),
            title: title(note.map_or(&card.title, |n| &n.title)),
            subtitle: source.unwrap_or(&card.subtitle).to_owned(),
            version: note.map_or(card.version, |n| n.version),
            day: card.day.clone(),
            time: card.time.clone(),
            favorite: card.favorite,
            picture: card.picture,
            files: card.files,
            video: card.video,
            offline: card.offline,
            thumbnail: card.thumbnail.clone(),
        }
    }
}
impl Snapshot {
    pub(crate) fn current(library: &Library, denied: bool, warning: bool) -> Self {
        use andthen_application::workspace::DesktopWorkspace;
        let mut data = Self {
            section: library.section().into(),
            query: library.query(),
            compact: library.compact(),
            restricted: library.restricted(),
            trial: DesktopWorkspace::is_trial(),
            history_paused: DesktopWorkspace::history_paused(),
            paste_denied: denied
                && library.section() == "clipboard"
                && library.frame().is_none_or(|f| f.cards.is_empty()),
            recording_warning: warning,
            ..Self::default()
        };
        data.filters.seed = library.filter_seed();
        data.set_selection(library.selection());
        data.strip = super::strip::StripSnapshot::current(library);
        data
    }

    pub(crate) fn refresh_detail(&mut self, library: &Library) {
        if self.error.is_empty() {
            self.error = library.note_alert().unwrap_or_default();
        }
        let (detail, orphan) = library.detail(&self.section, Some(library.drafts()), self.loading);
        self.orphan = orphan.unwrap_or_default();
        self.detail = detail
            .filter(|item| item.id == self.focus)
            .map(|item| Detail {
                version: item.version,
                qr: self.detected_code == item.id,
                id: item.id,
                text: item.text.into(),
                ocr: item.ocr.into(),
                tags: item.tags.into(),
                comment: item.comment.into(),
                issue: item.issue.into(),
            });
    }

    pub(crate) fn attach(&mut self, library: &Library) -> bool {
        (self.loading, self.more, self.newer) = library.page_status();
        self.inspector.attach(library, Some(library.drafts()));
        self.preview.attach(library);
        self.refresh_rows(library)
    }

    pub(super) fn refresh_rows(&mut self, library: &Library) -> bool {
        self.match_status = library.match_status();
        self.navigation_matches = library.navigation_matches();
        self.searchable = library.active_card().is_some_and(|card| {
            library
                .frame()
                .is_some_and(|frame| !frame.hits(&card.key).is_empty())
        });
        self.hits = andthen_application::pages::delivery::ActiveSource::matches(library);
        self.input = andthen_application::pages::delivery::ActiveSource::selected(library);
        let (rows, reconcile) = library.rows(
            |draft| Row {
                id: draft.id,
                kind: "draft".into(),
                title: draft.title,
                subtitle: draft.text,
                day: draft.day,
                ..Default::default()
            },
            Row::card,
        );
        self.rows = rows;
        reconcile
    }
}

pub(crate) fn calendar_day(ymd: i32, upper: bool) -> f64 {
    if ymd == 0 {
        let today = jiff::Zoned::now().date();
        return f64::from(today.year()) * 10000.
            + f64::from(today.month()) * 100.
            + f64::from(today.day());
    }
    jiff::civil::Date::new(
        (ymd / 10000) as i16,
        (ymd / 100 % 100) as i8,
        (ymd % 100) as i8,
    )
    .and_then(|d| if upper { d.tomorrow() } else { Ok(d) })
    .and_then(|d| d.at(0, 0, 0, 0).to_zoned(jiff::tz::TimeZone::system()))
    .map_or(f64::NAN, |d| {
        d.timestamp().as_second() as f64 - 978_307_200.
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn queued_rows_keep_rust_thumbnail_and_explicit_empty_copy_source() {
        let thumbnail = Arc::new(vec![1, 2, 3]);
        let card = Card {
            payload: Default::default(),
            key: [0; 16],
            id: "c".into(),
            kind: "clipboard".into(),
            title: Title::Text("pic".into()),
            subtitle: "first".into(),
            picture: true,
            files: false,
            video: false,
            offline: true,
            version: 3,
            favorite: true,
            day: "day".into(),
            time: "time".into(),
            thumbnail: Some(thumbnail.clone()),
        };
        let row = Row::card(&card, None, Some(""));
        drop(card);
        assert!(row.subtitle.is_empty() && row.offline);
        assert!(Arc::ptr_eq(&thumbnail, row.thumbnail.as_ref().unwrap()));
    }
}
