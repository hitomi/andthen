//! Tool preferences are per machine. The platform supplies the physical key
//! codes it can register. Ordering, conflicts, defaults and changes live here.
use super::Profile;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub const TOOLS: &[&str] = &[
    "选择",
    "矩形",
    "椭圆",
    "箭头",
    "画笔",
    "文字",
    "直线",
    "序号",
    "马赛克",
    "模糊",
    "实色遮挡",
    "聚光灯",
    "局部放大镜",
    "尺寸标注",
    "图片水印",
];
pub const TOGGLE_DISPLAY: &str = "切换显示器选择";
pub const REFRESH_CAPTURE: &str = "刷新截图";
pub const TOGGLE_LOUPE: &str = "切换跟随放大镜";
pub const CYCLE_COLOR_FORMAT: &str = "切换色值格式";
const SCREEN: [(&str, &str); 4] = [
    (TOGGLE_DISPLAY, "Tab"),
    (REFRESH_CAPTURE, "F5"),
    (TOGGLE_LOUPE, "Z"),
    (CYCLE_COLOR_FORMAT, "C"),
];
pub const EDIT: [(&str, &str); 10] = [
    ("矩形", "R"),
    ("文字", "T"),
    ("箭头", "A"),
    ("马赛克", "M"),
    ("取色", "I"),
    ("上次选区", "F"),
    SCREEN[0],
    SCREEN[1],
    SCREEN[2],
    SCREEN[3],
];

// Existing profiles omit actions introduced after they were saved. An
// explicit empty binding prevents a cleared shortcut from returning on load.
mod bindings {
    use super::*;

    pub(super) fn serialize<S: serde::Serializer>(
        keys: &BTreeMap<String, String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut stored = keys.clone();
        for (id, _) in SCREEN {
            stored.entry(id.into()).or_default();
        }
        stored.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, String>, D::Error> {
        let mut keys = BTreeMap::<String, String>::deserialize(deserializer)?;
        for (id, default) in SCREEN {
            // An older profile may already use the new default for another tool.
            match keys.get(id) {
                Some(value) if value.is_empty() => {
                    keys.remove(id);
                }
                None if !keys.values().any(|value| value == default) => {
                    keys.insert(id.into(), default.into());
                }
                _ => {}
            }
        }
        Ok(keys)
    }
}

pub fn edit_keys(id: &str) -> impl Iterator<Item = String> {
    let screen = SCREEN.iter().any(|(name, _)| *name == id);
    SCREEN
        .iter()
        .filter(move |(_, key)| screen && key.len() > 1)
        .map(|(_, key)| key.to_string())
        .chain(('A'..='Z').map(|c| c.to_string()))
}

pub(crate) fn edit_code(key: &str) -> Option<u8> {
    match key.as_bytes() {
        [c @ b'A'..=b'Z'] => Some(*c),
        b"Tab" => Some(b'\t'),
        b"F5" => Some(andthen_core::graphics::keyboard::F5),
        _ => None,
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DoubleClick {
    #[default]
    Copy,
    PinAndCopy,
    Pin,
}
impl DoubleClick {
    pub const ALL: [Self; 3] = [Self::Copy, Self::PinAndCopy, Self::Pin];
    pub fn tag(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::PinAndCopy => "pinAndCopy",
            Self::Pin => "pin",
        }
    }
}

pub const VISIBLE: usize = 6;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capture {
    #[serde(default)]
    pub double_click: DoubleClick,
    pub include_pins: bool,
    pub tools: Vec<String>,
    #[serde(with = "bindings")]
    pub keys: BTreeMap<String, String>,
}
impl Default for Capture {
    fn default() -> Self {
        Self {
            double_click: DoubleClick::default(),
            include_pins: true,
            tools: TOOLS[..VISIBLE].iter().map(|s| s.to_string()).collect(),
            keys: EDIT.map(|(k, v)| (k.into(), v.into())).into(),
        }
    }
}
impl Capture {
    pub fn standard(&self) -> bool {
        self.tools
            .iter()
            .map(String::as_str)
            .eq(TOOLS[..VISIBLE].iter().copied())
    }
    fn valid(&self) -> bool {
        let mut used = BTreeSet::new();
        let mut keys = BTreeSet::new();
        self.tools
            .iter()
            .all(|t| TOOLS.contains(&t.as_str()) && used.insert(t))
            && self.keys.iter().all(|(k, v)| {
                EDIT.iter().any(|(name, _)| name == k)
                    && (v.len() == 1 || SCREEN.iter().any(|(id, _)| *id == k))
                    && edit_code(v).is_some()
                    && keys.insert(v)
            })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    /// Primary, shift, alt, control in the same order as shortcut modifiers.
    pub pause: u8,
    pub speed: f64,
}
impl Default for Motion {
    fn default() -> Self {
        Self {
            pause: 4,
            speed: 1.0,
        }
    }
}
impl Motion {
    fn valid(&self) -> bool {
        self.pause <= 15
            && matches!(self.pause.count_ones(), 1 | 2)
            && (0.25..=3.0).contains(&self.speed)
            && (self.speed * 4.0).fract() == 0.0
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
#[repr(C)]
pub struct Shortcut {
    pub code: u32,
    pub modifiers: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Shortcuts {
    pub assigned: Option<BTreeMap<String, Shortcut>>,
    pub cycle: Option<Shortcut>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tools {
    pub capture: Capture,
    pub motion: Motion,
    pub shortcuts: Shortcuts,
    pub desired: bool,
    pub working: Option<bool>,
}
impl Tools {
    pub fn valid(&self) -> bool {
        let mut used = BTreeSet::new();
        self.capture.valid()
            && self.motion.valid()
            && self.shortcuts.assigned.as_ref().is_none_or(|a| {
                a.iter()
                    .all(|(id, target)| !id.is_empty() && id.len() <= 128 && used.insert(*target))
            })
    }
}

pub enum Command {
    SetDoubleClick(DoubleClick),
    RestoreEdit,
    RestoreTools,
    IncludePins {
        enabled: bool,
    },
    Order {
        tools: Vec<String>,
    },
    Edit {
        id: String,
        key: String,
    },
    Pause {
        mask: u8,
    },
    Speed {
        speed: f64,
    },
    Register {
        defaults: BTreeMap<String, Shortcut>,
        id: String,
        key: Option<Shortcut>,
        remember: bool,
    },
    Prune {
        removed: Vec<String>,
    },
    ResetKeys,
}
#[derive(Debug)]
pub enum Updated {
    Capture,
    Motion,
    Keys(Shortcuts),
    Conflict { conflict: String },
}
impl Profile {
    pub fn configure(&self, command: Command) -> io::Result<Updated> {
        use Command::*;
        let mut next = self.tools();
        let capture = &mut next.capture;
        let motion = &mut next.motion;
        let keys = &mut next.shortcuts;
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        let result = match command {
            Speed { speed } => {
                motion.speed = speed;
                Updated::Motion
            }
            Pause { mask } => {
                motion.pause = mask;
                Updated::Motion
            }
            ResetKeys => {
                *keys = Shortcuts::default();
                Updated::Keys(keys.clone())
            }
            Prune { removed } => {
                if let Some(assigned) = keys.assigned.as_mut() {
                    for id in removed
                        .into_iter()
                        .filter(|id| id.starts_with("template.") || id.starts_with("script."))
                    {
                        assigned.remove(&id);
                    }
                }
                Updated::Keys(keys.clone())
            }
            Register {
                defaults,
                id,
                key,
                remember,
            } => {
                let assigned = keys.assigned.get_or_insert(defaults);
                if let Some(key) = key {
                    if let Some((owner, _)) =
                        assigned.iter().find(|(name, k)| **name != id && **k == key)
                    {
                        return Ok(Updated::Conflict {
                            conflict: owner.clone(),
                        });
                    }
                    assigned.insert(id.clone(), key);
                } else {
                    assigned.remove(&id);
                }
                if id == "循环选择" && !remember {
                    keys.cycle = key;
                }
                Updated::Keys(keys.clone())
            }
            command => {
                match command {
                    SetDoubleClick(mode) => capture.double_click = mode,
                    RestoreEdit => capture.keys = super::tools::Capture::default().keys,
                    RestoreTools => capture.tools = super::tools::Capture::default().tools,
                    IncludePins { enabled } => capture.include_pins = enabled,
                    Order { tools } => capture.tools = tools,
                    Edit { id, key } => {
                        if !EDIT.iter().any(|(k, _)| *k == id) {
                            return Err(invalid());
                        }
                        if key.is_empty() {
                            capture.keys.remove(&id);
                        } else {
                            let key = if key.eq_ignore_ascii_case("Tab") {
                                "Tab".to_owned()
                            } else {
                                key.to_ascii_uppercase()
                            };
                            if let Some((name, _)) =
                                capture.keys.iter().find(|(k, v)| **k != id && **v == key)
                            {
                                return Ok(Updated::Conflict {
                                    conflict: name.clone(),
                                });
                            }
                            capture.keys.insert(id, key);
                        }
                    }
                    _ => return Err(invalid()),
                }
                Updated::Capture
            }
        };
        self.save_tools(next)?;
        Ok(result)
    }
}

pub fn label(id: &str, en: bool) -> &str {
    if !en {
        return id;
    }
    match id {
        "选择" => "Select",
        "矩形" => "Rectangle",
        "椭圆" => "Ellipse",
        "箭头" => "Arrow",
        "画笔" => "Pen",
        "文字" => "Text",
        "直线" => "Line",
        "序号" => "Number",
        "马赛克" => "Mosaic",
        "模糊" => "Blur",
        "实色遮挡" => "Redact",
        "聚光灯" => "Spotlight",
        "局部放大镜" => "Magnifier",
        "尺寸标注" => "Dimensions",
        "图片水印" => "Image watermark",
        "取色" => "Pick color",
        "上次选区" => "Previous selection",
        TOGGLE_DISPLAY => "Switch between window and display",
        REFRESH_CAPTURE => "Refresh screenshot",
        TOGGLE_LOUPE => "Toggle cursor magnifier",
        CYCLE_COLOR_FORMAT => "Cycle color format",
        _ => id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_screen_keys_get_defaults_but_explicit_clears_stay_cleared() {
        let saved: Capture =
            serde_json::from_str(r#"{"includePins":false,"tools":[],"keys":{"文字":"B"}}"#)
                .unwrap();
        assert_eq!(saved.keys[TOGGLE_DISPLAY], "Tab");
        assert_eq!(saved.keys[REFRESH_CAPTURE], "F5");
        assert_eq!(saved.keys[TOGGLE_LOUPE], "Z");
        assert_eq!(saved.keys[CYCLE_COLOR_FORMAT], "C");
        assert_eq!(saved.keys["文字"], "B");
        assert!(!saved.keys.contains_key("上次选区"));

        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let profile = Profile::open(&root);
        let bind = |id: &str, key: &str| {
            profile.configure(Command::Edit {
                id: id.into(),
                key: key.into(),
            })
        };
        assert!(matches!(
            bind(REFRESH_CAPTURE, "tab").unwrap(),
            Updated::Conflict { .. }
        ));
        assert!(bind(REFRESH_CAPTURE, "left").is_err());
        bind(TOGGLE_DISPLAY, "").unwrap();
        bind(REFRESH_CAPTURE, "Tab").unwrap();
        bind(TOGGLE_LOUPE, "").unwrap();
        bind(CYCLE_COLOR_FORMAT, "z").unwrap();
        let reopened = Profile::open(&root);
        let keys = reopened.capture().keys;
        assert!(!keys.contains_key(TOGGLE_DISPLAY));
        assert_eq!(keys[REFRESH_CAPTURE], "Tab");
        assert!(!keys.contains_key(TOGGLE_LOUPE));
        assert_eq!(keys[CYCLE_COLOR_FORMAT], "Z");
        reopened.configure(Command::RestoreEdit).unwrap();
        assert_eq!(Profile::open(&root).capture().keys, Capture::default().keys);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn loupe_defaults_never_take_over_an_existing_tool_binding() {
        let saved: Capture = serde_json::from_str(
            r#"{"includePins":false,"tools":[],"keys":{"矩形":"Z","取色":"C"}}"#,
        )
        .unwrap();
        assert!(saved.valid());
        assert_eq!(saved.keys["矩形"], "Z");
        assert_eq!(saved.keys["取色"], "C");
        for id in [TOGGLE_LOUPE, CYCLE_COLOR_FORMAT] {
            assert!(!saved.keys.contains_key(id));
            let options: Vec<_> = edit_keys(id).collect();
            assert_eq!(options.iter().collect::<BTreeSet<_>>().len(), options.len());
        }
        let json = serde_json::to_string(&saved).unwrap();
        assert_eq!(serde_json::from_str::<Capture>(&json).unwrap(), saved);
    }

    #[test]
    fn paired_settings_commit_once_and_conflicts_do_not_displace_existing_choices() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let p = Profile::open(&root);
        assert!(matches!(
            p.configure(Command::Edit {
                id: "文字".into(),
                key: "a".into()
            })
            .unwrap(),
            Updated::Conflict { .. }
        ));
        assert!(
            p.configure(Command::Order {
                tools: vec!["画笔".into(), "画笔".into()]
            })
            .is_err()
        );
        assert!(p.configure(Command::Pause { mask: 7 }).is_err());
        assert!(p.configure(Command::Speed { speed: 1.1 }).is_err());
        assert!(!root.exists());
        p.configure(Command::Speed { speed: 1.75 }).unwrap();
        p.configure(Command::Pause { mask: 5 }).unwrap();
        p.configure(Command::Edit {
            id: "上次选区".into(),
            key: String::new(),
        })
        .unwrap();
        let key = Shortcut {
            code: 9,
            modifiers: 2048,
        };
        let update = |id: &str, key, remember| Command::Register {
            defaults: Default::default(),
            id: id.into(),
            key,
            remember,
        };
        p.configure(update("循环选择", Some(key), false)).unwrap();
        assert!(matches!(
            p.configure(update("快速粘贴", Some(key), false)).unwrap(),
            Updated::Conflict { .. }
        ));
        p.configure(update("循环选择", None, true)).unwrap();
        let loaded = Profile::open(&root).tools();
        assert_eq!(
            loaded.motion,
            Motion {
                pause: 5,
                speed: 1.75
            }
        );
        assert!(!loaded.capture.keys.contains_key("上次选区"));
        assert_eq!(loaded.shortcuts.cycle, Some(key));
        assert_eq!(loaded.shortcuts.assigned.unwrap().len(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }
}
