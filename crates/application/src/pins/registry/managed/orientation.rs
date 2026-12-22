//! A pin transforms only its own visible composite. Its editable backing
//! cannot cross the transform, even when returning to the original direction.
use super::*;
use crate::content::media::{self, Orientation};
use crate::workspace::jobs;
use std::rc::{Rc, Weak};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Left,
    Right,
    Horizontal,
    Vertical,
    Reset,
}

// A horizontal reflection, if present, precedes clockwise quarter turns.
// This representation also covers either diagonal after mixed operations.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub(super) struct Position {
    turns: u8,
    reflected: bool,
}
impl Position {
    fn inverse(self) -> Option<Orientation> {
        use Orientation::*;
        match (self.turns, self.reflected) {
            (0, false) => None,
            (1, false) => Some(Left),
            (2, false) => Some(Half),
            (3, false) => Some(Right),
            (0, true) => Some(Horizontal),
            (1, true) => Some(Transverse),
            (2, true) => Some(Vertical),
            (3, true) => Some(Transpose),
            _ => None,
        }
    }
    pub(super) fn valid(self) -> bool {
        self.turns < 4
    }
    fn change(mut self, requested: Direction) -> Option<(Orientation, Self)> {
        if !self.valid() {
            return None;
        }
        let transform = match requested {
            Direction::Left => {
                self.turns = (self.turns + 3) % 4;
                Orientation::Left
            }
            Direction::Right => {
                self.turns = (self.turns + 1) % 4;
                Orientation::Right
            }
            Direction::Horizontal | Direction::Vertical => {
                self.reflected = !self.reflected;
                self.turns = (4 - self.turns) % 4;
                if requested == Direction::Vertical {
                    self.turns = (self.turns + 2) % 4;
                    Orientation::Vertical
                } else {
                    Orientation::Horizontal
                }
            }
            Direction::Reset => return Some((self.inverse()?, Self::default())),
        };
        Some((transform, self))
    }
}

struct Turn {
    app: Weak<Application>,
    id: Key,
    ticket: Uuid,
    owner: Uuid,
    op: Orientation,
    next: Position,
}
impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(app) = self.app.upgrade()
            && let Some(pin) = app.pins.borrow_mut().managed.rows.get_mut(&self.id)
            && pin.turning == Some(self.ticket)
        {
            pin.turning = None;
        }
    }
}

impl Turn {
    fn begin(app: &Rc<Application>, owner: &str, change: Direction) -> Option<(Self, Picture)> {
        let id = Key::parse(owner)?;
        let mut registry = app.pins.borrow_mut();
        let instance = registry.managed.rows.get_mut(&id)?;
        if !instance.mounted
            || instance.sheet.icon.is_some()
            || instance.turning.is_some()
            || instance.picture_editor.upgrade().is_some()
        {
            return None;
        }
        let picture = instance.picture.clone()?;
        let (op, next) = instance.sheet.direction.change(change)?;
        let ticket = Uuid::new_v4();
        let owner = app.store()?.generation();
        instance.turning = Some(ticket);
        Some((
            Self {
                app: Rc::downgrade(app),
                id,
                ticket,
                owner,
                op,
                next,
            },
            picture,
        ))
    }

    fn commit(&self, pixels: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> bool {
        let Some(app) = DesktopWorkspace::application().filter(|app| {
            self.app.ptr_eq(&Rc::downgrade(app))
                && app
                    .store()
                    .is_some_and(|live| live.generation() == self.owner)
        }) else {
            return false;
        };
        let Some(host) = HOST.get() else { return false };
        let screens = (host.screens)();
        let mut r = app.pins.borrow_mut();
        let Some(pin) = r.managed.rows.get_mut(&self.id).filter(|pin| {
            pin.turning == Some(self.ticket)
                && pin.picture_editor.upgrade().is_none()
                && pin.sheet.icon.is_none()
        }) else {
            return false;
        };
        let Some(size) = pin.image else { return false };
        let (w, h) = self.op.dimensions(size.x as u32, size.y as u32);
        let output_size = Point::new(w.into(), h.into());
        let picture = Picture {
            document: Key {
                bytes: Uuid::new_v4().into_bytes(),
            },
            base: pixels.clone(),
            composite: pixels,
            markup,
            capture: None,
        };
        if picture.size() != Some(output_size) {
            return false;
        }
        let mut sampling = pin.sheet.sampling.clone();
        if crate::pins::colors::orient(&mut sampling, size, self.op).is_none() {
            return false;
        }
        if output_size != size {
            let frame = pin.frame;
            let moved = Rect::new(
                frame.x + (frame.width - frame.height) / 2.,
                frame.y + (frame.height - frame.width) / 2.,
                frame.height,
                frame.width,
            );
            if !pin.adjust(2, moved, &screens) {
                return false;
            }
        }
        pin.sheet.sampling = sampling;
        pin.sheet.direction = self.next;
        pin.image = Some(output_size);
        pin.picture = Some(picture);
        pin.picture_dirty = true;
        pin.turning = None;
        apply(&mut r, self.id, Command::Document);
        true
    }
}

/// Claim the instance synchronously. A close, replacement or library switch
/// invalidates the ticket before the background render can update the view.
pub fn orient(owner: &str, change: Direction, done: impl FnOnce(bool) + 'static) -> bool {
    let (Some(app), Some(runtime)) = (DesktopWorkspace::application(), jobs::runtime()) else {
        return false;
    };
    let Some((request, picture)) = Turn::begin(&app, owner, change) else {
        return false;
    };
    let content = app.tasks.content.clone();
    let op = request.op;
    jobs::task(async move {
        let result = runtime
            .spawn_blocking(move || {
                media::orient(&content, &picture.composite, picture.markup.as_deref(), op)
            })
            .await;
        let success = result
            .is_ok_and(|out| out.is_ok_and(|(pixels, markup)| request.commit(pixels, markup)));
        drop(request);
        done(success);
        Ok(())
    })
}

#[cfg(test)]
mod tests;
