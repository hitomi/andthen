//! A single color inspector follows the selected picture. Suspending it
//! preserves only its owner, never a stale decoder or a platform window.
use super::{DesktopWorkspace, Key};
use crate::pins::registry::Inspector;

#[derive(Clone, Copy)]
struct Source {
    id: Key,
    hidden: bool,
    folded: bool,
    pass: bool,
    held: bool,
    editing: bool,
    available: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sampling {
    Start,
    Stop,
    Toggle,
    Follow,
    Visibility,
}

#[derive(Default)]
pub struct Change {
    pub stop: Option<String>,
    pub start: bool,
    pub consumed: bool,
    pub blocked: bool,
}

pub fn sampling(
    owner: &str,
    requested: Sampling,
    held: bool,
    editing: bool,
    available: impl FnOnce() -> bool,
) -> Change {
    let Some(app) = DesktopWorkspace::application() else {
        return Change::default();
    };
    let Some(id) = Key::parse(owner) else {
        return Change::default();
    };
    let should_probe = {
        let r = app.pins.borrow();
        let Some(pin) = r.managed.rows.get(&id) else {
            return Change::default();
        };
        if pin.image.is_none() || (pin.turning.is_some() && requested != Sampling::Stop) {
            return Change::default();
        }
        match requested {
            Sampling::Stop => false,
            Sampling::Toggle if r.inspector == Inspector::Attached(id) => false,
            Sampling::Visibility => {
                r.inspector == Inspector::Suspended(id)
                    && !pin.sheet.hidden
                    && pin.sheet.icon.is_none()
            }
            Sampling::Follow if !matches!(r.inspector,Inspector::Attached(other) if other!=id) => {
                return Change::default();
            }
            _ => true,
        }
    };
    // The codec may have an unfinished IME composition. Never call it while
    // the registry is borrowed. Re-read placement and ownership afterwards.
    let available = should_probe && available();
    let mut r = app.pins.borrow_mut();
    let Some(pin) = r.managed.rows.get(&id) else {
        return Change::default();
    };
    let src = Source {
        id,
        hidden: pin.sheet.hidden,
        folded: pin.sheet.icon.is_some(),
        pass: pin.sheet.pass,
        held,
        editing,
        available,
    };
    transition(&mut r.inspector, requested, src)
}

fn transition(inspector: &mut Inspector, requested: Sampling, src: Source) -> Change {
    use Sampling::*;
    let current = match *inspector {
        Inspector::Attached(id) => Some(id),
        _ => None,
    };
    let stop = |id: Key| Change {
        stop: Some(id.name()),
        consumed: true,
        ..Default::default()
    };
    let hidden = src.hidden || src.folded;
    let accessible = !src.pass || src.held || src.editing;
    match requested {
        Stop | Toggle if current == Some(src.id) => {
            *inspector = Inspector::Closed;
            return stop(src.id);
        }
        Stop => {
            inspector.cancel(src.id);
            return Change::default();
        }
        Follow if current.is_none() || current == Some(src.id) => return Change::default(),
        Visibility if hidden && current == Some(src.id) => {
            *inspector = Inspector::Suspended(src.id);
            return stop(src.id);
        }
        Visibility => {
            if hidden || *inspector != Inspector::Suspended(src.id) {
                return Change::default();
            }
            if !src.available || !accessible {
                *inspector = Inspector::Closed;
                return Change::default();
            }
        }
        _ if hidden || !accessible => return Change::default(),
        _ if !src.available => {
            return Change {
                blocked: true,
                consumed: true,
                ..Default::default()
            };
        }
        _ => {}
    }
    *inspector = Inspector::Attached(src.id);
    Change {
        start: true,
        stop: current.filter(|id| *id != src.id).map(Key::name),
        consumed: true,
        blocked: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn src(n: u8) -> Source {
        Source {
            id: Key { bytes: [n; 16] },
            hidden: false,
            folded: false,
            pass: false,
            held: false,
            editing: false,
            available: true,
        }
    }
    #[test]
    fn following_another_image_does_not_revive_a_suspended_sampler() {
        let mut panel = Inspector::Closed;
        let a = src(1);
        let b = src(2);
        assert!(!transition(&mut panel, Sampling::Follow, a).consumed);
        assert!(transition(&mut panel, Sampling::Start, a).start);
        let blocked = transition(
            &mut panel,
            Sampling::Follow,
            Source {
                available: false,
                ..b
            },
        );
        assert!(blocked.blocked && blocked.stop.is_none());
        let follow = transition(&mut panel, Sampling::Follow, b);
        assert!(follow.start && follow.stop == Some(a.id.name()));
        assert!(!transition(&mut panel, Sampling::Stop, a).consumed);
        assert!(
            transition(
                &mut panel,
                Sampling::Visibility,
                Source { hidden: true, ..b }
            )
            .stop
            .is_some()
        );
        assert!(
            !transition(
                &mut panel,
                Sampling::Visibility,
                Source { folded: true, ..b }
            )
            .start
        );
        assert!(transition(&mut panel, Sampling::Visibility, b).start);
        transition(
            &mut panel,
            Sampling::Visibility,
            Source { folded: true, ..b },
        );
        transition(&mut panel, Sampling::Start, a);
        assert!(!transition(&mut panel, Sampling::Visibility, b).start);
        assert!(transition(&mut panel, Sampling::Toggle, a).stop.is_some());
        assert!(panel == Inspector::Closed);
    }
}
