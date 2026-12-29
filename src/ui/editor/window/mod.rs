mod canvas;
mod sidebar;
use super::{Editor, Interaction, components, surface};
use crate::platform::TrayMenu;
use crate::ui::{
    components::toolbar_icon,
    theme::{self, Typography, overlay},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Placement, Selectable, Sizable,
    button::{Button, ButtonVariants},
    scroll::{Scrollbar, ScrollbarMode},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use skia_safe::Image;

pub(in crate::ui) fn init(tray: &mut TrayMenu) {
    tray.register("editor.open", |cx| {
        let owner = cx.active_window();
        let path = pick_path(cx);
        cx.spawn(async move |cx| {
            if let Some(path) = path.await
                && let Some(image) = load_image(path, owner, cx).await
            {
                open(image, cx).await;
            }
        })
        .detach();
    });
}

pub(in crate::ui) fn pick_path(
    cx: &mut App,
) -> impl Future<Output = Option<std::path::PathBuf>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t!("editor.pick").into_owned().into()),
    });
    async move { paths.await.ok()?.ok()??.pop() }
}

fn pick_watermark(cx: &mut App) -> Task<Option<Image>> {
    let path = pick_path(cx);
    cx.spawn(async move |cx| load_watermark(path.await?, cx).await)
}

pub(in crate::ui) async fn load_watermark(
    path: std::path::PathBuf,
    cx: &AsyncApp,
) -> Option<Image> {
    let image = decode(path, cx).await;
    if image.is_none() {
        crate::platform::show_warning(&t!("editor.watermark_failed"));
    }
    image
}

fn decode(path: std::path::PathBuf, cx: &AsyncApp) -> Task<Option<Image>> {
    cx.background_executor().spawn(async move {
        image_processing::open(path)
            .ok()
            .and_then(super::from_image)
    })
}

pub(in crate::ui) async fn load_image(
    path: std::path::PathBuf,
    owner: Option<AnyWindowHandle>,
    cx: &mut AsyncApp,
) -> Option<Image> {
    let image = decode(path, cx).await;
    if image.is_some() {
        return image;
    }
    let message = t!("editor.invalid");
    if let Some(handle) = owner
        && let Ok(alert) = handle.update(cx, |_, window, cx| {
            window.prompt(PromptLevel::Warning, &message, None, &["OK"], cx)
        })
    {
        // On Windows dropping the receiver dismisses the native prompt.
        let _ = alert.await;
    } else {
        crate::platform::show_warning(&message);
    }
    None
}

pub(in crate::ui) struct EditorWindow {
    editor: Entity<Editor>,
    focus: FocusHandle,
    previewing: bool,
    inspector: bool,
    // None tracks the window. An explicit zoom is device pixels per image pixel.
    zoom: Option<f32>,
    scroll: ScrollHandle,
    pan_key: Option<String>,
    pan: Option<Point<Pixels>>,
}

pub(in crate::ui) async fn open(image: Image, cx: &mut AsyncApp) {
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(1060.), px(740.)), cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(560.), px(380.))),
        titlebar: Some(TitlebarOptions {
            title: Some(t!("editor.title").into_owned().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    if let Err(err) = cx
        .open_window(options, move |window, cx| {
            #[cfg(target_os = "macos")]
            cx.set_activation_policy(ActivationPolicy::Regular);
            let editor = Editor::new(image, cx);
            let view = cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                cx.observe_global_in::<crate::i18n::LocaleChanged>(window, |_, window, _| {
                    window.set_window_title(&t!("editor.title"));
                })
                .detach();
                EditorWindow {
                    editor,
                    focus,
                    previewing: false,
                    inspector: true,
                    zoom: None,
                    scroll: ScrollHandle::default(),
                    pan_key: None,
                    pan: None,
                }
            });
            cx.new(|cx| gpui_component::Root::new(view, window, cx))
        })
        .await
    {
        eprintln!("Could not open editor: {err}");
    } else {
        cx.update(|cx| cx.activate(true));
    }
}

impl EditorWindow {
    fn viewport(
        &self,
        content: Div,
        stage: Bounds<Pixels>,
        limit: Point<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let viewport = div()
            .absolute()
            .left(stage.left())
            .top(stage.top())
            .w(stage.size.width)
            .h(stage.size.height)
            .overflow_hidden();
        // Surface hit testing and painting use window coordinates.
        let content = content
            .left(-stage.left())
            .top(-stage.top())
            .w(stage.right())
            .h(stage.bottom());
        if limit == Point::default() {
            return viewport.child(content);
        }
        let viewport = if self.pan_key.is_some() {
            // Capture drags before the drawing tools receive window-wide motion
            // events, including the live endpoint of an open polygon.
            let moving = cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some(anchor) = this.pan {
                    this.scroll.set_offset(e.position - anchor);
                    cx.notify();
                    cx.stop_propagation();
                }
            });
            let release = cx.listener(|this, e: &MouseUpEvent, _, cx| {
                if e.button == MouseButton::Left && this.pan.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            });
            let capture = gpui::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            moving(e, window, cx);
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            release(e, window, cx);
                        }
                    });
                },
            )
            .absolute()
            .size_full();
            let hand = div()
                .absolute()
                .size_full()
                .occlude()
                .cursor(if self.pan.is_some() {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.pan = Some(e.position - this.scroll.offset());
                        cx.notify();
                    }),
                );
            viewport.child(capture).child(content).child(hand)
        } else {
            viewport.child(content)
        };
        viewport
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                this.scroll
                    .set_offset(this.scroll.offset() + e.delta.pixel_delta(px(22.)));
                cx.notify();
            }))
            .child(
                Scrollbar::new(&self.scroll)
                    .viewport_from_layout()
                    .scroll_size(stage.size + Size::from(limit))
                    .mode(ScrollbarMode::Always),
            )
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.previewing = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.finish(cx));
        self.previewing = true;
        self.pan_key = None;
        self.pan = None;
        cx.notify();
    }
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let stage = Bounds::from_corners(
            point(px(sidebar::RAIL), px(sidebar::HEADER)),
            point(
                size.width
                    - px(if self.inspector {
                        sidebar::INSPECTOR
                    } else {
                        0.
                    }),
                size.height - px(sidebar::FOOTER),
            ),
        );
        let area = stage.inset(px(if stage.size.width < px(400.) {
            16.
        } else {
            32.
        }));
        let output = self.editor.read(cx).state.page.layout().0;
        let fit = (area.size.width / px(output.width as f32))
            .min(area.size.height / px(output.height as f32))
            * window.scale_factor();
        let zoom = self.zoom.unwrap_or(fit);
        let body = div().size_full().bg(cx.theme().muted).overflow_hidden();
        if self.previewing {
            let inset = cx.theme().spacing_tokens().lg;
            let footer = px(sidebar::FOOTER);
            let area = Bounds::from_corners(
                point(inset, inset),
                point(size.width - inset, size.height - inset - footer * 2.),
            );
            let (w, h) = (output.width, output.height);
            return body
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if super::shortcut(&event.keystroke, cx) == Some("cancel") {
                        cx.stop_propagation();
                        if !event.is_held {
                            this.back(window, cx);
                        }
                    }
                }))
                .child(super::preview(&self.editor, area, cx))
                .child(
                    div()
                        .absolute()
                        .bottom(footer)
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .type_style(theme::BODY)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} · {w} × {h}", t!("editor.preview")))
                        .child(
                            Button::new("back")
                                .primary()
                                .icon(IconName::ArrowLeft)
                                .label(t!("editor.back").into_owned())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.back(window, cx);
                                })),
                        ),
                );
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let editor = self.editor.clone();
        let workspace = overlay::workspace(cx);
        let body = body.bg(workspace);
        let target_editor = editor.clone();
        let owner = cx.weak_entity();
        let device = window.scale_factor();
        let natural = point(px(output.width as f32), px(output.height as f32)) / device;
        let overflow = move |z: f32| {
            let delta = natural * z - Point::from(area.size);
            delta.map(|v| ((v * device).round() / device).max(px(0.)))
        };
        let limit = overflow(zoom);
        let scrollable = limit != Point::default();
        let offset = self
            .scroll
            .offset()
            .clamp(&(Point::default() - limit), &Point::default());
        self.scroll.set_offset(offset);
        let image_size = natural * zoom;
        let origin = area.center() - image_size * 0.5 + limit * 0.5 + offset;
        let target = Bounds::new(
            origin.map(|v| (v * device).round() / device),
            image_size.into(),
        );

        if !scrollable || !window.is_window_active() {
            self.pan_key = None;
            self.pan = None;
        }
        // Keep the transparency grid behind the image and out of the document.
        let paper = div()
            .absolute()
            .left(target.left())
            .top(target.top())
            .w(target.size.width)
            .h(target.size.height)
            .shadow_lg()
            .bg(overlay::FOREGROUND)
            .child(
                div()
                    .size_full()
                    .bg(checkerboard(rgb(overlay::CHECKER), 10.)),
            );
        let content = div().absolute().child(paper).child(surface(
            &editor,
            target,
            size,
            &self.focus,
            |_| {},
            move |action, event, window, cx| {
                match action {
                    Some("cancel") => window.remove_window(),
                    Some(action @ ("lower" | "raise")) => {
                        target_editor.update(cx, |e, cx| e.reorder(action == "raise", cx))
                    }
                    Some("confirm") => {
                        let _ = owner.update(cx, |w, cx| w.preview(cx));
                    }
                    Some("pan") if scrollable => {
                        if matches!(
                            target_editor.read(cx).interaction,
                            Interaction::Draw | Interaction::Transform { .. }
                        ) {
                            return;
                        }
                        window.prevent_default();
                        let _ = owner.update(cx, |this, cx| {
                            this.pan_key = Some(event.keystroke.key.clone());
                            cx.notify();
                        });
                    }
                    Some(id) if !event.is_held => {
                        let Some(tool) = super::preset::all().find(|tool| tool.id == id) else {
                            return;
                        };
                        target_editor.update(cx, |e, cx| e.activate(tool, pick_watermark, cx));
                    }
                    _ => return,
                }
                cx.stop_propagation();
            },
            cx,
        ));
        // Scroll offsets start at the top left. Keep the same image point under
        // the viewport centre even when only one dimension needs scrolling.
        let zoom_to = move |this: &mut Self, value: f32, cx: &mut Context<Self>| {
            let current = this.zoom.unwrap_or(fit);
            let next = value.clamp(fit.min(0.01), fit.max(32.));
            let centred = this.scroll.offset() + overflow(current) * 0.5;
            this.scroll
                .set_offset(centred * (next / current) - overflow(next) * 0.5);
            this.zoom = Some(next);
            cx.notify();
        };
        let zoom_button = |id, icon, factor| {
            toolbar_icon(
                id,
                icon,
                t!(if factor > 1. {
                    "editor.zoom_in"
                } else {
                    "editor.zoom_out"
                })
                .into_owned(),
                Placement::Top,
                cx.listener(move |this, _, _, cx| zoom_to(this, zoom * factor, cx)),
            )
        };
        let header = div()
            .absolute()
            .top_0()
            .w_full()
            .h(px(sidebar::HEADER))
            .px_3()
            .gap_2()
            .flex()
            .items_center()
            .bg(cx.theme().background)
            .border_b_1()
            .border_color(cx.theme().border)
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, w, cx| {
                // Let inspector fields reflect undo/redo and changes of selection.
                w.focus(&this.focus, cx);
                w.prevent_default();
                cx.stop_propagation();
            }))
            .child(components::actions(
                div().flex().items_center(),
                &[
                    &[
                        components::CORRECT,
                        components::LOWER,
                        components::RAISE,
                        components::DELETE,
                    ],
                    components::HISTORY,
                ],
                &editor,
                Placement::Bottom,
                cx,
            ))
            .child(div().flex_1())
            .child(
                toolbar_icon(
                    "inspector",
                    IconName::PanelRight,
                    t!("editor.properties").into_owned(),
                    Placement::Bottom,
                    cx.listener(|this, _, _, cx| {
                        this.inspector = !this.inspector;
                        cx.notify();
                    }),
                )
                .selected(self.inspector),
            )
            .child(
                Button::new("preview")
                    .primary()
                    .small()
                    .icon(IconName::Eye)
                    .label(t!("editor.preview").into_owned())
                    .tooltip(components::hint("preview", "confirm", cx))
                    .tooltip_placement(Placement::Bottom)
                    .on_click(cx.listener(|this, _, _, cx| this.preview(cx))),
            );
        let footer = div()
            .absolute()
            .bottom_0()
            .left(stage.left())
            .w(stage.size.width)
            .h(px(sidebar::FOOTER))
            .px_3()
            .flex()
            .items_center()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .on_any_mouse_down(|_, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
            })
            .when(stage.size.width > px(320.), |bar| {
                bar.child(
                    div()
                        .type_style(theme::DESCRIPTION)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} × {} px", output.width, output.height)),
                )
            })
            .child(div().flex_1())
            .child(zoom_button("zoom-out", IconName::ZoomOut, 0.8))
            .child(
                Button::new("actual-size")
                    .ghost()
                    .small()
                    .label(format!("{}%", (zoom * 1000.).round() / 10.))
                    .tooltip_placement(Placement::Top)
                    .tooltip(t!("editor.actual_size").into_owned())
                    .on_click(cx.listener(move |this, _, _, cx| zoom_to(this, 1., cx))),
            )
            .child(zoom_button("zoom-in", IconName::ZoomIn, 1.25))
            .child(toolbar_icon(
                "fit",
                IconName::Maximize,
                t!("editor.fit").into_owned(),
                Placement::Top,
                cx.listener(|this, _, _, cx| {
                    this.zoom = None;
                    cx.notify();
                }),
            ));
        let viewport = self
            .viewport(content, stage, limit, cx)
            .on_pinch(cx.listener(move |this, event: &PinchEvent, _, cx| {
                let current = this.zoom.unwrap_or(fit);
                zoom_to(this, current * (1. + event.delta), cx)
            }));
        body.capture_key_up(cx.listener(|this, e: &KeyUpEvent, _, cx| {
            if this.pan_key.as_ref() == Some(&e.keystroke.key) {
                this.pan_key = None;
                this.pan = None;
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .child(viewport)
        .child(header)
        .child(footer)
        .child(sidebar::rail(&editor, &self.focus, cx))
        .when(self.inspector, |body| {
            body.child(sidebar::inspector(&editor, cx))
        })
    }
}
