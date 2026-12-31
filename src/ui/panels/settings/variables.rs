use super::super::actions::{
    delete_variable, load_warning, placeholder, save_variable, unavailable, variables,
};
use super::*;
use crate::ui::components::icon_button;
use andthen::actions::Variable;
use gpui_component::{
    Disableable,
    input::{Input, InputEvent, InputState},
};
use std::collections::HashMap;

// Keep only the live editing state here. Saved values still come from the catalog.
pub(super) struct Inputs {
    name: Entity<InputState>,
    value: Entity<InputState>,
    existing: HashMap<String, Entity<InputState>>,
}

fn input(
    value: &str,
    secret: bool,
    window: &mut Window,
    cx: &mut Context<Settings>,
) -> Entity<InputState> {
    let field = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(secret)
            .default_value(value.to_owned())
    });
    cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    field
}

fn create(inputs: &Inputs, cx: &Context<Settings>) -> form::Section {
    let name = inputs.name.clone();
    let value = inputs.value.clone();
    let secret = value.read(cx).presentation().is_masked();
    let masked = value.clone();
    let picker = form::segmented(
        "variable-type",
        [
            t!("variables.text").into_owned(),
            t!("variables.secret").into_owned(),
        ],
        secret as usize,
        cx.listener(move |_, i, window, cx| {
            masked.update(cx, |value, cx| value.set_masked(*i == 1, window, cx));
            cx.notify();
        }),
        cx,
    );
    let key = name.read(cx).value().trim().to_owned();
    let duplicate = variables(cx).contains_key(&key);
    let valid = !key.is_empty()
        && key
            .chars()
            .enumerate()
            .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()));
    let note = if duplicate {
        t!("variables.duplicate")
    } else {
        t!("variables.name_hint")
    };
    let name_row = form::field(
        t!("variables.name").into_owned(),
        Input::new(&name),
        note.into_owned(),
        cx,
    );
    let kind_row = setting(t!("variables.type").into_owned(), None, picker, cx);
    let hint = if secret {
        t!("variables.secret_hint")
    } else {
        t!("variables.text_hint")
    };
    let field = Input::new(&value);
    let empty = value.read(cx).value().is_empty();
    let add = icon_button(
        "add-variable",
        IconName::Plus,
        t!("variables.add").into_owned(),
        move |_, w, cx| {
            let entered = value.read(cx).value();
            let var = Variable::new(entered.to_string(), secret);
            let save = save_variable(&key, var, cx);
            let name = name.clone();
            let value = value.clone();
            let key = key.clone();
            w.spawn(cx, async move |cx| {
                if save.await.is_some() {
                    let _ = cx.update(|window, cx| {
                        if name.read(cx).value().trim() == key && value.read(cx).value() == entered
                        {
                            name.update(cx, |input, cx| input.set_value("", window, cx));
                            value.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    });
                }
            })
            .detach();
        },
    )
    .disabled(duplicate || !valid || empty);
    let value_row = form::field(
        t!("variables.value").into_owned(),
        field.suffix(add),
        hint.into_owned(),
        cx,
    );
    section(
        "new-variable",
        t!("variables.new").into_owned(),
        [name_row, kind_row, value_row],
        cx,
    )
}

pub(super) fn page(
    settings: &mut Settings,
    window: &mut Window,
    cx: &mut Context<Settings>,
) -> SettingsPage {
    if unavailable(cx) {
        return SettingsPage::empty(load_warning(cx), cx);
    }
    let inputs = settings.variables.get_or_insert_with(|| Inputs {
        name: input("", false, window, cx),
        value: input("", false, window, cx),
        existing: HashMap::new(),
    });
    inputs
        .existing
        .retain(|name, _| variables(cx).contains_key(name));
    let mut sections = vec![create(inputs, cx)];
    let mut rows = vec![];
    for name in variables(cx).keys().cloned().collect::<Vec<_>>() {
        let secret = variables(cx)[&name].secret;
        let value = inputs
            .existing
            .entry(name.clone())
            .or_insert_with(|| input(&variables(cx)[&name].value.clone(), secret, window, cx))
            .clone();
        let stored = secret
            && variables(cx)[&name].credential.is_some()
            && variables(cx)[&name].value.is_empty();
        let tip = if stored {
            t!("actions.saved_key").into_owned()
        } else {
            String::new()
        };
        placeholder(&value, tip, window, cx);
        let var = &variables(cx)[&name];
        let hint = match (secret, var.credential.is_none()) {
            (false, _) => t!("variables.example", name = &name),
            (true, true) => t!("variables.missing"),
            (true, false) => t!("variables.secret"),
        };
        let field = Input::new(&value);
        let changed = value.read(cx).value().as_ref() != var.value;
        let clear = !changed && stored;
        let key = name.clone();
        let draft = value.clone();
        let save = icon_button(
            format!("save-{name}"),
            if clear { IconName::X } else { IconName::Check },
            if clear {
                t!("actions.clear_key")
            } else {
                t!("variables.save")
            }
            .into_owned(),
            move |_, _, cx| {
                let mut var = variables(cx)[&key].clone();
                var.value = value.read(cx).value().to_string();
                save_variable(&key, var, cx).detach();
            },
        )
        .disabled(!changed && !clear);
        let key = name.clone();
        let view = cx.weak_entity();
        let delete = icon_button(
            format!("delete-{name}"),
            IconName::Trash,
            t!("variables.delete").into_owned(),
            move |_, w, cx| {
                let draft = draft.clone();
                let view = view.clone();
                delete_variable(key.clone(), w, cx, move |name, cx| {
                    let _ = view.update(cx, |settings, _| {
                        if let Some(inputs) = &mut settings.variables {
                            inputs.existing.insert(name.to_owned(), draft.clone());
                        }
                    });
                });
            },
        );
        rows.push(form::field(
            name,
            field.suffix(h_flex().child(save).child(delete)),
            hint.into_owned(),
            cx,
        ));
    }
    if !rows.is_empty() {
        sections.push(section(
            "variables",
            t!("variables.shared").into_owned(),
            rows,
            cx,
        ));
    }
    SettingsPage::new(sections)
}
