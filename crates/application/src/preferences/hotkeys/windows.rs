//! The Windows machine profile uses the virtual key of an ASCII letter or
//! digit and the MOD_* bit layout. Never interpret these as Carbon codes.
use super::*;

pub const QR_OR_PIN: &str = "剪贴板二维码或贴图";
pub const ALT: u32 = 1;
pub const CTRL: u32 = 2;
pub const SHIFT: u32 = 4;

pub(super) const CYCLE_KEY: Shortcut = Shortcut {
    code: b'V' as u32,
    modifiers: ALT,
};

pub(super) fn defaults() -> BTreeMap<String, Shortcut> {
    [
        ("截图", b'A', CTRL | ALT | SHIFT),
        ("专用复制", b'C', CTRL | ALT),
        ("剪贴板快览", b'V', ALT | SHIFT),
        ("快速粘贴", b'V', CTRL | ALT),
        (QR_OR_PIN, b'V', CTRL | ALT | SHIFT),
    ]
    .into_iter()
    .map(|(id, code, modifiers)| {
        (
            id.to_owned(),
            Shortcut {
                code: code.into(),
                modifiers,
            },
        )
    })
    .collect()
}

impl Shortcut {
    pub(super) fn title(self, _: bool) -> String {
        let mut title = String::new();
        for (bit, name) in [(CTRL, "Ctrl+"), (ALT, "Alt+"), (SHIFT, "Shift+")] {
            if self.modifiers & bit != 0 {
                title.push_str(name);
            }
        }
        if let Some(ch) = char::from_u32(self.code) {
            title.push(ch);
        }
        title
    }

    pub(super) fn valid(self) -> bool {
        let Ok(key) = u8::try_from(self.code) else {
            return false;
        };
        if !(key.is_ascii_uppercase() || key.is_ascii_digit())
            || self.modifiers & !(CTRL | ALT | SHIFT) != 0
        {
            return false;
        }
        let mods = u8::from(self.modifiers & CTRL != 0)
            | u8::from(self.modifiers & SHIFT != 0) << 1
            | u8::from(self.modifiers & ALT != 0) << 2;
        // The Mac paste-and-match-style shortcut is a configurable Windows
        // binding. Reserve the local QR and library commands instead.
        if self.modifiers == CTRL | SHIFT | ALT && key == b'V' {
            return true;
        }
        !(self.modifiers == CTRL | SHIFT && b"LQ".contains(&key)
            || self.modifiers == CTRL && b"YNOPRT".contains(&key))
            && andthen_core::input::shortcuts::andthen_shortcut_valid(key, mods)
    }

    pub(super) fn matches(self, flags: Option<u32>) -> bool {
        flags.is_none_or(|f| f == self.modifiers)
    }
    pub(super) fn capture(self) -> Capture {
        match self.code {
            27 => Capture::Cancel,
            9 if self.modifiers & !SHIFT == 0 => Capture::Traverse,
            8 | 46 if self.modifiers == 0 => Capture::Clear,
            _ => Capture::Set,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keys_are_distinct_recordable_and_visible() {
        let saved = defaults();
        assert_eq!(saved.len(), 5);
        assert_eq!(saved[QR_OR_PIN].title(true), "Ctrl+Alt+Shift+V");
        for key in b"LQV" {
            assert!(
                !Shortcut {
                    code: u32::from(*key),
                    modifiers: CTRL | SHIFT
                }
                .valid()
            );
        }
        let mut seen = BTreeSet::new();
        for (id, key) in saved {
            assert!(global(&id));
            assert!(key.valid());
            assert!(seen.insert((key.code, key.modifiers)));
        }
        assert!(
            !Shortcut {
                code: b'V'.into(),
                modifiers: CTRL
            }
            .valid()
        );
        assert!(
            !Shortcut {
                code: b'C'.into(),
                modifiers: CTRL
            }
            .valid()
        );
    }
}
