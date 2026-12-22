//! One workflow per pinned window, including multiple views of one image.
//! The host applies presentation changes and encodes the current plist only
//! when a write is issued. After submission the store's outbox owns retries.
pub mod colors;
mod layout;
mod recovery;
pub mod registry;
pub mod text;
mod travel;
use andthen_core::pins::session::{Checkpoint as CheckpointState, Save, andthen_pin_checkpoint};

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub opacity: f64,
    pub font: f64,
    pub hidden: bool,
    pub pass: bool,
}

pub struct Window {
    settings: Settings,
    generation: u64,
    pending: bool,
    closed: bool,
    travel: travel::Travel,
}

pub enum Command {
    Created,
    Changed(Settings),
    Visibility(bool),
    Pass(bool),
    Opacity(f64),
    Font(f64),
    Timer(u64),
    Document,
    Checkpoint,
    Shutdown,
    Close,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    None,
    Schedule,
    State,
    Document,
    Snapshot,
    FinishText,
    FinishMarkup,
    Cancel,
    Remove,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    None,
    Hide,
    Show,
    EnablePass,
    DisablePass,
    Opacity,
    Font,
}

#[repr(C)]
pub struct Step {
    pub settings: Settings,
    pub generation: u64,
    pub delay_ms: u16,
    pub write: Write,
    pub presentation: Presentation,
}

#[repr(C)]
#[derive(Default)]
pub struct Editor {
    pub revision: i64,
    pub saved: i64,
    pub composing: bool,
    pub unfinished: bool,
}

impl Window {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            generation: 0,
            pending: false,
            closed: false,
            travel: travel::Travel::default(),
        }
    }

    fn step(&self, write: Write, presentation: Presentation) -> Step {
        Step {
            settings: self.settings,
            generation: self.generation,
            delay_ms: if write == Write::Schedule { 400 } else { 0 },
            write,
            presentation,
        }
    }

    pub fn apply(&mut self, command: Command, editor: Editor) -> Step {
        use Command::*;
        let mut view = Presentation::None;
        if self.closed {
            return self.step(Write::None, view);
        }
        let write = match command {
            Created => Write::State,
            Document => Write::Document,
            Changed(settings) => {
                self.settings = settings;
                Write::Schedule
            }
            Visibility(hidden) => {
                // The inspector may have attached since the last projection,
                // including while restoring a pin. Reconcile its ownership
                // even when the persisted visibility needs no new write.
                view = if hidden {
                    Presentation::Hide
                } else {
                    Presentation::Show
                };
                if hidden == self.settings.hidden {
                    return self.step(Write::None, view);
                }
                self.settings.hidden = hidden;
                Write::Schedule
            }
            Pass(pass) if !editor.composing && pass != self.settings.pass => {
                self.settings.pass = pass;
                view = if pass {
                    Presentation::EnablePass
                } else {
                    Presentation::DisablePass
                };
                Write::Schedule
            }
            Opacity(value) if (0.15..=1.).contains(&value) && self.settings.opacity != value => {
                self.settings.opacity = value;
                view = Presentation::Opacity;
                Write::Schedule
            }
            Font(value) if (10.0..=48.).contains(&value) && self.settings.font != value => {
                self.settings.font = value;
                view = Presentation::Font;
                Write::Schedule
            }
            Timer(ticket) if self.pending && ticket == self.generation => Write::State,
            Checkpoint => {
                let check = CheckpointState {
                    shutdown: false,
                    composing: editor.composing,
                    editing: editor.revision >= 0,
                    unfinished: editor.unfinished,
                    changed: editor.revision > 0 && editor.revision != editor.saved,
                    pending: self.pending,
                };
                match andthen_pin_checkpoint(check) {
                    Save::Skip => Write::None,
                    Save::State => Write::State,
                    // Rendering can fail. Preserve any pending layout until
                    // the platform actually supplies a complete document.
                    Save::Document => Write::Snapshot,
                    Save::FinishText => Write::FinishText,
                    Save::FinishMarkup => Write::FinishMarkup,
                }
            }
            Shutdown | Close => {
                self.closed = true;
                if matches!(command, Close) {
                    Write::Remove
                } else {
                    Write::Cancel
                }
            }
            _ => Write::None,
        };
        match write {
            Write::Schedule => {
                self.generation = self.generation.wrapping_add(1);
                self.pending = true;
            }
            Write::State | Write::Document | Write::Cancel | Write::Remove => self.pending = false,
            _ => {}
        }
        self.step(write, view)
    }
}

#[repr(C)]
pub struct Request {
    pub settings: Settings,
    pub editor: Editor,
    pub generation: u64,
    pub value: f64,
    pub command: u8,
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;

    fn window() -> Window {
        Window::new(Settings {
            opacity: 1.,
            font: 15.,
            hidden: false,
            pass: false,
        })
    }

    #[test]
    fn changing_settings_coalesces_writes_and_rejects_stale_ticks() {
        let mut pin = window();
        let mut send = |cmd| pin.apply(cmd, Editor::default());
        let old = send(Visibility(true));
        let repeated = send(Visibility(true));
        assert_eq!(repeated.presentation, Presentation::Hide);
        assert_eq!(repeated.write, Write::None);
        assert_eq!(repeated.generation, old.generation);
        let new = send(Opacity(0.6));
        assert_eq!(old.presentation, Presentation::Hide);
        assert!(new.settings.hidden);
        assert_eq!(new.write, Write::Schedule);
        assert_eq!(send(Opacity(0.6)).write, Write::None);
        assert_eq!(send(Timer(old.generation)).write, Write::None);
        assert_eq!(send(Timer(new.generation)).write, Write::State);
        assert_eq!(send(Checkpoint).write, Write::None);
    }

    #[test]
    fn snapshots_preserve_dirty_state_until_the_editor_supplies_bytes() {
        let mut pin = window();
        let pending = pin.apply(Font(20.), Editor::default());
        let editor = || Editor {
            revision: 4,
            saved: 2,
            ..Default::default()
        };
        assert_eq!(pin.apply(Checkpoint, editor()).write, Write::Snapshot);
        assert_eq!(
            pin.apply(Timer(pending.generation), editor()).write,
            Write::State
        );
        assert_eq!(pin.apply(Checkpoint, editor()).write, Write::Snapshot);
        assert_eq!(pin.apply(Document, editor()).write, Write::Document);
        assert_eq!(
            pin.apply(
                Checkpoint,
                Editor {
                    saved: 4,
                    ..editor()
                }
            )
            .write,
            Write::None
        );
    }

    #[test]
    fn close_invalidates_timers_without_reopening_or_removing_twice() {
        let mut pin = window();
        let mut send = |cmd| pin.apply(cmd, Editor::default()).write;
        assert_eq!(send(Created), Write::State);
        assert_eq!(send(Pass(true)), Write::Schedule);
        assert_eq!(send(Close), Write::Remove);
        for late in [Timer(1), Font(11.), Document, Close] {
            assert_eq!(send(late), Write::None);
        }
        assert_eq!(
            window().apply(Shutdown, Editor::default()).write,
            Write::Cancel
        );
    }

    #[test]
    fn composing_text_blocks_click_through_and_forced_checkpoints() {
        let mut pin = window();
        let typing = || Editor {
            composing: true,
            ..Default::default()
        };
        let pass = pin.apply(Pass(true), typing());
        assert!(!pass.settings.pass);
        assert_eq!(pass.write, Write::None);
        assert_eq!(pin.apply(Checkpoint, typing()).write, Write::FinishText);
        assert_eq!(
            pin.apply(
                Checkpoint,
                Editor {
                    unfinished: true,
                    ..Default::default()
                }
            )
            .write,
            Write::FinishMarkup
        );
    }
}
