//! Permission requests may finish after navigation, revocation or a library
//! switch. A result applies only to the requesting profile and pending edit.
use super::Profile;
use std::rc::{Rc, Weak};

pub struct Authorization {
    profile: Weak<Profile>,
    request: Rc<()>,
    english: bool,
}

impl Profile {
    pub fn requesting_notifications(&self) -> bool {
        self.signals.authorization.borrow().strong_count() != 0
    }

    pub fn notifications(
        self: &Rc<Self>,
        enable: bool,
        bundled: bool,
        english: bool,
    ) -> Option<Authorization> {
        self.dismiss();
        if !enable {
            self.signals.authorization.take();
            if !self.set_notifications(false) {
                self.notification_error(english);
            }
            return None;
        }
        if self.invalid() {
            self.notification_error(english);
            return None;
        }
        if self.requesting_notifications() {
            return None;
        }
        if !bundled {
            self.notice_change(
                if english {
                    "Launch AndThen from an application bundle to enable notifications."
                } else {
                    "请从应用程序中启动 AndThen 后再开启通知。"
                }
                .into(),
            );
            return None;
        }
        let request = Rc::new(());
        self.signals.authorization.replace(Rc::downgrade(&request));
        self.changed(0);
        Some(Authorization {
            profile: Rc::downgrade(self),
            request,
            english,
        })
    }
    fn notification_error(&self, en: bool) {
        self.notice_change(
            if en {
                "Could not save notification settings."
            } else {
                "无法保存通知设置。"
            }
            .into(),
        );
    }
}

impl Authorization {
    pub fn finish(self, allowed: Option<bool>) {
        let Some(profile) = self.profile.upgrade() else {
            return;
        };
        if !profile
            .signals
            .authorization
            .borrow()
            .ptr_eq(&Rc::downgrade(&self.request))
        {
            return;
        }
        profile.signals.authorization.take();
        let Some(allowed) = allowed else {
            profile.notice_change(
                if self.english {
                    "Could not request notifications."
                } else {
                    "无法申请通知权限。"
                }
                .into(),
            );
            return;
        };
        if !profile.set_notifications(allowed) {
            profile.notification_error(self.english);
        } else if !allowed {
            profile.notice_change(
                if self.english {
                    "Allow AndThen in System Settings → Notifications."
                } else {
                    "请在「系统设置」的「通知」中允许 AndThen 发送通知。"
                }
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_system_answer_cannot_reverse_a_newer_decision() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let p = Rc::new(Profile::open(&root));
        let old = p.notifications(true, true, true).unwrap();
        assert!(p.notifications(true, true, true).is_none());
        p.notifications(false, true, true);
        let current = p.notifications(true, true, true).unwrap();
        old.finish(Some(true));
        assert!(!p.notifications_enabled());
        assert!(p.requesting_notifications());
        current.finish(Some(true));
        assert!(!p.requesting_notifications());
        assert!(Profile::open(&root).notifications_enabled());
        p.notifications(false, true, true);
        assert!(!Profile::open(&root).notifications_enabled());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
