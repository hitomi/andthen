//! Check before reading live input and again before accepting its result.
//! Retention applies only to this output in the active library, never its inputs.
use super::{Origin, Permission, Representation, Retention};
use crate::input::shortcuts::andthen_input_allowed;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum History {
    #[default]
    Off,
    Paused,
    Enabled,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SelectionRule {
    #[default]
    Off,
    Blocklist {
        blocked: bool,
    },
    Allowlist {
        known: bool,
        listed: bool,
    },
}

impl SelectionRule {
    fn allows(self) -> bool {
        match self {
            Self::Off => false,
            Self::Blocklist { blocked } => !blocked,
            Self::Allowlist { known, listed } => {
                andthen_input_allowed(true, true, known, false, listed)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Policy {
    /// A trial workspace must match its own library, just like a regular one.
    pub same_library: bool,
    pub authorized: bool,
    pub sensitive: bool,
    /// Live input still owns the focus and the expected generation.
    pub focused: bool,
    pub current: bool,
    pub history: History,
    pub copy_excluded: bool,
    pub selection: SelectionRule,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Intent {
    Observe,
    /// A dedicated copy verified by the clipboard observer.
    Copy,
    Preview,
    /// Probe an already acquired frame. Never start a new clipboard read.
    Probe,
    /// Confirm a capture, import, authored item or verified recording.
    Confirm,
}

/// Acquisition is the only purpose that may read a live source. An explicit
/// publication authorizes only its own output, never its session ancestors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Acquisition,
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
            Purpose::Acquisition => false,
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
    pub fn purpose(&self) -> Purpose {
        Purpose::Acquisition
    }
    pub fn retention(&self) -> Retention {
        self.retention
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Denied {
    OtherLibrary,
    Unauthorized,
    Sensitive,
    LostFocus,
    Stale,
    HistoryDisabled,
    Excluded,
    Unsupported,
}

pub struct Access;

/// One live acquisition. The caller must also recheck the source generation
/// and library identity when constructing the final policy.
#[must_use]
#[derive(Debug)]
pub struct Permit {
    origin: Origin,
    intent: Intent,
    initial: Retention,
}

impl Permit {
    pub fn initial_retention(&self) -> Retention {
        self.initial
    }

    pub fn grant(self, policy: Policy) -> Result<ReadGrant, Denied> {
        let origin = self.origin;
        let retention = self.finish(policy)?;
        Ok(ReadGrant { origin, retention })
    }

    pub fn finish(self, policy: Policy) -> Result<Retention, Denied> {
        let current = Access::decide(self.origin, self.intent, policy)?;
        Ok(match (self.initial, current) {
            (Retention::Library, Retention::Library) => Retention::Library,
            _ => Retention::Session,
        })
    }
}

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
        let permission = match purpose {
            Purpose::Acquisition => return Err(Denied::Unsupported),
            Purpose::SaveNote | Purpose::SaveSelected => Permission::Save,
            Purpose::Ai => Permission::Model,
            Purpose::Derived | Purpose::Trial => Permission::Process,
        };
        if !inputs.allows(permission)
            || (purpose == Purpose::Ai && !inputs.allows(Permission::Save))
        {
            return Err(Denied::Unauthorized);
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

    pub fn begin(origin: Origin, intent: Intent, policy: Policy) -> Result<Permit, Denied> {
        Ok(Permit {
            origin,
            intent,
            initial: Self::decide(origin, intent, policy)?,
        })
    }

    /// For a synchronous decision. Use `begin` and `Permit::finish` across a read.
    pub fn decide(origin: Origin, intent: Intent, policy: Policy) -> Result<Retention, Denied> {
        use Intent::*;
        use Origin::*;
        use Retention::*;
        if !policy.same_library {
            return Err(Denied::OtherLibrary);
        }
        if !policy.authorized {
            return Err(Denied::Unauthorized);
        }
        if policy.sensitive {
            return Err(Denied::Sensitive);
        }
        if !policy.current {
            return Err(Denied::Stale);
        }
        if matches!(origin, Clipboard | Selection) && !policy.focused {
            return Err(Denied::LostFocus);
        }
        let recording = policy.history == History::Enabled;
        match (origin, intent) {
            (Clipboard, Observe) if !recording => Err(Denied::HistoryDisabled),
            (Clipboard, Observe) if policy.copy_excluded => Err(Denied::Excluded),
            (Clipboard, Observe) => Ok(Library),
            (Clipboard, Copy) if recording && !policy.copy_excluded => Ok(Library),
            (Clipboard, Copy) => Ok(Session),
            (Selection, Observe) if policy.selection.allows() => Ok(Session),
            (Selection, Observe) => Err(Denied::Excluded),
            (Clipboard | Selection, Probe) => Err(Denied::Unsupported),
            (Operation, _) => Err(Denied::Unsupported),
            (_, Preview | Probe) => Ok(Session),
            (Screenshot | Recording | Snapshot | Import | Authored, Confirm) => Ok(Library),
            _ => Err(Denied::Unsupported),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Denied::*, Intent::*, Origin::*, Retention::*, *};

    fn allowed() -> Policy {
        Policy {
            same_library: true,
            authorized: true,
            current: true,
            focused: true,
            ..Policy::default()
        }
    }

    #[test]
    fn a_copy_in_flight_can_only_lose_retention() {
        let enabled = Policy {
            history: History::Enabled,
            ..allowed()
        };
        let paused = Policy {
            history: History::Paused,
            ..enabled
        };
        let excluded = Policy {
            copy_excluded: true,
            ..enabled
        };
        let copy = |start, end| Access::begin(Clipboard, Copy, start)?.finish(end);
        assert_eq!(copy(enabled, enabled), Ok(Library));
        for restricted in [paused, excluded] {
            assert_eq!(copy(restricted, enabled), Ok(Session));
            assert_eq!(copy(enabled, restricted), Ok(Session));
            assert!(Access::begin(Clipboard, Observe, restricted).is_err());
            let observation = Access::begin(Clipboard, Observe, enabled).unwrap();
            assert!(observation.finish(restricted).is_err());
        }
        let sensitive = Policy {
            sensitive: true,
            ..enabled
        };
        assert_eq!(copy(sensitive, enabled), Err(Sensitive));
        assert_eq!(copy(paused, sensitive), Err(Sensitive));
    }

    #[test]
    fn resuming_history_never_backfills_a_preview_or_an_excluded_copy() {
        for history in [History::Off, History::Paused, History::Enabled] {
            let p = Policy {
                history,
                ..allowed()
            };
            let enabled = history == History::Enabled;
            assert_eq!(Access::decide(Clipboard, Preview, p), Ok(Session));
            assert_eq!(Access::decide(Clipboard, Probe, p), Err(Unsupported));
            assert_eq!(
                Access::decide(Clipboard, Observe, p),
                if enabled {
                    Ok(Library)
                } else {
                    Err(HistoryDisabled)
                }
            );
            assert_eq!(
                Access::decide(Clipboard, Copy, p),
                Ok(if enabled { Library } else { Session })
            );
            let excluded = Policy {
                copy_excluded: true,
                ..p
            };
            assert!(Access::decide(Clipboard, Observe, excluded).is_err());
            assert_eq!(Access::decide(Clipboard, Copy, excluded), Ok(Session));
        }
    }

    #[test]
    fn selection_lists_are_independent_of_copy_history() {
        use SelectionRule::*;
        for (selection, admitted) in [
            (Off, false),
            (
                Allowlist {
                    known: true,
                    listed: false,
                },
                false,
            ),
            (
                Allowlist {
                    known: false,
                    listed: true,
                },
                false,
            ),
            (
                Allowlist {
                    known: true,
                    listed: true,
                },
                true,
            ),
            (Blocklist { blocked: true }, false),
            (Blocklist { blocked: false }, true),
        ] {
            let p = Policy {
                selection,
                copy_excluded: true,
                ..allowed()
            };
            assert_eq!(
                Access::decide(Selection, Observe, p),
                if admitted { Ok(Session) } else { Err(Excluded) }
            );
        }
    }

    #[test]
    fn explicit_intents_cannot_override_read_or_workspace_denials() {
        let p = Policy {
            history: History::Enabled,
            ..allowed()
        };
        for (policy, reason) in [
            (
                Policy {
                    same_library: false,
                    ..p
                },
                OtherLibrary,
            ),
            (
                Policy {
                    authorized: false,
                    ..p
                },
                Unauthorized,
            ),
            (
                Policy {
                    sensitive: true,
                    ..p
                },
                Sensitive,
            ),
            (
                Policy {
                    focused: false,
                    ..p
                },
                LostFocus,
            ),
            (
                Policy {
                    current: false,
                    ..p
                },
                Stale,
            ),
        ] {
            for intent in [Observe, Preview, Copy, Confirm] {
                assert_eq!(Access::decide(Clipboard, intent, policy), Err(reason));
            }
        }
        assert!(Access::begin(Operation, Preview, p).is_err());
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
        let p = allowed();
        for origin in [Screenshot, Recording, Snapshot, Import, Authored] {
            assert_eq!(Access::decide(origin, Confirm, p), Ok(Library));
            assert_eq!(Access::decide(origin, Probe, p), Ok(Session));
        }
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
        assert!(Access::publish(&transient, Purpose::Acquisition).is_err());
        assert_eq!(
            Access::publish(&input(Library).into(), Purpose::Derived)
                .unwrap()
                .retention(),
            Library
        );
        assert_eq!(Access::decide(Operation, Confirm, p), Err(Unsupported));
    }
}
