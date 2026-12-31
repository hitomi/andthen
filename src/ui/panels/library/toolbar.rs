use super::*;
use crate::ui::components::ICON_BUTTON_SIZE;

impl LibraryPanel {
    pub(super) fn toolbar(&self, actions_inset: Pixels, cx: &Context<Self>) -> Div {
        let preview = self.preview.is_some();
        let title: SharedString = if preview {
            self.selected_item()
                .map(asset::title)
                .unwrap_or_default()
                .into()
        } else {
            self.current_folder()
                .and_then(|f| {
                    if let Some(name) = f.path.file_name() {
                        Some(name.to_string_lossy().into_owned().into())
                    } else {
                        self.roots.get(&f.library).map(|r| r.node.label.clone())
                    }
                })
                .unwrap_or_else(|| t!("library.all").into_owned().into())
        };
        let scanning = match self.current_library() {
            Some(id) => self.roots.get(&id).is_some_and(|root| root.scanning),
            None => self.roots.values().any(|root| root.scanning),
        };
        h_flex()
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .flex_shrink_0()
            .px_4()
            .gap_2()
            .when(self.immersive && cfg!(target_os = "macos"), |d| {
                d.pl(crate::ui::components::sidebar::COLLAPSED)
            })
            .when(preview, |d| {
                d.child(icon_button(
                    "back",
                    IconName::ArrowLeft,
                    shortcut_hint(t!("library.back").into_owned(), "library", "back", cx),
                    cx.listener(|this, _, _, cx| this.close_preview(cx)),
                ))
            })
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(title),
            )
            .when(preview, |d| {
                let pos = self.selected().unwrap_or_default() + 1;
                d.child(
                    div()
                        .type_style(theme::CAPTION)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "{pos} / {}{}",
                            self.items().len(),
                            if self.has_more() { "+" } else { "" }
                        )),
                )
            })
            .when_some(
                self.pending_folder.clone().filter(|_| !preview),
                |d, path| {
                    d.child(
                        Button::new("pending-screenshots")
                            .small()
                            .ghost()
                            .icon(IconName::Folder)
                            .label(t!("library.pending").into_owned())
                            .on_click(move |_, _, cx| cx.open_with_system(&path)),
                    )
                },
            )
            .when(scanning && !preview, |d| {
                d.child(Spinner::new().small())
                    .child(t!("library.scanning").into_owned())
            })
            .when(
                self.immersive || (!cx.global::<Layout>().details && !self.roots.is_empty()),
                |d| d.pr(actions_inset),
            )
    }

    // The buttons stay fixed above the inspector as it slides in and out.
    pub(super) fn toolbar_actions(&self, window: &Window, cx: &Context<Self>) -> (Div, Pixels) {
        let actions = self.buttons(cx);
        let space = cx.theme().spacing_tokens();
        let inset =
            space.lg + (ICON_BUTTON_SIZE * window.rem_size() + space.sm) * actions.len() as f32;
        let bar = h_flex()
            .absolute()
            .top_0()
            .right(space.lg)
            .gap(space.sm)
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .children(actions);
        (bar, inset)
    }

    fn buttons(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        if self.roots.is_empty() {
            return actions;
        }
        if self.preview.is_some() {
            if !self.immersive && !cx.global::<Layout>().details {
                actions.extend(self.asset_buttons(cx));
            }
            let (icon, label) = if self.immersive {
                (IconName::Shrink, t!("library.exit_focus"))
            } else {
                (IconName::Expand, t!("library.focus"))
            };
            actions.push(
                icon_button(
                    "focus",
                    icon,
                    shortcut_hint(label.into_owned(), "library", "focus", cx),
                    cx.listener(|this, _, _, cx| this.toggle_focus(cx)),
                )
                .into_any_element(),
            );
            if self.immersive {
                return actions;
            }
        } else {
            if let Some(id) = self
                .current_library()
                .or_else(|| self.selected_item().map(|item| item.library))
            {
                actions.push(
                    icon_button(
                        "library-settings",
                        IconName::Settings,
                        t!("library.settings").into_owned(),
                        cx.listener(move |this, _, _, cx| this.open_settings(id, cx)),
                    )
                    .into_any_element(),
                );
            }
            actions.push(
                icon_button(
                    "refresh",
                    IconName::RefreshCw,
                    shortcut_hint(t!("library.refresh").into_owned(), "library", "refresh", cx),
                    cx.listener(|this, _, _, cx| this.refresh(cx)),
                )
                .into_any_element(),
            );
            actions.push(self.import_button(cx));
        }
        actions.push(
            icon_button(
                "details",
                IconName::PanelRight,
                shortcut_hint(t!("library.details").into_owned(), "library", "details", cx),
                cx.listener(|this, _, _, cx| this.toggle_details(cx)),
            )
            .into_any_element(),
        );
        actions
    }
}
