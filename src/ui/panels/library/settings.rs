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
    options: Options,
    saving: Option<EntityId>,
    error: Option<String>,
}

impl LibraryPanel {
    pub(in crate::ui) fn leave_settings(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn open_settings(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(root) = self.roots.get_mut(&id) else {
            return;
        };
        root.draft.get_or_insert_with(|| LibraryPage {
            options: root.options.clone(),
            saving: None,
            error: None,
        });
        // A context click doesn't select the library in the tree.
        if self
            .scope
            .as_deref()
            .is_none_or(|key| sidebar::location(key).0 != id)
        {
            let key = root.node.id.clone();
            self.tree.update(cx, |tree, cx| {
                tree.set_selected_index(tree.index_of(&key), cx)
            });
            self.scope = Some(key);
            self.browse(cx);
        } else {
            self.close_preview(cx);
        }
        self.editing = Some(id);
        cx.notify();
    }

    fn draft(&mut self, id: i64) -> Option<&mut LibraryPage> {
        self.roots.get_mut(&id)?.draft.as_mut()
    }

    fn finish_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_settings(cx);
        window.focus(&self.focus, cx);
    }
}

impl LibraryPage {
    fn save(&mut self, id: i64, editor: EntityId, window: &Window, cx: &mut Context<LibraryPanel>) {
        self.saving = Some(editor);
        self.error = None;
        cx.notify();
        let options = self.options.clone();
        let mut configured = options.clone();
        configured.name = configured.name.trim().to_owned();
        configured.inbox = configured.inbox.to_string_lossy().trim().into();
        let write = cx.background_spawn(async move {
            Libraries::local()?.configure(id, configured.clone())?;
            Ok::<_, anyhow::Error>(configured)
        });
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = write.await;
            let _ = this.update(cx, |panel, cx| {
                let result = result.map(|configured| {
                    if let Some(root) = panel.roots.get_mut(&id) {
                        root.options = configured;
                        root.update_label();
                    }
                    panel.sync_tree(cx);
                    cx.refresh_windows();
                });
                let Some(root) = panel.roots.get_mut(&id) else {
                    return;
                };
                let Some(page) = root
                    .draft
                    .as_mut()
                    .filter(|page| page.saving == Some(editor))
                else {
                    return;
                };
                page.saving = None;
                if let Err(err) = result {
                    page.error =
                        Some(t!("library.options_failed", error = err.to_string()).into_owned());
                } else if page.options == options {
                    root.draft = None;
                    if panel.editing == Some(id) {
                        panel.leave_settings(cx);
                        let _ = handle.update(cx, |_, window, cx| window.focus(&panel.focus, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render(
        &self,
        id: i64,
        root: &LibraryRoot,
        window: &mut Window,
        cx: &mut Context<LibraryPanel>,
    ) -> Div {
        let options = &self.options;
        // Kit binds focus and text input to a window. Only the draft outlives it.
        let mut input = |key: &'static str,
                         value: String,
                         placeholder: String,
                         set: fn(&mut Options, String)| {
            let view = cx.weak_entity();
            window.use_keyed_state(
                (key, id as usize),
                cx,
                |window, cx: &mut Context<InputState>| {
                    cx.subscribe_self(move |input, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            let _ = view.update(cx, |panel, cx| {
                                if let Some(page) = panel.draft(id) {
                                    set(&mut page.options, input.value().to_string());
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .detach();
                    InputState::new(window, cx)
                        .default_value(value)
                        .placeholder(placeholder)
                },
            )
        };
        let name = input(
            "library-name",
            options.name.clone(),
            root.options.name.clone(),
            |o, v| o.name = v,
        );
        let inbox = input(
            "library-inbox",
            options.inbox.to_string_lossy().into_owned(),
            t!("library.root").into_owned(),
            |o, v| o.inbox = v.into(),
        );
        let editor = name.entity_id();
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
                    if let Some(page) = this.draft(id) {
                        page.options.filing = mode;
                        cx.notify();
                    }
                });
            },
        );
        let change = |set: fn(&mut Options, bool)| {
            cx.listener(move |this, value: &bool, _, cx| {
                if let Some(page) = this.draft(id) {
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
                    field("library.name", &name, root.path.display().to_string()),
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
                    .child(root.options.name.clone()),
            )
            .child(
                Button::new("cancel")
                    .small()
                    .ghost()
                    .label(t!("global.cancel").into_owned())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(root) = this.roots.get_mut(&id) {
                            root.draft = None;
                        }
                        this.finish_settings(w, cx);
                    })),
            )
            .child(
                Button::new("save")
                    .small()
                    .primary()
                    .bg(cx.theme().blue)
                    .label(t!("library.save").into_owned())
                    .loading(self.saving.is_some())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(root) = this.roots.get_mut(&id)
                            && let Some(page) = &mut root.draft
                        {
                            if page.options.name.trim().is_empty() {
                                page.options.name.clone_from(&root.options.name);
                            }
                            page.save(id, editor, w, cx);
                        }
                    })),
            );
        v_flex()
            .size_full()
            .child(
                header
                    .type_style(theme::LABEL)
                    .bg(theme::settings::background(cx)),
            )
            .when_some(self.error.clone(), |page, error| {
                page.child(
                    div()
                        .px_4()
                        .type_style(theme::DESCRIPTION)
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .child(form.render(
                ("library-options", id as usize).into(),
                "library.settings",
                cx,
            ))
    }
}
