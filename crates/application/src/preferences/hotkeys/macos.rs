//! Carbon key codes are a machine profile format. No Carbon imports or
//! registrations here; the endpoint only takes/relinquishes a numbered key.
use super::*;
const CMD: u32 = 1 << 8;
const SHIFT: u32 = 1 << 9;
const OPTION: u32 = 1 << 11;
const CTRL: u32 = 1 << 12;
const MASK: u32 = CMD | SHIFT | OPTION | CTRL;
pub(super) const CYCLE_KEY: Shortcut = Shortcut {
    code: 9,
    modifiers: OPTION,
};
pub(super) fn defaults() -> BTreeMap<String, Shortcut> {
    [
        ("截图", 0, OPTION | SHIFT),
        ("专用复制", 8, OPTION | CMD),
        ("剪贴板快览", 9, OPTION | SHIFT),
        ("快速粘贴", 9, OPTION | CMD),
    ]
    .into_iter()
    .map(|(id, code, modifiers)| (id.to_owned(), Shortcut { code, modifiers }))
    .collect()
}
impl Shortcut {
    fn name(self, en: bool) -> &'static str {
        const NAMES: [&str; 48] = [
            "A", "S", "D", "F", "H", "G", "Z", "X", "C", "V", "", "B", "Q", "W", "E", "R", "Y",
            "T", "1", "2", "3", "4", "6", "5", "=", "9", "7", "-", "8", "0", "]", "O", "U", "[",
            "I", "P", "", "L", "J", "'", "K", ";", "\\", ",", "/", "N", "M", ".",
        ];
        match self.code {
            0..=47 => NAMES[self.code as usize],
            49 => {
                if en {
                    "Space"
                } else {
                    "空格"
                }
            }
            50 => "`",
            122 => "F1",
            120 => "F2",
            99 => "F3",
            118 => "F4",
            96 => "F5",
            97 => "F6",
            98 => "F7",
            100 => "F8",
            101 => "F9",
            109 => "F10",
            103 => "F11",
            111 => "F12",
            _ => "",
        }
    }
    pub(super) fn title(self, en: bool) -> String {
        let mut title = String::new();
        for (bit, text) in [(CTRL, '⌃'), (OPTION, '⌥'), (SHIFT, '⇧'), (CMD, '⌘')] {
            if self.modifiers & bit != 0 {
                title.push(text);
            }
        }
        title.push_str(self.name(en));
        title
    }
    pub(super) fn valid(self) -> bool {
        let name = self.name(true);
        if name.is_empty() || self.modifiers & !MASK != 0 {
            return false;
        }
        let mut modifiers = 0u8;
        for (i, bit) in [CMD, SHIFT, OPTION, CTRL].into_iter().enumerate() {
            if self.modifiers & bit != 0 {
                modifiers |= 1 << i;
            }
        }
        let code = if self.code == 49 {
            32
        } else if name.len() == 1 {
            name.as_bytes()[0]
        } else {
            128
        };
        andthen_core::input::shortcuts::andthen_shortcut_valid(code, modifiers)
    }
    pub(super) fn matches(self, flags: Option<u32>) -> bool {
        flags.is_none_or(|f| f & MASK == self.modifiers)
    }
    pub(super) fn capture(self) -> Capture {
        match self.code {
            53 => Capture::Cancel,
            48 if self.modifiers & !SHIFT == 0 => Capture::Traverse,
            51 | 117 if self.modifiers == 0 => Capture::Clear,
            _ => Capture::Set,
        }
    }
}
