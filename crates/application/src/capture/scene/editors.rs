//! The workspace owns one reusable acquisition and any number of independent
//! editing sessions. Replacing a GPUI surface never replaces its document.
use super::{EditorSession, Lease};
use crate::{
    capture::{
        Operation,
        delivery::{Commit, Destination, Services},
        edit::Edit,
    },
    markup::Artwork,
};
use image::RgbaImage;
use std::{cell::RefCell, rc::Rc, sync::Arc};

#[derive(Default)]
pub struct Editors {
    desktop: Lease,
    open: RefCell<Vec<(Lease, bool)>>,
}

impl Editors {
    pub fn desktop(&self) -> Lease {
        self.desktop.clone()
    }

    pub fn has_independent(&self) -> bool {
        self.open
            .borrow()
            .iter()
            .any(|(_, independent)| *independent)
    }

    pub fn open(
        self: &Rc<Self>,
        edit: Option<Edit>,
        art: Artwork,
        base: Arc<RgbaImage>,
    ) -> Option<Lease> {
        let independent = edit.is_some();
        let scene = Lease::default();
        if !scene.activate_editor() || edit.is_some_and(|edit| !scene.install_editor(edit)) {
            return None;
        }
        Some(self.register(scene, art, base, independent))
    }

    pub fn detach(self: &Rc<Self>, source: &Lease) -> Option<Lease> {
        if !self.desktop.same(source) || !source.can_detach() {
            return None;
        }
        let current = source.editor()?;
        let next = Lease::default();
        if !next.activate_editor() {
            return None;
        }
        source.read().transfer_to(&mut next.change());
        Some(self.register(next, current.art.clone(), current.base.clone(), true))
    }

    fn register(
        self: &Rc<Self>,
        scene: Lease,
        art: Artwork,
        base: Arc<RgbaImage>,
        independent: bool,
    ) -> Lease {
        scene.change().owner = Rc::downgrade(self);
        scene.install_document(art, base);
        self.open.borrow_mut().push((scene.clone(), independent));
        scene
    }

    pub(super) fn remove(&self, scene: &Lease) {
        self.open.borrow_mut().retain(|(item, _)| !item.same(scene));
    }
}

impl EditorSession {
    /// Freeze on the UI thread. Encoding and publication run in one task,
    /// with the same document and destination throughout.
    pub fn deliver(
        self: &Rc<Self>,
        command: Destination,
        display: fn(&Lease, Operation),
        title: String,
        english: bool,
        ports: Services,
    ) -> bool {
        let Some(scene) = self.scene.upgrade().filter(|_| self.active().is_some()) else {
            return false;
        };
        let weak = self.scene.clone();
        let present = Box::new(move |op| {
            if let Some(scene) = weak.upgrade()
                && let Some(operation) = scene.presentation(op)
            {
                display(&scene, operation)
            }
        });
        let Some(commit) = Commit::begin(&scene, command, present, ports.intent) else {
            return false;
        };
        display(&scene, Operation::Prepare);
        let plan = if commit.reuses_frame() {
            None
        } else {
            self.art.snapshot(false, false)
        };
        let doc = self.clone();
        commit.submit(english, title, ports, async move {
            let plan = plan?;
            let base = doc.base.clone();
            let result = crate::workspace::jobs::runtime()?
                .spawn_blocking(move || plan.export((*base).clone(), ports.stamp))
                .await
                .ok()?;
            doc.active()?;
            result
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_core::{Point, Rect};

    fn source() -> (Artwork, Arc<RgbaImage>) {
        let image = Arc::new(RgbaImage::new(128, 64));
        let art =
            Artwork::restore(Point::new(128., 64.), None, |_, _, _, _| Rect::default()).unwrap();
        (art, image)
    }

    #[test]
    fn a_document_survives_loss_of_view_handles_but_not_explicit_close() {
        let app = Rc::new(Editors::default());
        let (art, pixels) = source();
        let original = Arc::downgrade(&pixels);
        let weak = app
            .open(Some(Edit::default()), art, pixels)
            .unwrap()
            .downgrade();
        assert!(app.has_independent());
        let scene = weak.upgrade().unwrap();
        assert!(scene.editor().is_some());
        scene.release_editor();
        assert!(!app.has_independent());
        assert!(original.upgrade().is_none());
        drop(scene);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn detach_preserves_source_and_edit_receipts_across_first_frame_failure() {
        let app = Rc::new(Editors::default());
        let scene = app.desktop();
        let (art, pixels) = source();
        let current = scene.install_document(art, pixels);
        let edit = Edit::default();
        edit.read_intent().copied();
        {
            let mut state = scene.change();
            state.active = Some(super::super::Session::desktop());
            state.edit = Some(edit);
            state.selection = Rect::new(-45., 23., 128., 64.);
        }
        let other = Rc::new(Editors::default());
        assert!(other.detach(&scene).is_none());
        let first = app.detach(&scene).unwrap();
        first.release_editor();
        assert!(!app.has_independent());
        assert!(Rc::ptr_eq(&scene.editor().unwrap(), &current));
        let second = app.detach(&scene).unwrap();
        assert!(scene.retire());
        assert!(app.has_independent());
        assert!(second.editor().unwrap().art.same(&current.art));
        assert!(second.read().edit().unwrap().preserves_clipboard());
        second.release_editor();
        assert!(!app.has_independent());
    }

    #[test]
    fn losing_a_pin_or_busy_window_releases_only_its_own_session() {
        let app = Rc::new(Editors::default());
        let (art, pixels) = source();
        let pin = app.open(None, art.clone(), pixels.clone()).unwrap();
        assert!(!app.has_independent());
        let editor = app.open(Some(Edit::default()), art, pixels).unwrap();
        assert!(app.has_independent());
        editor.change().phase = super::super::Phase::Delivering;
        assert!(!editor.retire());
        editor.release_editor();
        assert!(editor.editor().is_none());
        assert!(pin.editor().is_some());
        assert!(!app.has_independent());
        pin.release_editor();
        assert!(app.open.borrow().is_empty());
    }
}
