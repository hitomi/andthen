use super::*;
use crate::ui::components::{
    dropdown::dropdown,
    form::{self, SettingsPage, section, setting, toggle},
    icon_button,
};
use crate::ui::theme::Typography;
use andthen_next::library::Filing;
use gpui_component::input::{Input, InputEvent, InputState};

pub(super) struct LibraryPage {
    id: i64,
    path: String,
    options: Options,
}

impl LibraryPanel {
    pub(super) fn leave_settings(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn open_settings(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(root) = self.roots.get(&id) else {
            return;
        };
        self.immersive = false;
        self.editing = Some(LibraryPage {
            id,
            path: root.path.display().to_string(),
            options: root.options.clone(),
        });
        self.preview = None;
        cx.notify();
    }

    fn finish_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_settings(cx);
        window.focus(&self.focus, cx);
    }
}

impl LibraryPage {
    pub(super) fn render(&self, window: &mut Window, cx: &mut Context<LibraryPanel>) -> Div {
        let id = self.id as usize;
        let name = window.use_keyed_state(("library-name", id), cx, |w, cx| {
            InputState::new(w, cx).default_value(self.options.name.clone())
        });
        let inbox = window.use_keyed_state(("library-inbox", id), cx, |w, cx| {
            cx.subscribe(&cx.entity(), |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            InputState::new(w, cx)
                .default_value(self.options.inbox.to_string_lossy().into_owned())
                .placeholder(t!("library.root").into_owned())
        });
        let mut options = self.options.clone();
        options.inbox = inbox.read(cx).value().trim().into();
        let example = options
            .filing_folder("image.png".as_ref())
            .join("image.png");
        let view = cx.weak_entity();
        let filing = dropdown(
            "filing",
            t!("library.filing").into_owned(),
            options.filing,
            [
                Filing::None,
                Filing::Type,
                Filing::Year,
                Filing::YearMonth,
                Filing::YearMonthDay,
                Filing::TypeYearMonth,
            ],
            |mode| {
                match mode {
                    Filing::None => t!("library.filing_root"),
                    Filing::Type => t!("library.filing_type"),
                    Filing::Year => t!("library.filing_year"),
                    Filing::YearMonth => t!("library.filing_month"),
                    Filing::YearMonthDay => t!("library.filing_date"),
                    Filing::TypeYearMonth => t!("library.filing_type_month"),
                }
                .into_owned()
            },
            move |mode, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(page) = &mut this.editing {
                        page.options.filing = mode;
                        cx.notify();
                    }
                });
            },
        );
        let change = |set: fn(&mut Options, bool)| {
            cx.listener(move |this, value: &bool, _, cx| {
                if let Some(page) = &mut this.editing {
                    set(&mut page.options, *value);
                    cx.notify();
                }
            })
        };
        let field = |key: &'static str, input: &Entity<InputState>, description: String| {
            form::field(t!(key).into_owned(), Input::new(input), description, cx)
        };
        let form = SettingsPage::new([
            section(
                "library-info",
                t!("library.title").into_owned(),
                [
                    field("library.name", &name, self.path.clone()),
                    toggle(
                        "library.read_only",
                        None,
                        options.read_only,
                        change(|o, v| o.read_only = v),
                        cx,
                    ),
                    toggle(
                        "library.local_meta",
                        Some(t!("library.local_meta_hint").into_owned()),
                        options.new_metadata_local,
                        change(|o, v| o.new_metadata_local = v),
                        cx,
                    ),
                ],
                cx,
            ),
            section(
                "library-filing",
                t!("library.storage").into_owned(),
                [
                    setting(t!("library.filing").into_owned(), None, filing, cx),
                    field(
                        "library.inbox",
                        &inbox,
                        t!("library.example", path = example.display()).into_owned(),
                    ),
                ],
                cx,
            ),
        ]);
        let header = h_flex()
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .flex_none()
            .px_4()
            .gap_2()
            .child(icon_button(
                "back",
                IconName::ArrowLeft,
                t!("settings.back").into_owned(),
                cx.listener(|this, _, w, cx| this.finish_settings(w, cx)),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(self.options.name.clone()),
            )
            .child(
                Button::new("cancel")
                    .small()
                    .ghost()
                    .label(t!("global.cancel").into_owned())
                    .on_click(cx.listener(|this, _, w, cx| this.finish_settings(w, cx))),
            )
            .child(
                Button::new("save")
                    .small()
                    .primary()
                    .bg(cx.theme().blue)
                    .label(t!("library.save").into_owned())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let Some(page) = &this.editing else { return };
                        let mut options = page.options.clone();
                        let value = name.read(cx).value();
                        if !value.trim().is_empty() {
                            options.name = value.trim().to_owned();
                        }
                        options.inbox = inbox.read(cx).value().trim().into();
                        LibraryPanel::save_options(page.id, options, cx);
                        this.finish_settings(w, cx);
                    })),
            );
        v_flex()
            .size_full()
            .child(
                header
                    .type_style(theme::LABEL)
                    .bg(theme::settings::background(cx)),
            )
            .child(form.render(("library-options", id).into(), "library.settings", cx))
    }
}
