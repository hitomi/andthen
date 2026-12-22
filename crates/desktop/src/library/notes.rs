//! Both desktops use the application's note observer. A pending timer can
//! finish while the original library is closed or after a catalog switch.
use andthen_application::{notes::DesktopNoteEvent, workspace::DesktopWorkspace};
use gpui::AsyncApp;
use uuid::Uuid;

pub(crate) enum Update {
    Open(Uuid),
    Redraw,
}

pub(crate) fn bind(post: fn(u64, DesktopNoteEvent)) -> bool {
    DesktopWorkspace::application().is_some_and(|app| app.bind_notes(crate::english(), post))
}

pub(crate) fn receive(key: u64, event: DesktopNoteEvent, cx: &mut AsyncApp) -> Option<Update> {
    let library = DesktopWorkspace::library()?;
    let notes = library.note_observer(key)?;
    match event {
        DesktopNoteEvent::Ready => notes.ready(),
        DesktopNoteEvent::Open(id) => return Some(Update::Open(id)),
        DesktopNoteEvent::Changed => cx.update(super::refresh),
        DesktopNoteEvent::Refresh if crate::shell::library_window().is_some() => {
            return Some(Update::Redraw);
        }
        DesktopNoteEvent::Refresh => (),
    }
    None
}
