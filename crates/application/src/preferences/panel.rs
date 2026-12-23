//! Main-thread change notifications carry no stored policy or key table.
//! GPUI consumes a coalesced invalidation. Native adapters observe only
//! changes requiring a system side effect, even when no panel is open.
use super::{
    Mode, Profile,
    tools::{Command, Updated},
    valid_bundle,
};
use crate::workspace::DesktopWorkspace;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
};

#[derive(Default)]
pub(super) struct Signals {
    view: RefCell<Option<Rc<dyn Fn()>>>,
    shortcuts: Cell<Option<fn()>>,
    notice: RefCell<String>,
    pub(super) authorization: RefCell<std::rc::Weak<()>>,
}

impl Profile {
    pub(crate) fn refresh_input(&self, flags: u8) {
        if flags & 11 != 0 {
            crate::input::bubbles::configure(self, flags, self.hints_enabled());
        }
    }
    pub(crate) fn exclude_selection(&self, id: &str) {
        if valid_bundle(id) && self.allowed(true, id) {
            self.update_input(|input| match input.selection_app_mode {
                Mode::Allowlist => {
                    input.allowed_selections.remove(id);
                }
                Mode::Blocklist => {
                    input.ignored_selections.insert(id.into());
                }
            });
        }
    }
    pub fn observe(&self, redraw: impl Fn() + 'static) {
        *self.signals.view.borrow_mut() = Some(Rc::new(redraw));
    }
    pub fn on_shortcuts_changed(&self, redraw: Option<fn()>) {
        self.signals.shortcuts.set(redraw);
    }
    pub(super) fn changed(&self, flags: u8) {
        if flags & 4 != 0
            && let Some(redraw) = self.signals.shortcuts.get()
        {
            redraw();
        }
        self.refresh_input(flags);
        let repaint = self.signals.view.borrow().clone();
        if let Some(redraw) = repaint {
            redraw();
        }
    }
    pub fn notice(&self) -> String {
        self.signals.notice.borrow().clone()
    }
    pub fn dismiss(&self) {
        self.signals.notice.borrow_mut().clear();
    }
    pub(super) fn notice_change(&self, message: String) {
        *self.signals.notice.borrow_mut() = message;
        self.changed(0);
    }
    pub fn add_applications(&self, list: &str, picked: Vec<Option<String>>, en: bool) -> bool {
        let mut unrecognized = false;
        let refresh = self.edit_applications(list, en, |apps| {
            for item in picked {
                if let Some(id) = item.filter(|id| valid_bundle(id)) {
                    apps.insert(id);
                } else {
                    unrecognized = true;
                }
            }
        });
        if unrecognized && !self.invalid() {
            self.notice_change(
                if en {
                    "Some applications had no usable identifier."
                } else {
                    "部分应用没有可识别的标识符，未能添加。"
                }
                .into(),
            );
        }
        refresh
    }

    pub fn remove_applications(&self, list: &str, ids: &BTreeSet<String>, en: bool) -> bool {
        self.edit_applications(list, en, |apps| {
            for id in ids {
                apps.remove(id);
            }
        })
    }

    // Recheck the destination after the chooser returns. Only changes to the
    // history exclusions need to restart observation from the current board.
    fn edit_applications(
        &self,
        list: &str,
        en: bool,
        edit: impl FnOnce(&mut BTreeSet<String>),
    ) -> bool {
        self.dismiss();
        let mut refresh = false;
        if !self.update_input(|input| {
            let apps = match list {
                "history" => &mut input.ignored_copies,
                "allowlist" if input.selection_app_mode == Mode::Allowlist => {
                    &mut input.allowed_selections
                }
                "blocklist" if input.selection_app_mode == Mode::Blocklist => {
                    &mut input.ignored_selections
                }
                _ => return,
            };
            let before = apps.len();
            edit(apps);
            refresh = list == "history" && apps.len() != before;
        }) {
            self.notice_change(save_error(en).into());
            return false;
        }
        refresh
    }

    /// Execute workspace-owned edits here. The caller handles requests that
    /// need an OS panel or a live platform permission check.
    pub fn panel_edit(&self, op: &str, id: &str, value: &str, en: bool) -> Option<&'static str> {
        let bad = || {
            if en {
                "Invalid setting."
            } else {
                "设置值无效。"
            }
        };
        let command = match op {
            "ocr" | "retry" | "recheck" | "undo" => {
                self.dismiss();
                self.edit_vision(op, value == "1");
                return Some("");
            }
            "pin.pauseKey" => Command::Pause {
                mask: value.parse().unwrap_or_default(),
            },
            "pin.defaultSpeed" => Command::Speed {
                speed: value.parse().unwrap_or_default(),
            },
            "edit" => Command::Edit {
                id: id.into(),
                key: value.into(),
            },
            "restoreEdit" => Command::RestoreEdit,
            "order" => match serde_json::from_str(value) {
                Ok(tools) => Command::Order { tools },
                Err(_) => {
                    self.notice_change(bad().into());
                    return Some("");
                }
            },
            "capture.doubleClick" => {
                let Some(mode) = super::tools::DoubleClick::ALL
                    .into_iter()
                    .find(|mode| mode.tag() == value)
                else {
                    self.notice_change(bad().into());
                    return Some("");
                };
                Command::SetDoubleClick(mode)
            }
            "includePins" if matches!(value, "0" | "1") => Command::IncludePins {
                enabled: value == "1",
            },
            "restoreTools" => Command::RestoreTools,
            "retryKeys" => {
                self.retry_hotkeys(en);
                return Some("");
            }
            "cycle" | "resetKeys" => {
                self.dismiss();
                self.edit_hotkeys(op, value == "1");
                return Some("");
            }
            "history" if value == "1" => return None,
            "history" | "hint" | "bubble" | "fold" | "pin.wheel" | "list" | "language" => {
                self.dismiss();
                if !self.general(op, value, DesktopWorkspace::is_trial()) {
                    self.notice_change(save_error(en).into());
                } else if op == "bubble" && value == "1" {
                    return Some("checkControl");
                }
                return Some("");
            }
            _ => return None,
        };
        self.dismiss();
        match self.configure(command) {
            Ok(Updated::Capture) => self.changed(0),
            Ok(Updated::Motion) => self.changed(16),
            Ok(Updated::Conflict { conflict }) => {
                let name = super::tools::label(&conflict, en);
                self.notice_change(if en {
                    format!(
                        "{value} is already assigned to “{name}”. The previous binding was kept."
                    )
                } else {
                    format!("按键 {value} 已用于「{name}」，原绑定已保留。")
                });
            }
            _ => self.notice_change(save_error(en).into()),
        }
        Some("")
    }
}

fn save_error(en: bool) -> &'static str {
    if en {
        "Settings could not be saved."
    } else {
        "无法保存设置。"
    }
}
