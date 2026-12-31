pub(in crate::ui) mod current;
mod detail;
mod manage;
pub(in crate::ui) mod quick;
mod selection;
mod timeline;
mod toolbar;

use super::{MainWindow, Panel};
use crate::{
    clipboard::{RecordedCopy, copy_history},
    preferences::Preferences,
    ui::{
        components::{icon_button, icon_menu},
        theme::{self, Typography},
    },
};
use andthen::clipboard_history::{DeletedCopy, Filter, History, Item, Kind, Moment, Query};
use detail::Detail;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    date_picker::DatePickerState,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    scroll::ScrollableElement,
    spinner::Spinner,
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use selection::Selection;
use std::{collections::HashMap, sync::LazyLock, time::Duration};

const PAGE: usize = 80;
const PINNED_PREVIEWS: usize = 3;

fn observe_recording<T: 'static>(cx: &mut Context<T>) {
    let mut enabled = cx.global::<Preferences>().clipboard.enabled;
    cx.observe_global::<Preferences>(move |_, cx| {
        let next = cx.global::<Preferences>().clipboard.enabled;
        if next != enabled {
            enabled = next;
            cx.notify();
        }
    })
    .detach();
}

fn local_window(cx: &mut App) -> Option<AnyWindowHandle> {
    cx.active_window().filter(|handle| {
        handle
            .update(cx, |_, window, _| {
                crate::platform::clipboard::is_key(window)
            })
            .unwrap_or(false)
    })
}

pub(super) fn is_app_name(id: &str, name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && !name.eq_ignore_ascii_case(id) && !std::path::Path::new(name).is_absolute()
}

// Resolve once for cards, filters and searches over existing history.
fn app_name(id: &str) -> Option<String> {
    static NAMES: LazyLock<parking_lot::Mutex<HashMap<String, Option<String>>>> =
        LazyLock::new(Default::default);
    NAMES
        .lock()
        .entry(id.to_owned())
        .or_insert_with(|| {
            crate::platform::clipboard::application_name(id).filter(|name| is_app_name(id, name))
        })
        .clone()
}

fn search_apps(filter: &mut Filter, history: &History) -> anyhow::Result<()> {
    if !filter.keyword.is_empty() {
        let keyword = filter.keyword.to_lowercase();
        filter.matching_apps = history
            .copy_sources()?
            .into_iter()
            .filter(|id| app_name(id).is_some_and(|name| name.to_lowercase().contains(&keyword)))
            .collect();
    }
    Ok(())
}

pub(super) fn register(cx: &mut Context<MainWindow>) -> Panel {
    Panel {
        title: "clipboard.title",
        icon: IconName::Clipboard,
        view: cx
            .new(|cx| {
                cx.observe_global::<HistoryRequest>(|_, cx| cx.notify())
                    .detach();
                Clipboard::default()
            })
            .into(),
        id: super::PanelId::Clipboard,
    }
}

#[derive(Default)]
struct Clipboard {
    filter: Filter,
    dates: Option<gpui_component::calendar::Date>,
    show_filters: bool,
    selection: Option<(Vec<selection::Pick>, SharedString)>,
}

enum HistoryRequest {
    Focus(Option<i64>),
    Refresh,
}
impl Global for HistoryRequest {}

pub(in crate::ui) fn focus_history(item: Option<i64>, cx: &mut App) {
    cx.set_global(HistoryRequest::Focus(item));
}

impl Render for Clipboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep user input across panel and window changes. Controls, previews and
        // subscriptions belong to the visible window and are safe to release.
        let owner = cx.weak_entity();
        let timeline = window.use_keyed_state("clipboard-timeline", cx, |window, cx| {
            cx.on_release(move |this: &mut Timeline, cx| {
                let _ = owner.update(cx, |saved, cx| {
                    saved.filter = std::mem::take(&mut this.filter);
                    saved.dates = Some(this.dates.read(cx).date());
                    saved.show_filters = this.show_filters;
                    saved.selection = this
                        .selection
                        .take()
                        .map(|s| (s.picks, s.separator.read(cx).value()));
                });
            })
            .detach();
            Timeline::new(std::mem::take(self), window, cx)
        });
        if cx.has_global::<HistoryRequest>() {
            let request = cx.remove_global::<HistoryRequest>();
            timeline.update(cx, |this, cx| match request {
                HistoryRequest::Focus(item) => {
                    window.focus(&this.focus, cx);
                    if item.is_some() {
                        this.inspect(item, cx);
                    }
                }
                HistoryRequest::Refresh => this.load(Load::Refresh, cx),
            });
        }
        timeline
    }
}

enum Load {
    Search,
    First,
    Refresh,
    More,
}

struct Timeline {
    focus: FocusHandle,
    search: Entity<InputState>,
    filter: Filter,
    dates: Entity<DatePickerState>,
    show_filters: bool,
    sources: Vec<(String, String)>,
    inspecting: Option<i64>,
    selection: Option<Selection>,
    moments: Vec<Moment>,
    pins: Vec<Item>,
    list: ListState,
    expanded: Option<Expansion>,
    page: Option<Task<()>>,
    more: bool,
    pending: bool,
    error: Option<String>,
}

struct Expansion {
    event: i64,
    view: Entity<Detail>,
    _observer: Subscription,
    neighbors: (Option<i64>, Option<i64>),
}

impl Timeline {
    fn new(saved: Clipboard, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("clipboard.search").into_owned())
                .default_value(saved.filter.keyword.clone())
        });
        let dates = Self::date_picker(window, cx);
        if let Some(date) = saved.dates {
            dates.update(cx, |dates, cx| dates.set_date(date, window, cx));
        }
        cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter.keyword = input.read(cx).value().to_string();
                this.load(Load::Search, cx);
            }
        })
        .detach();
        observe_recording(cx);
        cx.observe_global::<RecordedCopy>(|this, cx| {
            if this.inspecting.is_none()
                && this.expanded.is_none()
                && this.selection.is_none()
                && this.list.logical_scroll_top() == ListOffset::default()
            {
                this.load(Load::Refresh, cx);
            } else {
                // Keep the reader's place until they choose to jump to the new events.
                this.pending = true;
                cx.notify();
            }
        })
        .detach();
        let mut panel = Self {
            focus: cx.focus_handle(),
            search,
            filter: saved.filter,
            dates,
            show_filters: saved.show_filters,
            sources: Vec::new(),
            inspecting: None,
            selection: saved.selection.map(|(picks, separator)| Selection {
                picks,
                separator: cx.new(|cx| InputState::new(window, cx).default_value(separator)),
            }),
            moments: Vec::new(),
            pins: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(300.)),
            expanded: None,
            page: None,
            more: false,
            pending: false,
            error: None,
        };
        panel.load(Load::First, cx);
        panel
    }

    fn load(&mut self, mode: Load, cx: &mut Context<Self>) {
        if matches!(mode, Load::First | Load::Search) {
            self.expanded = None;
            self.moments.clear();
            self.pins.clear();
            self.list.reset(0);
            cx.notify();
        }
        let append = matches!(mode, Load::More);
        let before = if append {
            self.moments.last().map(|m| m.id)
        } else {
            None
        };
        let limit = if append {
            PAGE
        } else {
            PAGE.max(self.moments.len())
        };
        let mut filter = self.scope();
        let load_sources = self.show_filters
            && !append
            && self.inspecting.is_none()
            && (!matches!(mode, Load::Search) || self.sources.is_empty());
        if !append {
            self.pending = false;
        }
        self.error = None;
        self.more = false;
        // Replacing the task cancels delivery of a previous filter's results.
        self.page = Some(cx.spawn(async move |this, cx| {
            if matches!(mode, Load::Search) {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }
            let result = cx
                .background_spawn(async move {
                    let history = History::local()?;
                    search_apps(&mut filter, history)?;
                    let mut events = history.timeline(&filter, before, limit + 1)?;
                    for event in &mut events {
                        event.source.app = event.source.app.as_deref().and_then(app_name);
                    }
                    let sources = if load_sources {
                        let mut sources = Vec::new();
                        for id in history.copy_sources()? {
                            if let Some(name) = app_name(&id) {
                                sources.push((id, name));
                            }
                        }
                        sources.sort_by(|a, b| a.1.cmp(&b.1));
                        Some(sources)
                    } else {
                        None
                    };
                    let pins = if append || filter.pinned || filter.item.is_some() {
                        Vec::new()
                    } else {
                        history.query(&Query {
                            filter: Filter {
                                pinned: true,
                                ..filter
                            },
                            limit: Some(PINNED_PREVIEWS),
                            ..Default::default()
                        })?
                    };
                    Ok::<_, anyhow::Error>((events, pins, sources))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.page = None;
                match result {
                    Ok((mut events, pins, sources)) => {
                        if let Some(sources) = sources {
                            this.sources = sources;
                        }
                        this.more = events.len() > limit;
                        events.truncate(limit);
                        if append {
                            let start = this.moments.len();
                            this.list.splice(start..start, events.len());
                            this.moments.extend(events);
                        } else {
                            let mut top = this.list.logical_scroll_top();
                            if top != ListOffset::default()
                                && let Some(anchor) = this.moments.get(top.item_ix)
                                && let Some(ix) =
                                    events.iter().position(|event| event.id == anchor.id)
                            {
                                top.item_ix = ix;
                            }
                            this.pins = pins;
                            this.moments = events;
                            this.list.reset(this.moments.len());
                            if top.item_ix < this.moments.len() {
                                this.list.scroll_to(top);
                            }
                            if this
                                .expanded
                                .as_ref()
                                .is_some_and(|e| !this.moments.iter().any(|m| m.id == e.event))
                            {
                                this.expanded = None;
                            }
                            if this.inspecting.is_some()
                                && matches!(mode, Load::First)
                                && let Some(first) = this.moments.first()
                            {
                                this.toggle_detail(first.id, first.item, cx);
                            }
                        }
                    }
                    Err(_) => this.error = Some(t!("clipboard.load_failed").into_owned()),
                }
                cx.notify();
            });
        }));
    }

    fn toggle_detail(&mut self, event: i64, item: i64, cx: &mut Context<Self>) {
        let previous = self.expanded.take();
        if let Some(open) = &previous {
            self.remeasure(open.event);
        }
        if previous.is_none_or(|open| open.event != event) {
            let view = cx.new(|cx| Detail::new(item, cx));
            let observer = cx.observe(&view, move |this, _, cx| {
                this.remeasure(event);
                cx.notify();
            });
            self.expanded = Some(Expansion {
                event,
                view,
                _observer: observer,
                neighbors: (None, None),
            });
            if self
                .moments
                .iter()
                .any(|m| m.id == event && m.kind == Kind::Image)
            {
                self.load_neighbors(event, item, cx);
            }
            self.remeasure(event);
        }
        cx.notify();
    }

    fn remeasure(&self, event: i64) {
        if let Some(ix) = self.moments.iter().position(|m| m.id == event) {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    fn change(
        &self,
        edit: impl FnOnce(&History) -> anyhow::Result<usize> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { edit(History::local()?) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if result.is_ok() {
                    this.load(Load::Refresh, cx);
                } else {
                    this.error = Some(t!("clipboard.change_failed").into_owned());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete(&self, mut scope: Filter, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.scope();
        let item = scope.item;
        let selected = self.selection.as_ref().map(Selection::events);
        cx.spawn_in(window, async move |this, cx| {
            let reviewed = cx
                .background_spawn(async move {
                    let history = History::local()?;
                    search_apps(&mut scope, history)?;
                    history.review_delete(&scope)
                })
                .await;
            let Ok(reviewed) = reviewed else {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(t!("clipboard.load_failed").into_owned());
                    cx.notify();
                });
                return;
            };
            let count = reviewed.count();
            if count == 0 {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(t!("clipboard.item_unavailable").into_owned());
                    cx.notify();
                });
                return;
            }
            let unchanged = |this: &Self| {
                this.scope() == filter && selected == this.selection.as_ref().map(Selection::events)
            };
            if !reviewed.can_undo() {
                let Ok(Some(answer)) = this.update_in(cx, |this, window, cx| {
                    if !unchanged(this) {
                        return None;
                    }
                    let title = if item.is_some() {
                        t!("clipboard.delete_confirm", count = count)
                    } else if selected.is_some() {
                        t!("clipboard_manage.delete_confirm", count = count)
                    } else if !this.filtered() {
                        t!("clipboard.clear_confirm", count = count)
                    } else {
                        t!("clipboard.filtered_confirm", count = count)
                    };
                    Some(window.prompt(
                        PromptLevel::Warning,
                        &title,
                        Some(&if item.is_some() {
                            t!("clipboard.item_note")
                        } else {
                            t!("clipboard.delete_note")
                        }),
                        &delete_buttons(),
                        cx,
                    ))
                }) else {
                    return;
                };
                if answer.await != Ok(0) {
                    return;
                }
            }
            let result = cx
                .background_spawn(async move { History::local()?.delete_reviewed(reviewed) })
                .await;
            let Ok(undo) = result else {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(t!("clipboard.change_failed").into_owned());
                    cx.notify();
                });
                return;
            };
            if let Some(deleted) = undo {
                let _ = cx.update(|window, cx| {
                    window.push_notification(undo_notification(deleted), cx);
                });
            }
            let _ = this.update(cx, |this, cx| {
                if unchanged(this) {
                    this.selection = None;
                    if item.is_some() {
                        this.inspect(None, cx);
                        return;
                    }
                }
                this.load(Load::Refresh, cx);
            });
        })
        .detach();
    }
}

fn undo_notification(deleted: DeletedCopy) -> Notification {
    let undo = std::cell::Cell::new(Some(deleted));
    Notification::info(t!("clipboard.deleted").into_owned()).on_click(move |_, _, cx| {
        let Some(deleted) = undo.take() else { return };
        cx.spawn(async move |cx| {
            let result = cx
                .background_spawn(async move { History::local()?.undo_delete(deleted) })
                .await;
            if result.is_err() {
                cx.update(|cx| crate::ui::warn(&t!("clipboard.change_failed"), cx));
            } else {
                cx.update(|cx| cx.set_global(HistoryRequest::Refresh));
            }
        })
        .detach();
    })
}

fn delete_buttons() -> [PromptButton; 2] {
    [
        PromptButton::ok(t!("clipboard.delete").into_owned()),
        PromptButton::cancel(t!("global.cancel").into_owned()),
    ]
}
