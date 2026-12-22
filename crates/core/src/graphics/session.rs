//! Policy shared by the frozen desktop, window editor and pinned editor.
//! Capturing a live window can be cancelled until delivery takes ownership.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
pub struct Work {
    pub capturing: bool,
    pub busy: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Event {
    Acquire,
    Commit,
    Acquired,
    Cancel,
    Finished,
}

impl Work {
    pub fn advance(self, event: Event) -> Option<Self> {
        use Event::*;
        match event {
            Acquire | Commit if !self.busy => Some(Self {
                capturing: event == Acquire,
                busy: true,
            }),
            Acquired if self.capturing => Some(Self {
                capturing: false,
                busy: true,
            }),
            Cancel if self.capturing => Some(Self::default()),
            Finished if self.busy => Some(Self::default()),
            _ => None,
        }
    }
    pub fn escape(self, layers: Layers, all: bool) -> Dismiss {
        use Dismiss::*;
        if self.capturing {
            return Session;
        }
        if self.busy {
            return Ignore;
        }
        if all {
            return Session;
        }
        [
            (layers.menu, Menu),
            (layers.recognition, Recognition),
            (layers.crop, Crop),
            (layers.text, Text),
            (layers.picker, Picker),
            (layers.drag, Drag),
            (layers.retry, Feedback),
            (layers.tool, Tool),
        ]
        .into_iter()
        .find_map(|(visible, action)| visible.then_some(action))
        .unwrap_or(Session)
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Layers {
    pub menu: bool,
    pub recognition: bool,
    pub crop: bool,
    pub text: bool,
    pub picker: bool,
    pub drag: bool,
    pub retry: bool,
    pub tool: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Dismiss {
    Ignore,
    Session,
    Menu,
    Recognition,
    Crop,
    Text,
    Picker,
    Drag,
    Feedback,
    Tool,
}

#[cfg(test)]
mod tests {
    use super::{Dismiss, Event::*, Layers, Work};
    #[test]
    fn accepted_delivery_cannot_be_cancelled_or_started_twice() {
        let idle = Work::default();
        let acquiring = idle.advance(Acquire).unwrap();
        assert_eq!(acquiring.advance(Cancel), Some(idle));
        let saving = acquiring.advance(Acquired).unwrap();
        assert_eq!(idle.advance(Commit), Some(saving));
        assert_eq!(saving.advance(Cancel), None);
        assert_eq!(saving.advance(Commit), None);
        assert_eq!(saving.escape(Layers::default(), true), Dismiss::Ignore);
        assert_eq!(saving.advance(Finished), Some(idle));
        assert_eq!(idle.advance(Acquired), None);
    }
    #[test]
    fn escape_unwinds_the_active_layer_first() {
        let idle = Work::default();
        let mut layers = Layers {
            menu: true,
            tool: true,
            recognition: true,
            ..Default::default()
        };
        assert_eq!(idle.escape(layers, false), Dismiss::Menu);
        layers.menu = false;
        assert_eq!(idle.escape(layers, false), Dismiss::Recognition);
        assert_eq!(idle.escape(layers, true), Dismiss::Session);
    }
}
