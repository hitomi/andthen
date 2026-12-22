//! Menu clicks and registered shortcuts share one workspace admission gate.
//! Only the held cycle shortcut carries a physical key into input delivery.
use super::{ActivationPort, Application, Command, Prepare};
use crate::{follow_up::Failure, input::bubbles, preferences::tools::Shortcut};
use std::cell::RefCell;

struct Action<'a, P> {
    app: &'a Application,
    port: &'a P,
    key: &'a str,
    binding: Option<Shortcut>,
    english: bool,
    failure: RefCell<Option<Failure>>,
}

impl<P: ActivationPort> Action<'_, P> {
    fn input_action(&self, action: &str, binding: Option<Shortcut>) -> bool {
        self.port
            .input(action, binding)
            .unwrap_or_else(|| bubbles::shortcut(action, binding))
    }
}

impl<P: ActivationPort> ActivationPort for Action<'_, P> {
    fn prepare(&self, step: Prepare) -> bool {
        match step {
            Prepare::Recording => {
                self.app.recorder.display() != crate::recording::control::Display::Idle
            }
            Prepare::RetryScreen => {
                self.app.permissions.retry_screen();
                true
            }
            Prepare::CloseTips => {
                crate::ai::presenter::dismiss();
                crate::editor::pad::dismiss_tips();
                true
            }
            Prepare::CloseInput => self.input_action("closeInput", None),
            _ => self.port.prepare(step),
        }
    }
    fn execute(&self, command: Command) -> bool {
        use Command::*;
        let result = match command {
            Visibility => crate::pins::registry::managed::visibility("pins.toggle"),
            Follow => {
                if let Err(error) =
                    self.app
                        .run_bound(self.key, self.english, bubbles::shortcut_input)
                {
                    self.failure.replace(Some(error));
                    return false;
                }
                true
            }
            Peek => self.input_action("peek", None),
            Special => self.input_action("special", None),
            Paste => self.input_action("paste", None),
            Cycle => self.input_action("cycle", self.binding),
            PinClipboard => self.input_action("pin", None),
            CheckScreen | CheckControl => return self.port.execute(command),
            _ => self.port.execute(command),
        };
        if !result {
            self.failure.replace(Some(Failure::Platform));
        }
        result
    }
}

impl Application {
    pub fn activate(
        &self,
        port: &impl ActivationPort,
        key: &str,
        binding: Option<Shortcut>,
        english: bool,
    ) -> Result<(), Failure> {
        let action = Action {
            app: self,
            port,
            key,
            binding,
            english,
            failure: RefCell::default(),
        };
        let editor = key.contains('.').then(|| self.editor());
        self.workspace
            .activate(&action, key, binding.is_some(), editor.as_deref());
        action.failure.into_inner().map_or(Ok(()), Err)
    }

    fn run_bound(
        &self,
        key: &str,
        english: bool,
        observe: impl FnOnce() -> Option<(String, String, String, andthen_core::Rect)>,
    ) -> Result<(), Failure> {
        use crate::{ai::presenter, editor::menu::Selection, editor::pad};
        let generation = self.follow_up.begin();
        let editor = self.editor();
        // Freeze the selected revision before asking AX for anything. The
        // dispatcher checks it again after the potentially reentrant probe.
        let entry = editor
            .menu()
            .and_then(|menu| {
                menu.items
                    .into_iter()
                    .find(|item| item.enabled && item.key() == key)
            })
            .ok_or(Failure::Stale)?;
        let operation = if entry.script {
            crate::operations::OperationId::Script(entry.id)
        } else {
            crate::operations::OperationId::Template(entry.id)
        };
        let observed = self
            .tasks
            .observe_for(operation)
            .map_err(|_| Failure::Stale)?;
        let verify = || {
            self.follow_up.check(generation)?;
            (self.tasks.lookup(operation) == Some(observed.revision))
                .then_some(())
                .ok_or(Failure::Stale)
        };
        let selection = Selection {
            id: entry.id,
            revision: entry.revision,
            overrides: None,
        };
        let (text, app, url, anchor) = observe().ok_or(Failure::Stale)?;
        verify()?;
        if entry.script && text.is_empty() {
            return Err(Failure::Text);
        }
        let input = self
            .tasks
            .observed_text(
                text,
                crate::content::Origin::Selection,
                (!app.is_empty()).then_some(app),
                (!url.is_empty()).then_some(url),
            )
            .map_err(|_| Failure::Stale)?;
        let arguments = editor
            .invocation(entry.script, &selection)
            .ok_or(Failure::Stale)?
            .plan(entry.script, english)?;
        presenter::dismiss();
        verify()?;
        editor
            .invocation(entry.script, &selection)
            .ok_or(Failure::Stale)?;
        let opened = if entry.script {
            pad::open(
                pad::Request {
                    intent: Some(observed.id),
                    script: Some(selection.id),
                    revision: Some(selection.revision),
                    anchor: (anchor.width > 0. && anchor.height > 0.).then_some([
                        anchor.x,
                        anchor.y,
                        anchor.width,
                        anchor.height,
                    ]),
                    arguments,
                    ..Default::default()
                },
                input,
            )
        } else {
            self.open_shortcut(
                input,
                if english { "Shortcut" } else { "快捷键" },
                selection.id,
                arguments,
                observed.id,
                observed.revision,
            )
        };
        opened.then_some(()).ok_or(Failure::Platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Port {
        allowed: bool,
        commands: RefCell<Vec<Command>>,
        actions: RefCell<Vec<(String, Option<Shortcut>)>>,
    }

    impl ActivationPort for Port {
        fn input(&self, action: &str, binding: Option<Shortcut>) -> Option<bool> {
            self.actions.borrow_mut().push((action.to_owned(), binding));
            Some(true)
        }
        fn prepare(&self, _: Prepare) -> bool {
            false
        }
        fn execute(&self, command: Command) -> bool {
            self.commands.borrow_mut().push(command);
            match command {
                Command::CheckScreen | Command::CheckControl => self.allowed,
                Command::ControlGuide | Command::ScreenGuide => true,
                _ => false,
            }
        }
    }

    #[test]
    fn shortcut_freezes_before_observation_and_rejects_superseded_or_replaced_definition() {
        let root = std::env::temp_dir().join(format!("andthen-shortcut-{}", uuid::Uuid::new_v4()));
        let app = Application::new(andthen_storage::live::Live::open(&root, false, 4096).unwrap());
        let editor = app.editor();
        assert!(editor.prepare_local(false));
        let entry = editor
            .menu()
            .unwrap()
            .items
            .into_iter()
            .find(|item| item.script && item.enabled)
            .unwrap();
        let key = entry.key();
        let selection = || {
            Some((
                "字词".to_string(),
                String::new(),
                String::new(),
                andthen_core::Rect::default(),
            ))
        };
        assert_eq!(
            app.run_bound("script.unknown", false, || panic!(
                "disabled key sampled the device"
            )),
            Err(Failure::Stale)
        );
        assert_eq!(
            app.run_bound(&key, false, || {
                assert!(app.tasks.blocks_close());
                app.follow_up.begin();
                selection()
            }),
            Err(Failure::Superseded)
        );
        assert_eq!(
            app.run_bound(&key, false, || {
                for (op, value) in [
                    ("action.select", ""),
                    ("action.body", "return 'changed'"),
                    ("action.save", ""),
                ] {
                    editor.edit_local(
                        crate::Command {
                            op,
                            id: &key,
                            value,
                        },
                        |_, _| 1,
                    );
                }
                let next = editor
                    .menu()
                    .unwrap()
                    .items
                    .into_iter()
                    .find(|item| item.key() == key)
                    .unwrap();
                assert_ne!(entry.revision, next.revision);
                selection()
            }),
            Err(Failure::Stale)
        );
        assert!(app.tasks.pending().is_empty());
        assert!(!app.tasks.blocks_close());
        drop((app, editor));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn permission_guidance_is_not_an_activation_error_and_never_reads_input() {
        let app = Application::default();
        let port = Port::default();
        assert!(app.activate(&port, "专用复制", None, false).is_ok());
        assert!(app.activate(&port, "截图", None, false).is_ok());
        assert_eq!(
            port.commands.take(),
            [
                Command::CheckControl,
                Command::ControlGuide,
                Command::CheckScreen,
                Command::ScreenGuide
            ]
        );
        assert!(port.actions.take().is_empty());
    }

    #[test]
    fn cycle_uses_a_held_shortcut_and_platform_failure_is_reported() {
        let app = Application::default();
        let port = Port {
            allowed: true,
            ..Default::default()
        };
        let key = Shortcut {
            code: 9,
            modifiers: 0x100,
        };
        assert!(app.activate(&port, "循环选择", None, false).is_ok());
        assert!(app.activate(&port, "循环选择", Some(key), false).is_ok());
        assert_eq!(
            port.actions.take(),
            [("paste".to_owned(), None), ("cycle".to_owned(), Some(key))]
        );
        assert!(matches!(
            app.activate(&port, "截图", None, false),
            Err(Failure::Platform)
        ));
        assert_eq!(port.actions.take(), [("closeInput".to_owned(), None)]);
        assert_eq!(port.commands.take().last(), Some(&Command::Capture));
    }
}
