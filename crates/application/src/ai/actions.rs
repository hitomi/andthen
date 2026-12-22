use crate::{
    operations::{Capabilities, Operation, OperationId, UsePurpose, execution::Admission},
    workspace::{
        DesktopWorkspace,
        tasks::{Error, State, Tasks},
    },
};
use std::rc::Rc;

pub(crate) fn capabilities(base: Capabilities) -> impl Fn(&Operation) -> Capabilities {
    let actions = crate::ai::service::Book::desktop().and_then(|book| book.actions().ok());
    move |op| {
        let mut caps = base;
        if op.purpose() == UsePurpose::Ai
            && let Some(actions) = &actions
        {
            let model = match op.id() {
                OperationId::Template(id) => {
                    let Some(entry) = actions.templates.iter().find(|e| e.enabled_as(id)) else {
                        return caps;
                    };
                    entry.preferred_model().or(actions.default)
                }
                _ => actions.default,
            };
            caps.max_images = actions
                .targets
                .iter()
                .find(|(id, _, _)| Some(*id) == model)
                .map(|(_, _, limit)| (*limit).max(0) as usize);
            caps.ai = caps.max_images.is_some();
        }
        caps
    }
}

impl Tasks {
    pub(crate) fn start_ai(self: &Rc<Self>, session: Admission) -> Result<(), Error> {
        use andthen_core::actions::script::Argument;
        let app = DesktopWorkspace::application()
            .filter(|app| Rc::ptr_eq(&app.tasks, self))
            .ok_or(Error::Retired)?;
        let input = self.original_input(session.id())?;
        let accepted = match session.operation().id() {
            OperationId::Template(id) => {
                let values = session
                    .binding()
                    .arguments()
                    .iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Argument::Text(value) => value.clone(),
                            Argument::Toggle(value) => value.to_string(),
                        };
                        (key.clone(), value)
                    })
                    .collect();
                app.open_shortcut(
                    input,
                    "AndThen",
                    id,
                    Some(values),
                    session.0.intent,
                    session.operation().revision(),
                )
            }
            _ => app.open_ai(input, "AndThen", None, None, true),
        };
        // The conversation owns the turn, cancellation, archive and result.
        if accepted {
            self.finish(session.0.settle(State::HandedOff))?;
            Ok(())
        } else {
            self.finish(session.fail(Error::Denied))?;
            Err(Error::Denied)
        }
    }
}
