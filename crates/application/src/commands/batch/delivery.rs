//! Transfer the checked, ordered selection into a single-use chat draft. Keep
//! library links and annotation proofs in the application, never in the UI.
use crate::{
    ai::delivery::{Attachment, Link, Material},
    pages::Card,
    workspace::DesktopWorkspace,
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
struct Label<'a> {
    #[serde(borrow)]
    title: std::borrow::Cow<'a, str>,
}

fn image(card: &Card, english: bool) -> Option<Material> {
    let digest = card.payload.image.as_ref().filter(|s| !s.is_empty())?;
    let label: Label<'_> = serde_json::from_slice(&card.payload.body).ok()?;
    Some(Material {
        title: if label.title.is_empty() {
            if english { "Image" } else { "图片" }.into()
        } else {
            label.title.into_owned()
        },
        id: Some(digest.clone()),
        inline: false,
        link: Link {
            record: Some(card.id.clone()),
            version: Some(card.version.try_into().ok()?),
        },
        fields: Default::default(),
        attachment: Some(Attachment::Stored(
            card.payload.markup.as_deref().map(Arc::from),
        )),
    })
}

pub(super) fn start(
    selection: crate::content::Selection,
    cards: &[&Card],
    english: bool,
) -> Option<uuid::Uuid> {
    if cards.is_empty() {
        return None;
    }
    let rows = cards
        .iter()
        .map(|card| image(card, english))
        .collect::<Option<Vec<_>>>()?;
    let mut input =
        crate::ai::session::LibraryInput::selected(selection, crate::ai::session::Origin::Library)?;
    if input.rows.len() != rows.len() {
        return None;
    }
    for (row, checked) in input.rows.iter_mut().zip(rows) {
        if row.id != checked.id {
            return None;
        }
        row.title = checked.title;
    }
    Some(DesktopWorkspace::conversations()?.stage(input))
}

/// Consume the frozen merge and its menu identity directly. In particular,
/// choosing an old option must never run a different script at that index.
pub(super) fn follow(
    menu: crate::editor::menu::Projection,
    choice: &str,
    content: crate::content::Selection,
    en: bool,
) -> Option<()> {
    use crate::{ai::presenter, editor::pad};
    let app = DesktopWorkspace::application()?;
    let (selected, arguments) = if choice == "ai" {
        (None, None)
    } else {
        let (script, selected) = menu.selected(choice)?;
        let arguments = app
            .editor()
            .invocation(script, &selected)?
            .plan(script, en)
            .ok()?;
        if script {
            let request = pad::Request {
                script: Some(selected.id),
                revision: Some(selected.revision),
                arguments,
                ..Default::default()
            };
            presenter::dismiss();
            return pad::open(request, content).then_some(());
        }
        (Some(selected.id), arguments)
    };
    pad::dismiss_tips();
    app.open_ai(
        content,
        if en { "Merged text" } else { "合并文本" },
        selected,
        arguments,
        selected.is_none(),
    )
    .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::Title;

    #[test]
    fn frozen_attachment_preserves_full_title_and_annotation_proof() {
        let mut card = Card {
            key: [1; 16],
            id: "record".to_owned(),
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
        card.payload.markup = Some(vec![7]);
        assert!(image(&card, false).is_none());
        card.payload.image = Some("digest".into());
        let row = image(&card, false).unwrap();
        assert_eq!(row.title, "Full\nlabel");
        assert_eq!(row.link.version, Some(8));
        assert_eq!(row.link.record.as_deref(), Some("record"));
        let Some(Attachment::Stored(Some(bytes))) = row.attachment else {
            panic!()
        };
        assert_eq!(&*bytes, &[7]);
        card.payload.body = br#"{"title":""}"#.to_vec();
        assert_eq!(image(&card, true).unwrap().title, "Image");
        assert_eq!(image(&card, false).unwrap().title, "图片");
    }
}
