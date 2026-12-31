use super::*;
use crate::ui::panels::file_size;
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_component::{label::Label, separator::Separator, tag::Tag, tooltip::Tooltip};

const POSTER: Pixels = px(176.);

// Read only the image header and respect the rotation applied by the viewer.
fn image_dimensions(path: PathBuf) -> Option<(u32, u32)> {
    use image::{ImageDecoder, metadata::Orientation::*};
    let mut decoder = image::ImageReader::open(path).ok()?.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    match decoder.orientation().ok()? {
        Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH => Some((h, w)),
        _ => Some((w, h)),
    }
}

impl LibraryPanel {
    pub(super) fn toggle_details(&mut self, cx: &mut Context<Self>) {
        Layout::update(cx, |s| s.details = !s.details);
        cx.notify();
    }

    pub(super) fn with_inspector(
        &self,
        body: Div,
        actions_inset: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let surface = div().size_full().relative();
        if self.immersive {
            return surface.child(body);
        }
        let details_width = px(220.)..px(420.);
        let split = window.use_keyed_state("details-size", cx, |_, _| ResizableState::default());
        let width = split.read(cx).sizes().get(1).copied().unwrap_or_else(|| {
            px(cx.global::<Layout>().details_width).clamp(details_width.start, details_width.end)
        });
        let content = v_flex()
            .size_full()
            .type_style(theme::LABEL)
            .child(
                h_flex()
                    .h(theme::LIBRARY_HEADER_HEIGHT)
                    .flex_shrink_0()
                    .pl_4()
                    .pr(actions_inset)
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .type_style(theme::EMPHASIS)
                            .child(t!("library.details").into_owned()),
                    ),
            )
            .child(div().flex_1().min_h_0().child(container_query(
                cx.processor(|this, _, window, cx| this.info(window, cx)),
            )));
        let sidebar = crate::ui::components::sidebar::inspector(cx);
        let motion = SpringAnimation::new(theme::SIDEBAR_SPRING).to(cx.global::<Layout>().details);
        let layout =
            h_flex()
                .size_full()
                .with_spring("library-details", motion, move |row, phase| {
                    let visible = phase.interpolate_clamped(px(0.), width);
                    if visible == width {
                        return row.child(
                            h_resizable("library-split")
                                .with_state(&split)
                                .on_resize(|split, _, cx| {
                                    if let Some(width) = split.read(cx).sizes().get(1).copied() {
                                        Layout::update(cx, |s| s.details_width = width.as_f32());
                                    }
                                })
                                .child(
                                    resizable_panel()
                                        .size_range(px(200.)..px(5000.))
                                        .child(body),
                                )
                                .child(
                                    resizable_panel()
                                        .size(width)
                                        .size_range(details_width)
                                        .child(sidebar.child(content)),
                                ),
                        );
                    }
                    // Clip a full-width inspector so labels and the preview don't reflow mid-slide.
                    row.child(body.flex_1().min_w_0())
                        .when(visible > px(0.), |row| {
                            row.child(div().w(visible).h_full().flex_shrink_0().child(
                                sidebar.child(
                                    content.w(width).opacity(phase.interpolate_between_clamped(
                                        0.35..=1.,
                                        0.,
                                        1.,
                                    )),
                                ),
                            ))
                        })
                });
        surface.child(layout)
    }

    fn dimensions(
        &self,
        item: &Item,
        root: &LibraryRoot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(u32, u32)> {
        if item.kind != "image" || !cx.global::<Layout>().details {
            None
        } else if let Some(Preview::Ready(Viewer::Image(image))) = &self.preview {
            let size = image.read(cx).size();
            Some((size.width.as_f32() as u32, size.height.as_f32() as u32))
        } else if self.preview.is_none() && !root.offline {
            let key = SharedString::from(format!(
                "dimensions-{}-{}-{}",
                item.library,
                item.path.display(),
                item.modified_ns
            ));
            let state = window.use_keyed_state(key, cx, |_, cx| {
                let path = self.asset_path(item.library, item.path.clone(), cx);
                cx.spawn(async move |state, cx| {
                    let result = cx
                        .background_spawn(async move { image_dimensions(path.await.ok()?) })
                        .await;
                    let _ = state.update(cx, |size, cx| {
                        *size = result;
                        cx.notify();
                    });
                })
                .detach();
                None
            });
            *state.read(cx)
        } else {
            None
        }
    }

    fn info(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some((ix, item)) = self.selected().zip(self.selected_item()) else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .px_4()
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Image).size(theme::CONTROL_HEIGHT))
                .child(
                    div()
                        .text_center()
                        .type_style(theme::CAPTION)
                        .child(t!("library.select").into_owned()),
                )
                .into_any_element();
        };
        let Some(root) = self.roots.get(&item.library) else {
            return div().into_any_element();
        };
        let path = root.path.join(&item.path);
        let meta = &item.metadata;
        let file = item
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let format = item
            .path
            .extension()
            .map(|ext| ext.to_string_lossy().to_uppercase());
        let modified = jiff::Timestamp::from_nanosecond(item.modified_ns.into())
            .map(|ts| {
                ts.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let muted = cx.theme().muted_foreground;
        let heading = |key: &'static str| {
            div()
                .type_style(theme::EMPHASIS)
                .child(t!(key).into_owned())
        };
        let row = |label: &'static str, text: String| {
            h_flex()
                .gap_2()
                .justify_between()
                .child(
                    div()
                        .flex_none()
                        .type_style(theme::CAPTION)
                        .text_color(muted)
                        .child(t!(label).into_owned()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .type_style(theme::CAPTION)
                        .child(text),
                )
        };
        let dimensions = self.dimensions(item, root, window, cx);
        let full_path = path.display().to_string();
        let folder = item
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.display().to_string());
        let summary = v_flex()
            .gap_2()
            .when(self.preview.is_none(), |d| {
                let hint =
                    shortcut_hint(t!("library.preview").into_owned(), "library", "preview", cx);
                d.child(
                    div()
                        .id("open-preview")
                        .cursor_pointer()
                        .child(self.thumbnails.render(item, POSTER, px(0.), cx))
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .on_click(cx.listener(move |this, _, w, cx| this.open_preview(ix, w, cx))),
                )
            })
            .child(
                h_flex()
                    .gap_3()
                    .when(self.preview.is_none(), |d| d.justify_center())
                    .children(self.asset_buttons(cx)),
            );
        let content = v_flex()
            .flex_none()
            .gap_4()
            .child(summary)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(asset::title(item))
                            .selectable(true)
                            .type_style(theme::SECTION_TITLE),
                    )
                    .when(!meta.title.is_empty(), |d| {
                        d.child(
                            Label::new(file)
                                .selectable(true)
                                .type_style(theme::CAPTION)
                                .text_color(muted),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .when_some(format, |d, ext| {
                                d.child(Tag::secondary().small().child(ext))
                            })
                            .child(
                                div()
                                    .type_style(theme::CAPTION)
                                    .text_color(muted)
                                    .child(file_size(item.bytes)),
                            ),
                    ),
            )
            .child(Separator::horizontal())
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("library.file"))
                    .when_some(dimensions, |d, (w, h)| {
                        d.child(row("library.dimensions", format!("{w} × {h} px")))
                    })
                    .child(row("library.modified", modified)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(heading("library.location"))
                            .child(icon_button(
                                "copy-path",
                                IconName::ClipboardCopy,
                                t!("library.copy_path").into_owned(),
                                move |_, _, cx| crate::clipboard::write(full_path.clone(), cx),
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::Database).size(theme::ICON))
                            .child(div().min_w_0().truncate().child(root.node.label.clone())),
                    )
                    .when_some(folder, |d, folder| {
                        d.child(
                            Label::new(folder)
                                .selectable(true)
                                .type_style(theme::CAPTION)
                                .text_color(muted),
                        )
                    }),
            )
            .when(!meta.tags.is_empty(), |d| {
                d.child(
                    v_flex().gap_2().child(heading("library.tags")).child(
                        h_flex().flex_wrap().gap_1().children(
                            meta.tags
                                .iter()
                                .map(|tag| Tag::secondary().rounded_full().child(tag.clone())),
                        ),
                    ),
                )
            })
            .when(!meta.description.is_empty(), |d| {
                d.child(
                    v_flex()
                        .gap_2()
                        .child(heading("library.description"))
                        .child(Label::new(meta.description.clone()).selectable(true)),
                )
            });
        v_flex()
            .id(("asset-info", ix))
            .size_full()
            .overflow_y_scroll()
            .px_4()
            .pb_4()
            .child(content)
            .into_any_element()
    }
}
