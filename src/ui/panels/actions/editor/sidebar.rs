use super::*;
use crate::ui::components::sidebar::row;
use gpui_component::scroll::ScrollableElement;

const LIST_WIDTH: Pixels = px(220.);

struct Sidebar(Entity<Actions>);

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        cx.global::<crate::i18n::LocaleChanged>();
        self.0.update(cx, |editor, cx| editor.sidebar(cx))
    }
}

pub(super) fn view(window: &mut Window, cx: &mut Context<Actions>) -> impl IntoElement + use<> {
    let editor = cx.entity();
    window.use_state(cx, |_, _| Sidebar(editor)).cached(
        StyleRefinement::default()
            .flex_none()
            .w(LIST_WIDTH)
            .h_full(),
    )
}

impl Actions {
    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let add = icon_menu(
            "add-script",
            IconName::Plus,
            t!("actions.new_script").into_owned(),
            {
                let view = cx.weak_entity();
                move |menu, _, _| {
                    let new = view.clone();
                    let pick = view.clone();
                    let mut menu = menu
                        .item(
                            PopupMenuItem::new(t!("actions.new_script").into_owned())
                                .icon(IconName::CodeXml)
                                .on_click(move |_, w, cx| {
                                    let _ = new.update(cx, |this, cx| this.new_script(w, cx));
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("actions.import").into_owned())
                                .icon(IconName::FolderInput)
                                .on_click(move |_, w, cx| {
                                    let _ = pick.update(cx, |this, cx| this.import_script(w, cx));
                                }),
                        )
                        .label(t!("actions.builtins").into_owned());
                    for &(name, source) in BUILTINS {
                        let view = view.clone();
                        menu = menu.item(PopupMenuItem::new(format!("{name}.js")).on_click(
                            move |_, w, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.open_source(None, name.into(), source.into(), w, cx)
                                });
                            },
                        ));
                    }
                    menu
                }
            },
        );
        v_flex()
            .size_full()
            .bg(cx.theme().group_box)
            .child(
                h_flex()
                    .h(theme::LIBRARY_HEADER_HEIGHT)
                    .flex_none()
                    .gap_2()
                    .px_4()
                    .border_b_1()
                    .border_color(theme::settings::divider(cx))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .type_style(theme::EMPHASIS)
                            .child(t!("actions.title").into_owned()),
                    )
                    .child(add),
            )
            .child(div().flex_1().min_h_0().child(self.list(cx)))
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut list = v_flex().id("action-list").size_full().p_2().gap_1();
        let active = self.draft.as_ref().filter(|_| self.displayed_modified);
        let dirty = self.pending.iter().chain(active);
        let modified: HashSet<_> = dirty
            .clone()
            .filter_map(|d| match d {
                Draft::Preset(id, _) => Some(*id),
                _ => None,
            })
            .collect();
        for draft in dirty.clone() {
            let Draft::Source(source) = draft else {
                continue;
            };
            if source.script.is_none() {
                let id = source.body.entity_id();
                let name = source.name.read(cx).value();
                let label = if name.trim().is_empty() {
                    t!("actions.new_script").into_owned()
                } else {
                    name.to_string()
                };
                list = list.child(
                    Button::new(("unsaved-source", id))
                        .small()
                        .ghost()
                        .label(format!("• {label}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.resume(|d| d.editor() == Some(id), cx);
                        })),
                );
            }
        }
        for (s, script) in cx.global::<Catalog>().scripts.iter().enumerate() {
            let editing = dirty
                .clone()
                .any(|d| d.script() == Some(s) && !matches!(d, Draft::Preset(..)));
            let header = h_flex()
                .flex_none()
                .gap_1()
                .pl_2()
                .pt_2()
                .when(editing, |d| {
                    d.child(div().text_color(cx.theme().primary).child("•"))
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .type_style(theme::EMPHASIS)
                        .child(script.meta.name.text()),
                )
                .child(icon_button(
                    ("source", s),
                    IconName::CodeXml,
                    t!("actions.source").into_owned(),
                    cx.listener(move |this, _, window, cx| this.edit_script(s, window, cx)),
                ))
                .when(!script.meta.settings.is_empty(), |d| {
                    d.child(icon_button(
                        ("settings", s),
                        IconName::Settings2,
                        t!("actions.settings").into_owned(),
                        cx.listener(move |this, _, window, cx| this.open_settings(s, window, cx)),
                    ))
                })
                .child(icon_button(
                    ("add", s),
                    IconName::Plus,
                    t!("actions.add").into_owned(),
                    cx.listener(move |this, _, window, cx| {
                        this.new_preset(s, Action::default(), window, cx)
                    }),
                ));
            list = list.child(header);
            let mut names = script
                .actions
                .iter()
                .map(|a| (Slot::Saved(a.id), a.name.text()))
                .collect::<Vec<_>>();
            for draft in dirty.clone() {
                if let Draft::Preset((script, key @ Slot::New(_)), Some(p)) = draft
                    && *script == s
                {
                    let name = p.name.read(cx).value();
                    names.push((
                        *key,
                        if name.trim().is_empty() {
                            t!("actions.add").into_owned()
                        } else {
                            name.to_string()
                        },
                    ));
                }
            }
            names.sort_by_key(|(key, _)| match key {
                Slot::Saved(_) => None,
                Slot::New(id) => Some(*id),
            });
            for (a, name) in names {
                let selected = self.selected_preset((s, a));
                let modified = modified.contains(&(s, a));
                list = list.child(
                    row(format!("action-{s}-{a:?}").into(), selected, cx)
                        .accessibility_label(name.clone())
                        .child(
                            h_flex()
                                .w_full()
                                .px_2()
                                .gap_2()
                                .child(icon(&script.meta).size(theme::ICON).text_color(
                                    if selected {
                                        cx.theme().sidebar_primary
                                    } else {
                                        cx.theme().muted_foreground
                                    },
                                ))
                                .child(div().min_w_0().flex_1().truncate().child(name))
                                .when(modified, |d| {
                                    d.child(div().text_color(cx.theme().primary).child("•"))
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.open_preset((s, a), cx))),
                );
            }
        }
        list.overflow_y_scrollbar()
    }
}
