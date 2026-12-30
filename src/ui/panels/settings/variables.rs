use super::super::actions::{save_variable, unavailable, variables};
use super::*;
use crate::ui::components::icon_button;
use andthen_next::actions::Variable;
use gpui_component::{
    Disableable,
    input::{Input, InputState},
};

fn input(
    id: impl Into<ElementId>,
    secret: bool,
    name: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    window.use_keyed_state(id, cx, |w, cx| {
        let value = name
            .map(|key| variables(cx)[key].value.clone())
            .unwrap_or_default();
        InputState::new(w, cx).masked(secret).default_value(value)
    })
}

fn remove(name: String, window: &mut Window, cx: &mut App) {
    let answer = window.prompt(
        PromptLevel::Warning,
        &t!("variables.confirm_delete", name = &name),
        None,
        &[
            PromptButton::Ok(t!("variables.delete").into_owned().into()),
            PromptButton::Cancel(t!("global.cancel").into_owned().into()),
        ],
        cx,
    );
    cx.spawn(async move |cx| {
        if answer.await == Ok(0) {
            cx.update(|cx| {
                save_variable(&name, None, cx);
            });
        }
    })
    .detach();
}

fn create(window: &mut Window, cx: &mut App) -> form::Section {
    let name = input("new-variable-name", false, None, window, cx);
    let kind = window.use_keyed_state("new-variable-type", cx, |_, _| false);
    let secret = *kind.read(cx);
    let picker = form::segmented(
        "variable-type",
        [
            t!("variables.text").into_owned(),
            t!("variables.secret").into_owned(),
        ],
        secret as usize,
        move |i, _, cx| {
            kind.update(cx, |value, cx| {
                *value = *i == 1;
                cx.notify();
            })
        },
        cx,
    );
    // Changing type starts a fresh input so a secret can never become visible.
    let value = input(
        ("new-variable-value", secret as usize),
        secret,
        None,
        window,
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
            let var = Variable::new(value.read(cx).value().to_string(), secret);
            if save_variable(&key, Some(var), cx) {
                name.update(cx, |input, cx| input.set_value("", w, cx));
                value.update(cx, |input, cx| input.set_value("", w, cx));
            }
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

pub(super) fn page(window: &mut Window, cx: &mut App) -> SettingsPage {
    if let Some(message) = unavailable(cx) {
        return SettingsPage::empty(message, cx);
    }
    let mut sections = vec![create(window, cx)];
    let mut rows = vec![];
    for name in variables(cx).keys().cloned().collect::<Vec<_>>() {
        let secret = variables(cx)[&name].secret;
        let value = input(format!("variable-{name}"), secret, Some(&name), window, cx);
        let var = &variables(cx)[&name];
        let hint = match (secret, var.value.is_empty()) {
            (false, _) => t!("variables.example", name = &name),
            (true, true) => t!("variables.missing"),
            (true, false) => t!("variables.secret"),
        };
        let field = Input::new(&value);
        let changed = value.read(cx).value().as_ref() != var.value;
        let key = name.clone();
        let save = icon_button(
            format!("save-{name}"),
            IconName::Check,
            t!("variables.save").into_owned(),
            move |_, _, cx| {
                let mut var = variables(cx)[&key].clone();
                var.value = value.read(cx).value().to_string();
                save_variable(&key, Some(var), cx);
            },
        )
        .disabled(!changed);
        let key = name.clone();
        let delete = icon_button(
            format!("delete-{name}"),
            IconName::Trash,
            t!("variables.delete").into_owned(),
            move |_, w, cx| remove(key.clone(), w, cx),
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
