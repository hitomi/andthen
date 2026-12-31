use super::*;
use crate::{
    hotkeys::Hotkeys,
    keymap::{Keymap, Shortcut},
    ui::components::form::shortcuts as binding,
};
use gpui::KeybindingKeystroke as Key;
use gpui_component::{
    input::{InputEvent, InputState},
    kbd::Kbd,
};

pub(super) struct ShortcutEditor {
    focus: FocusHandle,
    search: Entity<InputState>,
    recording: Option<(usize, usize)>,
    invalid: bool,
    scope: Option<&'static str>,
    scroll: ScrollHandle,
}

fn group(scope: &str) -> String {
    let key = format!("shortcuts.groups.{scope}");
    t!(key.as_str()).into_owned()
}

fn label(s: &Shortcut) -> String {
    let id = s.id.replace('-', "_");
    let resource = match (s.scope, s.id) {
        ("editor", "pan" | "finish-text" | "confirm" | "cancel") => "shortcuts",
        ("editor", id) if !id.starts_with("move-") => "editor",
        ("pin", "toggle-fold") | ("video", "toggle-play") | ("library", "pin") => "shortcuts",
        ("library", "edit-image") => return t!("image.edit").into_owned(),
        ("library" | "pin" | "video", _) => s.scope,
        _ => "shortcuts",
    };
    let key = format!("{resource}.{id}");
    t!(key.as_str()).into_owned()
}

fn action_icon(s: &Shortcut) -> IconName {
    use IconName::*;
    match s.id {
        "capture" => Camera,
        "toggle-library" => Layers,
        "quick-paste" => Clipboard,
        "cycle-paste" => Repeat,
        "special-copy" => Copy,
        "pin-clipboard" => Pin,
        "toggle-display" => Monitor,
        "toggle-loupe" => ZoomIn,
        "cycle-color-format" => Hash,
        "pick-color" => Palette,
        "live-window" => AppWindow,
        "move-left" => ArrowLeft,
        "move-right" => ArrowRight,
        "move-up" => ArrowUp,
        "move-down" => ArrowDown,
        "confirm" => CircleCheck,
        "cancel" | "close" => CircleX,
        "refresh" => RefreshCw,
        "preview" => Maximize,
        "focus" => Expand,
        "previous" | "back" => ChevronLeft,
        "next" => ChevronRight,
        "import" => FolderInput,
        "details" => PanelRight,
        "edit-image" => Pencil,
        "pin" => Pin,
        "pan" => Hand,
        "finish-text" => CornerDownLeft,
        "undo" => Undo2,
        "redo" => Redo2,
        "delete" => Trash,
        "lower" => SendToBack,
        "raise" => BringToFront,
        "toggle-fold" => PictureInPicture,
        "reset-size" => Maximize2,
        "shadow" => Layers2,
        "rounded" => Square,
        "wheel-opacity" => Mouse,
        "toggle-play" => Play,
        "mute" => VolumeX,
        "loop" => Repeat,
        id => crate::ui::editor::preset_icon(id).unwrap_or(Keyboard),
    }
}

impl ShortcutEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("shortcuts.search").into_owned()));
        cx.subscribe(&search, |this, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.scroll.set_offset(Point::default());
                cx.notify();
            }
        })
        .detach();
        let focus = cx.focus_handle();
        let target = cx.weak_entity();
        let keyboard = focus.clone();
        // Capture Tab and other app bindings before GPUI dispatches their actions.
        let recording = cx.intercept_keystrokes(move |event, w, cx| {
            if keyboard.is_focused(w) && Hotkeys::allowed(&event.keystroke, false, cx) {
                let _ = target.update(cx, |editor, cx| editor.key_down(&event.keystroke, w, cx));
            }
        });
        cx.on_blur(&focus, window, |this, _, cx| this.stop(cx))
            .detach();
        cx.observe_window_activation(window, |this, w, cx| {
            if !w.is_window_active() {
                this.stop(cx);
            }
        })
        .detach();
        cx.on_release(move |this, cx| {
            drop(recording);
            if this.recording.is_some() {
                Hotkeys::sync(cx)
            }
        })
        .detach();
        Self {
            focus,
            search,
            recording: None,
            invalid: false,
            scope: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            Hotkeys::sync(cx);
            cx.notify();
        }
    }

    fn record(&mut self, i: usize, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.invalid = false;
        self.recording = Some((i, slot));
        cx.global_mut::<Hotkeys>().pause();
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn key_down(&mut self, stroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some((i, slot)) = self.recording else {
            return;
        };
        cx.stop_propagation();
        window.prevent_default();
        if stroke.is_modifier_key() {
            return;
        }
        if stroke.key == "escape" && stroke.modifiers == Modifiers::default() {
            self.stop(cx);
            window.blur(cx);
            return;
        }
        let os = cx.platform_info().os;
        let s = &cx.global::<Keymap>().0[i];
        let key = Keystroke::parse_with_os(&stroke.unparse(os), os)
            .ok()
            .map(Key::from_keystroke);
        let Some(key) = key.filter(|k| Keymap::allowed(s.scope, k, cx)) else {
            self.invalid = true;
            cx.notify();
            return;
        };
        let mut keys = s.keys.clone();
        if slot < keys.len() {
            keys.remove(slot);
        }
        keys.retain(|k| k != &key);
        keys.insert(slot.min(keys.len()), key);
        self.stop(cx);
        window.blur(cx);
        change(vec![(i, keys)], window, cx);
    }

    fn row(&self, i: usize, s: &Shortcut, title: String, cx: &Context<Self>) -> form::SettingRow {
        let recording = self
            .recording
            .filter(|(index, _)| *index == i)
            .map(|(_, slot)| slot);
        let failed = self.recording.is_none()
            && s.scope == "global"
            && !s.keys.is_empty()
            && cx.global::<Hotkeys>().failed(s.id);
        let mut keys = Vec::new();
        if let Some(slot) = recording {
            let muted = |key: &Key| binding::muted(key, cx);
            keys.extend(s.keys.iter().take(slot).map(muted));
            keys.push(binding::recording(
                i,
                cx.listener(|this, _, w, cx| {
                    this.stop(cx);
                    w.blur(cx);
                }),
                cx,
            ));
            keys.extend(s.keys.iter().skip(slot + 1).map(muted));
        } else {
            for (slot, key) in s.keys.iter().enumerate() {
                keys.push(binding::editable(
                    format!("{i}-{slot}"),
                    &title,
                    key,
                    cx.listener(move |this, _, w, cx| this.record(i, slot, w, cx)),
                    move |_, _, cx| {
                        let mut keys = cx.global::<Keymap>().0[i].keys.clone();
                        keys.remove(slot);
                        Keymap::apply(vec![(i, keys)], cx);
                    },
                    cx,
                ));
            }
            if s.keys.is_empty() || s.scope != "global" {
                let slot = s.keys.len();
                let hint = if slot == 0 {
                    t!("shortcuts.assign")
                } else {
                    t!("shortcuts.add")
                };
                keys.push(binding::add(
                    i,
                    hint.into_owned(),
                    cx.listener(move |this, _, w, cx| this.record(i, slot, w, cx)),
                    cx,
                ));
            }
        }
        let error = if failed {
            Some(t!("shortcuts.failed"))
        } else if recording.is_some() && self.invalid {
            Some(t!("shortcuts.invalid"))
        } else {
            None
        };
        let mut actions = Vec::new();
        if failed {
            actions.push(binding::retry(
                i,
                cx.listener(|_, _, _, cx| {
                    Hotkeys::sync(cx);
                    cx.notify();
                }),
            ));
        }
        if recording.is_none() && s.keys != s.defaults {
            actions.push(binding::reset(i, move |_, w, cx| {
                change(
                    vec![(i, cx.global::<Keymap>().0[i].defaults.clone())],
                    w,
                    cx,
                )
            }));
        }
        binding::action(
            title,
            action_icon(s),
            error.map(|text| text.into_owned()),
            recording.is_some(),
            keys,
            actions,
            cx,
        )
    }
}

fn change(mut changes: Vec<(usize, Vec<Key>)>, window: &mut Window, cx: &mut App) {
    let map = cx.global::<Keymap>();
    let conflicts = map.conflicts(&changes);
    if conflicts.is_empty() {
        return Keymap::apply(changes, cx);
    }
    let names = conflicts
        .iter()
        .map(|(i, _)| {
            let s = &map.0[*i];
            format!("{} · {}", group(s.scope), label(s))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let answer = window.prompt(
        PromptLevel::Warning,
        &t!("shortcuts.conflict"),
        Some(&names),
        &[
            PromptButton::Ok(t!("shortcuts.replace").into_owned().into()),
            PromptButton::Cancel(t!("global.cancel").into_owned().into()),
        ],
        cx,
    );
    cx.spawn(async move |cx| {
        if answer.await == Ok(0) {
            changes.extend(conflicts);
            cx.update(|cx| Keymap::apply(changes, cx));
        }
    })
    .detach();
}

impl ShortcutEditor {
    pub(super) fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> SettingsPage {
        let placeholder = t!("shortcuts.search");
        if self.search.read(cx).presentation().placeholder() != &*placeholder {
            self.search.update(cx, |s, cx| {
                s.set_placeholder(placeholder.into_owned(), window, cx)
            });
        }
        let q = self.search.read(cx).value().trim().to_lowercase();
        let os = cx.platform_info().os;
        let all = &cx.global::<Keymap>().0;
        let view = cx.weak_entity();
        let scopes = all
            .chunk_by(|a, b| a.scope == b.scope)
            .map(|items| Some(items[0].scope));
        let filter = dropdown(
            "shortcut-scope",
            t!("settings.shortcuts").into_owned(),
            self.scope,
            std::iter::once(None).chain(scopes),
            |scope| {
                scope
                    .map(group)
                    .unwrap_or_else(|| t!("shortcuts.all").into_owned())
            },
            move |scope, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.stop(cx);
                    this.scope = scope;
                    this.scroll.set_offset(Point::default());
                    cx.notify();
                });
            },
        );
        let mut sections = Vec::new();
        let mut offset = 0;
        for items in all.chunk_by(|a, b| a.scope == b.scope) {
            let scope = items[0].scope;
            let first = offset;
            offset += items.len();
            if self.scope.is_some_and(|selected| selected != scope) {
                continue;
            }
            let name = group(scope);
            let mut rows = Vec::new();
            for (slot, s) in items.iter().enumerate() {
                let title = label(s);
                if !q.is_empty()
                    && !format!("{name} {title} {}", s.id)
                        .to_lowercase()
                        .contains(&q)
                    && !s.keys.iter().any(|k| {
                        format!("{} {}", Kbd::format(k.inner()), k.unparse(os))
                            .to_lowercase()
                            .contains(&q)
                    })
                {
                    continue;
                }
                rows.push(self.row(first + slot, s, title, cx));
            }
            let count = rows.len();
            if count == 0 {
                continue;
            }
            let reset = count == items.len() && items.iter().any(|s| s.keys != s.defaults);
            let symbol = match scope {
                "global" => IconName::Globe,
                "library" => IconName::Database,
                "capture" => IconName::Camera,
                "editor" => IconName::Pencil,
                "pin" => IconName::Layers,
                _ => IconName::Play,
            };
            let reset = reset.then_some(move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
                let changes = cx
                    .global::<Keymap>()
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.scope == scope)
                    .map(|(i, s)| (i, s.defaults.clone()))
                    .collect();
                change(changes, w, cx);
            });
            sections.push(binding::section(scope, name, symbol, reset, rows, cx));
        }
        let page = if sections.is_empty() {
            SettingsPage::empty(t!("shortcuts.empty").into_owned(), cx)
        } else {
            SettingsPage::new(sections)
        };
        let outside = self
            .recording
            .is_some()
            .then(|| cx.listener(|this, _, _, cx| this.stop(cx)));
        page.with_search(
            &self.search,
            t!("shortcuts.hint").into_owned(),
            filter,
            &self.scroll,
            cx,
        )
        .with_focus(&self.focus, outside)
    }
}
