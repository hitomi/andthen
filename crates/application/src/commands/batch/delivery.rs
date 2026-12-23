//! Transfer the checked, ordered selection into a single-use chat draft. Keep
//! library links and annotation proofs in the application, never in the UI.
use crate::{
    ai::session::{LibraryInput, Origin},
    pages::Card,
    workspace::DesktopWorkspace,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
struct Label<'a> {
    #[serde(borrow)]
    title: std::borrow::Cow<'a, str>,
}

fn images(
    selection: crate::content::Selection,
    cards: &[&Card],
    english: bool,
) -> Option<LibraryInput> {
    let mut input = LibraryInput::selected(selection, Origin::Library)?;
    if cards.is_empty() || input.rows.len() != cards.len() {
        return None;
    }
    for (row, card) in input.rows.iter_mut().zip(cards) {
        let digest = card.payload.image.as_deref().filter(|s| !s.is_empty())?;
        if row.id.as_deref() != Some(digest)
            || row.link.record.as_deref()?.parse::<Uuid>().ok()? != Uuid::from_bytes(card.key)
            || row.link.version != Some(card.version.try_into().ok()?)
        {
            return None;
        }
        let label: Label<'_> = serde_json::from_slice(&card.payload.body).ok()?;
        row.title = if label.title.is_empty() {
            if english { "Image" } else { "图片" }.into()
        } else {
            label.title.into_owned()
        };
    }
    Some(input)
}

pub(super) fn start(
    selection: crate::content::Selection,
    cards: &[&Card],
    english: bool,
) -> Option<Uuid> {
    Some(DesktopWorkspace::conversations()?.stage(images(selection, cards, english)?))
}

/// Consume the frozen merge and its menu identity directly. In particular,
/// choosing an old option must never run a different script at that index.
pub(super) fn follow(
    menu: crate::editor::menu::Projection,
    choice: &str,
    content: crate::content::Selection,
    en: bool,
) -> Option<()> {
    use crate::editor::pad;
    let app = DesktopWorkspace::application()?;
    let label = if en { "Merged text" } else { "合并文本" };
    if choice == "ai" {
        return app.open_ai(content, label, None, None, true).then_some(());
    }
    let (script, selected) = menu.selected(choice)?;
    if script {
        let request = pad::Request {
            script: Some(selected),
            ..Default::default()
        };
        return pad::open(request, content).ok();
    }
    app.open_shortcut(
        content,
        Origin::Native(label.into()),
        selected,
        Uuid::new_v4(),
        || true,
    )
    .ok()?
    .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ai::delivery::Attachment,
        content::{Asset, Availability, ContentRef, Retention, Revision, Selection},
        pages::Title,
    };

    #[test]
    fn frozen_attachment_keeps_the_checked_revision_and_full_title() {
        let key = Uuid::new_v4();
        let reference = ContentRef::new(key, 8).unwrap();
        let selection = Selection::one(Revision::image(
            reference,
            crate::content::Origin::Import,
            Retention::Library,
            Asset {
                digest: "digest".into(),
                availability: Availability::Ready,
                bytes: None,
            },
        ));
        let mut card = Card {
            key: key.into_bytes(),
            id: key.to_string().to_uppercase(),
            kind: "image".to_owned(),
            title: Title::Text("truncated".to_owned()),
            subtitle: String::new(),
            favorite: false,
            version: 8,
            picture: true,
            files: false,
            offline: false,
            video: false,
            day: String::new(),
            time: String::new(),
            thumbnail: None,
            payload: Default::default(),
        };
        card.payload.body = br#"{"title":"Full\nlabel"}"#.to_vec();
        let row = |card: &Card, english| images(selection.clone(), &[card], english)?.rows.pop();
        assert!(row(&card, false).is_none());
        card.payload.image = Some("digest".into());
        let image = row(&card, false).unwrap();
        assert_eq!(image.title, "Full\nlabel");
        assert_eq!(image.link.version, Some(8));
        assert_eq!(image.link.record.as_ref(), Some(&card.id));
        let Some(Attachment::Selected(item)) = image.attachment else {
            panic!()
        };
        assert_eq!(item.reference(), reference);
        card.payload.body = br#"{"title":""}"#.to_vec();
        assert_eq!(row(&card, true).unwrap().title, "Image");
        assert_eq!(row(&card, false).unwrap().title, "图片");
        card.version += 1;
        assert!(row(&card, false).is_none());
    }
}
