use crate::{
    operations::{Capabilities, Operation, OperationId, UsePurpose, execution::Admission},
    workspace::{
        Application, DesktopWorkspace,
        tasks::{Error, State, Tasks},
    },
};
use std::rc::Rc;

pub(crate) fn capabilities(base: Capabilities) -> impl Fn(&Operation) -> Capabilities {
    let actions = std::cell::OnceCell::new();
    move |op| {
        let mut caps = base;
        if op.purpose() == UsePurpose::Ai
            && let Some(actions) = actions.get_or_init(|| {
                crate::ai::service::Book::desktop().and_then(|book| book.actions().ok())
            })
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
            caps.ai_model = model;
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
        use andthen_core::{
            actions::script::Argument,
            content::access::{Access, Purpose},
        };
        let app = DesktopWorkspace::application()
            .filter(|app| Rc::ptr_eq(&app.tasks, self))
            .ok_or(Error::Retired)?;
        let input = self.original_input(session.id())?;
        let (shortcut, values) = match session.operation().id() {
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
                (
                    Some((id, session.0.intent, session.operation().revision())),
                    Some(values),
                )
            }
            _ => (None, None),
        };
        // Until this receipt is consumed, the execution remains Running.
        // A dropped launch returns the admission through its ordinary guard.
        let template = shortcut.map(|(id, _, _)| id);
        let accept = move |owner: &Application| {
            let accepted = !session.cancelled()
                && session.0.writes.valid()
                && session
                    .selection()
                    .items()
                    .iter()
                    .all(|item| item.current())
                && Access::publish(session.selection(), Purpose::Ai).is_ok()
                && owner.tasks.lookup(session.operation().id())
                    == Some(session.operation().revision());
            let result = if accepted {
                session.0.settle(State::HandedOff)
            } else {
                session.fail(Error::Stale)
            };
            matches!(owner.tasks.finish(result), Ok(State::HandedOff))
        };
        let opened = app.open_material(
            input,
            super::session::Origin::Native("AndThen".into()),
            shortcut,
            move |ticket| {
                super::presenter::open_checked(ticket, template, values, template.is_none(), accept)
            },
        );
        opened.then_some(()).ok_or(Error::Denied)
    }
}
