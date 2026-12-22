//! Main-thread change notifications carry no stored policy or key table.
//! GPUI consumes a coalesced invalidation. Native adapters observe only
//! changes requiring a system side effect, even when no panel is open.
use super::{
    Edit, Effect, Profile,
    tools::{Command, Updated},
};
use crate::workspace::DesktopWorkspace;
use std::{
    cell::{Cell, RefCell},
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
        if self.allowed(true, id) {
            let _ = self.edit(Edit {
                tab: "selection".into(),
                op: "disableSelection".into(),
                value: id.into(),
                ..Default::default()
            });
        }
    }
}

impl Profile {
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
    /// Revalidate the destination on return from the native chooser. This also
    /// prevents a delayed response from adding to a list whose mode changed.
    pub fn add_applications(&self, list: &str, picked: Vec<Option<String>>, en: bool) -> bool {
        self.dismiss();
        let result = self.edit(Edit {
            tab: if list == "history" {
                "tab.privacy"
            } else {
                "tab.general"
            }
            .into(),
            op: "add".into(),
            id: list.into(),
            picked: Some(picked),
            ..Default::default()
        });
        if result.failed {
            self.notice_change(
                if en {
                    "Settings could not be saved."
                } else {
                    "无法保存设置。"
                }
                .into(),
            );
        } else if result.receipt.unrecognized {
            self.notice_change(
                if en {
                    "Some applications had no usable identifier."
                } else {
                    "部分应用没有可识别的标识符，未能添加。"
                }
                .into(),
            );
        }
        !result.failed && result.receipt.effect == Effect::RefreshHistory
    }

    /// Execute workspace-owned edits here. The caller handles requests that
    /// need an OS panel or a live platform permission check.
    pub fn panel_edit(&self, op: &str, id: &str, value: &str, en: bool) -> Option<&'static str> {
        let failure = if en {
            "Settings could not be saved."
        } else {
            "无法保存设置。"
        };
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
            "history" | "hint" | "bubble" | "fold" | "pin.wheel" | "list" | "remove"
            | "language" => {
                self.dismiss();
                let tab = if op == "remove" && id == "history" {
                    "tab.privacy"
                } else {
                    "tab.general"
                };
                let snapshot = self.edit(Edit {
                    tab: tab.into(),
                    trial: DesktopWorkspace::is_trial(),
                    op: op.into(),
                    id: id.into(),
                    value: value.into(),
                    ..Default::default()
                });
                if snapshot.failed {
                    self.notice_change(failure.into());
                }
                return Some(match snapshot.receipt.effect {
                    Effect::CheckAccessibility => "checkControl",
                    Effect::RefreshHistory => "refreshHistory",
                    _ => "",
                });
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
            _ => self.notice_change(failure.into()),
        }
        Some("")
    }
}
