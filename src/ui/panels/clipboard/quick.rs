mod cycle;
mod paste;
mod preview;
pub(super) mod queue;

use super::*;
use crate::{
    clipboard::{CopyMode, refresh_history, try_copy_history},
    hotkeys::Hotkeys,
    platform::{self, TrayMenu},
    ui::{components::keycap::keycap, shows, track_input_copies},
};
use cycle::Cycle;
use gpui_component::{
    Disableable, IndexPath, Root,
    button::ButtonGroup,
    list::{List, ListDelegate, ListEvent, ListItem, ListState},
};
use jiff::{Timestamp, Zoned, tz::TimeZone};
use paste::Target;

fn popup(caret: Option<Bounds<Pixels>>, cx: &App) -> Option<WindowOptions> {
    let displays = cx.displays();
    let locate = |rect: Bounds<Pixels>| {
        displays.iter().find_map(|display| {
            let desktop = platform::capture::desktop(display.id());
            if desktop.is_empty() || !desktop.contains(&rect.center()) {
                return None;
            }
            // GPUI uses display-local points on macOS and scaled global points on Windows.
            let logical = display.bounds();
            let scale = desktop.size.width / logical.size.width;
            let local = Bounds::new(
                logical.origin + (rect.origin - desktop.origin) / scale,
                rect.size / scale,
            );
            Some((display, local))
        })
    };
    let (display, anchor) = caret
        .and_then(locate)
        .or_else(|| locate(Bounds::new(platform::floating::pointer(), Size::default())))
        .or_else(|| {
            let display = displays.first()?;
            Some((
                display,
                Bounds::new(display.visible_bounds().center(), Size::default()),
            ))
        })?;
    let area = display.visible_bounds();
    let width = px(720.).min(area.size.width);
    let preferred = px(360.);
    let gap = px(6.);
    let below = area.bottom() - anchor.bottom() - gap;
    let above = anchor.top() - area.top() - gap;
    // Keep the insertion point unobstructed when choosing a paste destination.
    let height = if caret.is_some() {
        preferred.min(below.max(above).max(px(232.)))
    } else {
        preferred
    }
    .min(area.size.height);
    let y = if below < preferred && above > below {
        anchor.top() - gap - height
    } else {
        anchor.bottom() + gap
    };
    let limit = area.bottom_right() - point(width, height);
    let origin = point(anchor.left(), y).clamp(&area.origin, &limit);
    let bounds = Bounds::new(origin, size(width, height));
    Some(WindowOptions {
        display_id: Some(display.id()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        kind: WindowKind::PopUp,
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        app_owns_titlebar_drag: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    })
}

pub(in crate::ui) fn init(cx: &mut App, tray: &mut TrayMenu) {
    Hotkeys::register(cx, "quick-paste", toggle);
    Hotkeys::register(cx, cycle::SHORTCUT, cycle::press);
    tray.register("shortcuts.quick_paste", toggle);
}

#[derive(Default)]
struct Pending {
    opening: Option<Task<()>>,
    cycle: Option<Cycle>,
    paste: Option<Task<()>>,
}
impl Global for Pending {}

fn toggle(cx: &mut App) {
    open(None, cx);
}

fn open(cycle: Option<Cycle>, cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find(|w| shows::<Picker>(w, cx)) {
        let _ = handle.update(cx, |_, window, cx| {
            if cycle.is_none() {
                window.remove_window();
            } else if let Ok(picker) = Root::read(window, cx).view().clone().downcast::<Picker>() {
                picker.update(cx, |this, cx| this.step(window, cx));
            }
        });
        return;
    }
    let pending = cx.default_global::<Pending>();
    if pending.opening.is_some() {
        if cycle.is_none() {
            pending.opening = None;
            pending.cycle = None;
        } else if let Some(active) = &mut pending.cycle {
            active.steps += 1;
        }
        return;
    }
    pending.paste = None;
    pending.cycle = cycle;
    let target = Target::capture(cx);
    let refresh =
        refresh_history(cx).with_timeout(Duration::from_millis(200), cx.background_executor());
    let anchor = target
        .as_ref()
        .map_or_else(|| Task::ready(None), |target| target.anchor(cx));
    let task = cx.spawn(async move |cx| {
        let anchor = anchor.await;
        // Read before taking focus. On slow storage allow manual selection
        // without automatically pasting an older item on modifier release.
        let refreshed = matches!(refresh.await, Ok(true));
        let options = cx.update(|cx| popup(anchor, cx));
        if let Some(options) = options
            && let Err(error) = cx
                .open_window(options, move |window, cx| {
                    platform::configure_popup(window, true);
                    let cycle = cx
                        .global_mut::<Pending>()
                        .cycle
                        .take()
                        .filter(|_| refreshed);
                    let view = cx.new(|cx| Picker::new(target, cycle, window, cx));
                    cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
                })
                .await
        {
            eprintln!("Could not open Quick Paste: {error}");
        }
        cx.update(|cx| {
            let pending = cx.global_mut::<Pending>();
            pending.opening = None;
            pending.cycle = None;
        });
    });
    cx.global_mut::<Pending>().opening = Some(task);
}

struct Picker {
    list: Entity<ListState<Results>>,
    target: Option<Target>,
    cycle: Option<Cycle>,
    copying: Option<Task<()>>,
    plain: bool,
    failure: Option<Failure>,
}

struct Failure {
    event: i64,
    message: &'static str,
    retry_plain: bool,
    paste: bool,
}

impl Picker {
    fn new(
        target: Option<Target>,
        cycle: Option<Cycle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = cx.new(|cx| {
            let mut state =
                ListState::new(Results::default(), window, cx).searchable(cycle.is_none());
            state.set_query("", window, cx);
            state.focus(window, cx);
            state
        });
        observe_recording(cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.update_cycle(window.modifiers(), window, cx);
            } else {
                window.remove_window();
            }
        })
        .detach();
        cx.observe_in(&list, window, |this, _, window, cx| {
            this.update_cycle(window.modifiers(), window, cx);
            if this.failure.as_ref().is_some_and(|error| {
                this.selected(cx)
                    .is_none_or(|item| item.last_copy != error.event)
            }) {
                this.failure = None;
            }
            cx.notify();
        })
        .detach();
        // A slow history write can finish after the picker opens. Never change
        // the target of a cycle that's about to paste on modifier release.
        cx.observe_global_in::<RecordedCopy>(window, |this, window, cx| {
            if this.cycle.is_none() && this.copying.is_none() {
                this.list.update(cx, |list, cx| {
                    let results = list.delegate_mut();
                    if !results.chosen {
                        results.revision += 1;
                        results.next = Some(results.load(true, window, cx));
                    }
                });
            }
        })
        .detach();
        cx.subscribe_in(&list, window, |this, _, event, window, cx| match event {
            ListEvent::Cancel => window.remove_window(),
            ListEvent::Confirm(_) if this.cycle.is_none() => {
                this.confirm(this.mode(cx), true, window, cx);
            }
            _ => {}
        })
        .detach();
        Self {
            list,
            target,
            cycle,
            copying: None,
            plain: false,
            failure: None,
        }
    }

    fn selected<'a>(&self, cx: &'a App) -> Option<&'a Item> {
        let state = self.list.read(cx);
        state.delegate().items.get(state.selected_index()?.row)
    }

    fn can_choose_format(&self, cx: &App) -> bool {
        self.selected(cx)
            .is_some_and(|item| matches!(item.kind, Kind::Text | Kind::Mixed))
    }

    fn mode(&self, cx: &App) -> CopyMode {
        if self.plain && self.can_choose_format(cx) {
            CopyMode::PlainText
        } else {
            CopyMode::Original
        }
    }

    fn confirm(
        &mut self,
        mode: CopyMode,
        paste: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.selected(cx) else {
            return;
        };
        if self.copying.is_some() {
            return;
        }
        let (id, event) = (item.id, item.last_copy);
        let paste = paste && self.target.is_some();
        let retry_plain = mode == CopyMode::Original && self.can_choose_format(cx);
        self.failure = None;
        let copy = try_copy_history(id, event, mode, cx);
        self.copying = Some(cx.spawn_in(window, async move |this, cx| {
            let published = copy.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.copying = None;
                match published {
                    Ok(write) => {
                        if paste && let Some(target) = this.target.take() {
                            target.deliver(write, window, cx);
                        }
                        window.remove_window();
                    }
                    Err("") => window.remove_window(),
                    Err(message) => {
                        this.failure = Some(Failure {
                            event,
                            message,
                            retry_plain,
                            paste,
                        });
                        // After a failed cycle, leave a normal picker for a manual retry.
                        this.list.update(cx, |state, cx| {
                            state.set_searchable(true, cx);
                            state.focus(window, cx);
                        });
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn paste_on_release(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| !target.needs_access())
    }

    fn footer(&self, window: &Window, cx: &Context<Self>) -> Div {
        let item = self.selected(cx);
        let hint = |keys: &[&str], label: &str| {
            h_flex()
                .gap_1()
                .children(keys.iter().map(|key| keycap(key, cx)))
                .child(t!(label).into_owned())
        };
        let footer = h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().muted_foreground)
            .type_style(theme::CAPTION);
        if self.cycle.is_some() {
            let release = if self.paste_on_release() {
                t!("clipboard_picker.release_paste")
            } else {
                t!("clipboard_picker.release_copy")
            };
            return footer
                .child(div().flex_1().child(release.into_owned()))
                .child(hint(&["escape"], "global.dismiss"));
        }
        let action = if self.target.as_ref().is_some_and(Target::needs_access) {
            t!("clipboard.paste_access")
        } else if self.target.is_some() {
            t!("clipboard.quick_paste")
        } else {
            t!("global.copy")
        };
        footer
            .when(window.viewport_size().width >= px(640.), |row| {
                row.child(hint(&["up", "down"], "clipboard.navigate"))
                    .child(hint(&["escape"], "global.dismiss"))
            })
            .child(div().flex_1())
            .when(self.can_choose_format(cx), |row| {
                row.child(
                    ButtonGroup::new("paste-format")
                        .small()
                        .compact()
                        .disabled(self.copying.is_some())
                        .child(
                            Button::new("original")
                                .label(t!("clipboard_picker.original").into_owned())
                                .selected(!self.plain),
                        )
                        .child(
                            Button::new("plain")
                                .label(t!("clipboard_picker.plain").into_owned())
                                .selected(self.plain),
                        )
                        .on_click(cx.listener(|this, selected: &Vec<usize>, window, cx| {
                            this.plain = selected.first() == Some(&1);
                            this.list.update(cx, |state, cx| state.focus(window, cx));
                            cx.notify();
                        })),
                )
            })
            .when_some(item.map(|item| item.id), |row, id| {
                row.child(
                    icon_button(
                        "history",
                        IconName::ClipboardClock,
                        t!("clipboard_picker.history").into_owned(),
                        move |_, window, cx| {
                            window.remove_window();
                            crate::ui::show_clipboard(Some(id), cx);
                        },
                    )
                    .disabled(self.copying.is_some()),
                )
            })
            .when(self.target.is_some(), |row| {
                row.child(
                    icon_button(
                        "copy",
                        IconName::Copy,
                        t!("clipboard_picker.copy_only").into_owned(),
                        cx.listener(|this, _, window, cx| {
                            this.confirm(this.mode(cx), false, window, cx);
                        }),
                    )
                    .disabled(self.copying.is_some() || item.is_none()),
                )
            })
            .child(
                Button::new("confirm")
                    .small()
                    .primary()
                    .icon(IconName::CornerDownLeft)
                    .label(action.into_owned())
                    .loading(self.copying.is_some())
                    .disabled(item.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm(this.mode(cx), true, window, cx);
                    })),
            )
    }

    fn message(&self, cx: &Context<Self>) -> Option<Div> {
        let line = h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .type_style(theme::CAPTION);
        if let Some(error) = &self.failure {
            let (paste, event) = (error.paste, error.event);
            let retry = if paste {
                t!("clipboard_picker.paste_plain")
            } else {
                t!("clipboard.copy_plain_text")
            };
            return Some(
                line.child(
                    div()
                        .flex_1()
                        .text_color(cx.theme().danger)
                        .child(t!(error.message).into_owned()),
                )
                .when(error.retry_plain, |line| {
                    line.child(
                        Button::new("retry-plain")
                            .small()
                            .label(retry.into_owned())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.selected(cx).is_none_or(|item| item.last_copy != event) {
                                    return;
                                }
                                this.plain = true;
                                this.confirm(CopyMode::PlainText, paste, window, cx);
                            })),
                    )
                }),
            );
        }
        self.target
            .as_ref()
            .is_some_and(Target::needs_access)
            .then(|| {
                line.text_color(cx.theme().muted_foreground)
                    .child(t!("clipboard.paste_permission").into_owned())
            })
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        track_input_copies(v_flex())
            .size_full()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .rounded(cx.theme().radius_tokens().lg)
            .overflow_hidden()
            .border_1()
            .border_color(cx.theme().border)
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    this.update_cycle(event.modifiers, window, cx);
                }),
            )
            .on_key_down(|event, window, cx| {
                // A cycle can be cancelled with the shortcut modifiers still held.
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    window.remove_window();
                }
            })
            .child(self.body(window, cx))
            .when(!cx.global::<Preferences>().clipboard.enabled, |picker| {
                picker.child(
                    h_flex()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .type_style(theme::CAPTION)
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            div()
                                .flex_1()
                                .child(t!("clipboard_picker.paused").into_owned()),
                        )
                        .child(
                            Button::new("resume-recording")
                                .small()
                                .ghost()
                                .label(t!("clipboard.resume").into_owned())
                                .tooltip(t!("settings.clipboard_record_hint").into_owned())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    Preferences::update(cx, |p| p.clipboard.enabled = true);
                                    this.list.update(cx, |l, cx| l.focus(window, cx));
                                })),
                        ),
                )
            })
            .children(self.message(cx))
            .child(self.footer(window, cx))
    }
}

#[derive(Default)]
enum Page {
    #[default]
    Loading,
    More,
    Done,
    Failed,
}

#[derive(Default)]
struct Results {
    revision: u64,
    keyword: String,
    items: Vec<Item>,
    page: Page,
    next: Option<Task<()>>,
    chosen: bool,
    details: HashMap<i64, WeakEntity<Detail>>,
}

impl Results {
    // A row and the preview live in separate GPUI elements. Only visible elements
    // keep a strong reference, so scrolling away releases the decoded image.
    fn detail(&mut self, item: i64, window: &mut Window, cx: &mut App) -> Entity<Detail> {
        let slot = window.use_keyed_state(("clipboard-detail", item as u64), cx, |_, cx| {
            self.details.retain(|_, d| d.upgrade().is_some());
            let detail = self
                .details
                .get(&item)
                .and_then(WeakEntity::upgrade)
                .unwrap_or_else(|| {
                    let detail = cx.new(|cx| Detail::new(item, cx));
                    self.details.insert(item, detail.downgrade());
                    detail
                });
            cx.observe(&detail, |_, _, cx| cx.notify()).detach();
            detail
        });
        slot.read(cx).clone()
    }

    fn load(
        &mut self,
        first: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.page = Page::Loading;
        let revision = self.revision;
        let mut query = Query {
            filter: Filter {
                keyword: self.keyword.clone(),
                ..Default::default()
            },
            after: if first {
                None
            } else {
                self.items.last().map(Item::cursor)
            },
            limit: Some(PAGE + 1),
        };
        cx.spawn_in(window, async move |this, cx| {
            if first && !query.filter.keyword.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
            let result = cx
                .background_spawn(async move {
                    let history = History::local()?;
                    search_apps(&mut query.filter, history)?;
                    history.query(&query)
                })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                let results = state.delegate_mut();
                if results.revision != revision {
                    return;
                }
                if first && results.chosen {
                    // A choice made during the refresh owns its exact copy and formatting.
                    results.page = if results.items.len() >= PAGE {
                        Page::More
                    } else {
                        Page::Done
                    };
                    cx.notify();
                    return;
                }
                match result {
                    Ok(mut items) => {
                        results.page = if items.len() > PAGE {
                            Page::More
                        } else {
                            Page::Done
                        };
                        items.truncate(PAGE);
                        if first {
                            let index = (!items.is_empty()).then(IndexPath::default);
                            results.items = items;
                            state.set_selected_index(index, window, cx);
                            state.delegate_mut().chosen = false;
                        } else {
                            results.items.append(&mut items);
                        }
                    }
                    Err(_) => results.page = Page::Failed,
                }
                cx.notify();
            });
        })
    }
}

impl ListDelegate for Results {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        keyword: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        // Drop any pending next page and make stale rows unselectable immediately.
        *self = Self {
            revision: self.revision + 1,
            keyword: keyword.to_owned(),
            ..Default::default()
        };
        cx.notify();
        self.load(true, window, cx)
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.items.len()
    }

    fn has_more(&self, _: &App) -> bool {
        matches!(self.page, Page::More)
    }

    fn load_more(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        if self.has_more(cx) {
            self.next = Some(self.load(false, window, cx));
        }
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.chosen = ix.is_some();
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let empty = h_flex()
            .size_full()
            .justify_center()
            .type_style(theme::LABEL)
            .text_color(cx.theme().muted_foreground);
        if matches!(self.page, Page::Loading) {
            return empty.child(Spinner::new());
        }
        empty.child(
            if matches!(self.page, Page::Failed) {
                t!("clipboard.load_failed")
            } else if self.keyword.is_empty() {
                t!("clipboard.empty")
            } else {
                t!("clipboard.no_matches")
            }
            .into_owned(),
        )
    }

    fn render_section_footer(
        &mut self,
        _: usize,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        matches!(self.page, Page::Failed).then(|| {
            div()
                .p_2()
                .type_style(theme::LABEL)
                .text_color(cx.theme().muted_foreground)
                .child(t!("clipboard.load_failed").into_owned())
        })
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let item = self.items.get(ix.row)?;
        let image = (item.kind == Kind::Image)
            .then_some(item.id)
            .map(|id| self.detail(id, window, cx));
        let item = &self.items[ix.row];
        let muted = cx.theme().muted_foreground;
        let (leading, preview) = timeline::compact(
            item,
            Icon::new(timeline::symbol(item.kind))
                .size(theme::ICON)
                .text_color(muted),
            image,
            cx,
        );
        let time = Timestamp::from_millisecond(item.copied_ms).ok().map(|ts| {
            let local = ts.to_zoned(TimeZone::system());
            if local.date() == Zoned::now().date() {
                local.strftime("%H:%M").to_string()
            } else {
                local.strftime(t!("clipboard.date").as_ref()).to_string()
            }
        });
        Some(
            ListItem::new(item.id as u64)
                .accessibility_label(preview.clone())
                .child(
                    h_flex()
                        .h(theme::CONTROL_HEIGHT)
                        .gap_2()
                        .child(leading)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .type_style(theme::BODY)
                                .child(preview),
                        )
                        .when(item.favorite, |row| {
                            row.child(
                                Icon::new(IconName::Star)
                                    .size(theme::ICON_SM)
                                    .text_color(muted),
                            )
                        })
                        .when(item.pinned, |row| {
                            row.child(
                                Icon::new(IconName::Pin)
                                    .size(theme::ICON_SM)
                                    .text_color(cx.theme().primary),
                            )
                        })
                        .when_some(time, |row, time| {
                            row.child(
                                div()
                                    .type_style(theme::CAPTION)
                                    .text_color(muted)
                                    .child(time),
                            )
                        })
                        .child(icon_button(
                            "preview",
                            IconName::PanelRight,
                            t!("clipboard_picker.preview").into_owned(),
                            cx.listener(move |state, _, window, cx| {
                                cx.stop_propagation();
                                state.set_selected_index(Some(ix), window, cx);
                                state.focus(window, cx);
                                cx.notify();
                            }),
                        )),
                ),
        )
    }
}
