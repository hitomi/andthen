//! Sources verify the device at read and handoff. The grant fixes the
//! allowed material and retention for the resulting local acquisition.
use super::{Origin, Representation, Retention};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Intent {
    Observe,
    /// A dedicated copy verified by the clipboard observer.
    Copy,
    Preview,
    /// Confirm a capture, import, authored item or verified recording.
    Confirm,
}

/// A publication authorizes only its own output, never its session ancestors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Derived,
    Trial,
    SaveNote,
    SaveSelected,
    Ai,
}

/// An authorization to publish from exactly one immutable ordered input set.
/// Cloning retains its identity without copying any payload.
#[derive(Clone)]
pub struct Grant {
    inputs: super::Selection,
    purpose: Purpose,
    retention: Retention,
}
impl Grant {
    pub fn inputs(&self) -> &super::Selection {
        &self.inputs
    }
    pub fn accepts(&self, kind: super::Kind) -> bool {
        match self.purpose {
            Purpose::Derived | Purpose::Trial => true,
            Purpose::SaveSelected => self.inputs.items().iter().any(|input| input.kind() == kind),
            Purpose::SaveNote | Purpose::Ai => kind == super::Kind::Text,
        }
    }
    pub fn origin(&self) -> Origin {
        Origin::Operation
    }
    pub fn purpose(&self) -> Purpose {
        self.purpose
    }
    pub fn retention(&self) -> Retention {
        self.retention
    }
}

/// A completed acquisition is consumed when its immutable ingestion is built.
#[derive(Debug)]
pub struct ReadGrant {
    origin: Origin,
    retention: Retention,
}
impl ReadGrant {
    pub fn accepts(&self, kind: super::Kind) -> bool {
        use super::Kind::*;
        match self.origin {
            Origin::Import | Origin::Clipboard => true,
            Origin::Authored | Origin::Selection => kind == Text,
            Origin::Screenshot | Origin::Snapshot => kind == Image,
            Origin::Recording => kind == Video,
            Origin::Operation => false,
        }
    }
    pub fn origin(&self) -> Origin {
        self.origin
    }
    pub fn retention(&self) -> Retention {
        self.retention
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Denied {
    Stale,
    Unsupported,
}

pub struct Access;

/// Explicit OCR selections are independent text. Matching still requires the
/// user to select OCR before any text action may read it from an image.
pub const SAVABLE: &[Representation] = &[
    Representation::PlainText,
    Representation::RenderedImage,
    Representation::Files,
    Representation::Video,
    Representation::OcrText,
];

impl Access {
    pub fn publish(inputs: &super::Selection, purpose: Purpose) -> Result<Grant, Denied> {
        if !inputs.valid() {
            return Err(Denied::Stale);
        }
        let retention = match purpose {
            Purpose::SaveSelected
                if inputs
                    .items()
                    .iter()
                    .all(|item| SAVABLE.contains(&item.representation())) =>
            {
                Retention::Library
            }
            Purpose::Derived => inputs.retention(),
            Purpose::Trial => Retention::Session,
            Purpose::SaveNote if inputs.single().and_then(super::Selected::text).is_some() => {
                Retention::Library
            }
            Purpose::Ai => Retention::Library,
            _ => return Err(Denied::Unsupported),
        };
        Ok(Grant {
            inputs: inputs.clone(),
            purpose,
            retention,
        })
    }

    /// Clipboard history and selection eligibility are checked by Input.
    /// Preview stays local even if recording is enabled later.
    pub fn acquire(origin: Origin, intent: Intent) -> Result<ReadGrant, Denied> {
        use Intent::*;
        use Origin::*;
        let retention = match (origin, intent) {
            (Operation, _) => return Err(Denied::Unsupported),
            (Clipboard, Observe | Copy)
            | (Screenshot | Recording | Snapshot | Import | Authored, Confirm) => {
                Retention::Library
            }
            (Selection, Observe) | (_, Preview) => Retention::Session,
            _ => return Err(Denied::Unsupported),
        };
        Ok(ReadGrant { origin, retention })
    }
}

#[cfg(test)]
mod tests {
    use super::{Intent::*, Origin::*, Retention::*, *};

    #[test]
    fn previews_and_selections_cannot_be_promoted_to_history() {
        for origin in [
            Clipboard, Selection, Screenshot, Recording, Snapshot, Import, Authored,
        ] {
            assert_eq!(
                Access::acquire(origin, Preview).unwrap().retention(),
                Session
            );
        }
        assert_eq!(
            Access::acquire(Selection, Observe).unwrap().retention(),
            Session
        );
        for intent in [Observe, Copy] {
            assert_eq!(
                Access::acquire(Clipboard, intent).unwrap().retention(),
                Library
            );
        }
        for origin in [Clipboard, Selection, Operation] {
            assert!(Access::acquire(origin, Confirm).is_err());
        }
        assert!(Access::acquire(Operation, Preview).is_err());
    }

    #[test]
    fn source_material_must_match_the_actual_acquisition() {
        use crate::content::Kind::*;
        for (origin, kind) in [
            (Screenshot, Image),
            (Snapshot, Image),
            (Recording, Video),
            (Authored, Text),
        ] {
            let grant = Access::acquire(origin, Confirm).unwrap();
            assert_eq!(grant.retention(), Library);
            for material in [Text, Files, Image, Video] {
                assert_eq!(grant.accepts(material), kind == material);
            }
            assert!(Access::acquire(origin, Observe).is_err());
        }
        assert!(!Access::acquire(Selection, Observe).unwrap().accepts(Image));
    }

    #[test]
    fn a_grant_tracks_the_exact_fragment_and_revision_instance() {
        use crate::content::{ContentRef, Revision, Selection};
        let make = || {
            Revision::text(
                ContentRef::new(uuid::Uuid::from_u128(7), 1).unwrap(),
                Import,
                Session,
                "abcabc",
            )
            .select()
        };
        let full = make();
        let input = Selection::from(full.clone().fragment(0..3).unwrap());
        let grant = Access::publish(&input, Purpose::SaveNote).unwrap();
        assert!(grant.inputs().same_inputs(&input.clone()));
        assert!(!grant.inputs().same_inputs(&full.clone().into()));
        assert!(
            !grant
                .inputs()
                .same_inputs(&full.fragment(3..6).unwrap().into())
        );
        assert!(
            !grant
                .inputs()
                .same_inputs(&make().fragment(0..3).unwrap().into())
        );
    }

    #[test]
    fn only_the_selected_target_is_saved() {
        use crate::content::{ContentRef, Revision};
        let input = |retention| {
            Revision::text(
                ContentRef::new(uuid::Uuid::from_u128(1), 1).unwrap(),
                Import,
                retention,
                "α",
            )
            .select()
        };
        let mixed = crate::content::Selection::new(vec![input(Library), input(Session)]).unwrap();
        assert_eq!(
            Access::publish(&mixed, Purpose::Derived)
                .unwrap()
                .retention(),
            Session
        );
        assert!(Access::publish(&mixed, Purpose::SaveNote).is_err());
        let transient = input(Session).into();
        for purpose in [Purpose::SaveNote, Purpose::Ai] {
            assert_eq!(
                Access::publish(&transient, purpose).unwrap().retention(),
                Library
            );
        }
        assert_eq!(
            Access::publish(&input(Library).into(), Purpose::Derived)
                .unwrap()
                .retention(),
            Library
        );
    }
}
