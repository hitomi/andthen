//! A menu lease identifies one immutable, workspace-local revision.
//! GPUI sees presentation rows and never needs to fetch a prompt or script.
use super::*;
use andthen_core::ParameterKind;
use std::{cell::RefCell, rc::Rc};

thread_local! {
    // One workspace owns one published menu. Never reuse a revision after
    // clearing the menu or switching workspaces.
    static ACTIVE_MENU: RefCell<(u64, Option<Rc<Menu>>)> = const { RefCell::new((0, None)) };
}

fn active_revision() -> u64 {
    ACTIVE_MENU.with_borrow(|(revision, _)| *revision)
}

impl MenuItem {
    pub(crate) fn key(&self) -> String {
        format!(
            "{}.{}",
            if self.script { "script" } else { "template" },
            self.id.as_hyphenated().to_string().to_ascii_uppercase()
        )
    }

    fn title(&self, english: bool) -> &str {
        if self.stock && english {
            stock_title(&self.name)
        } else {
            &self.name
        }
    }

    fn option(&self) -> Option<&ActionParameter> {
        match self.parameters.as_slice() {
            [one] if matches!(one.kind, ParameterKind::Choice) => Some(one),
            _ => None,
        }
    }
}

// Keep persisted names, option IDs and overrides in the original language.
pub(crate) fn stock_title(name: &str) -> &str {
    match name {
        "翻译" => "Translate",
        "提炼要点" => "Summarize",
        "解释报错" => "Explain Error",
        "看图回答" => "Ask About Image",
        "整理截图文字" => "Organize Screenshot Text",
        "Base64 编码" => "Encode Base64",
        "Base64 解码" => "Decode Base64",
        "整理 JSON" => "Format JSON",
        "压缩 JSON" => "Minify JSON",
        "去除首尾空白" => "Trim Whitespace",
        _ => name,
    }
}

pub(crate) fn language_selector(field: &ActionParameter) -> bool {
    field.id.as_u128() == 0x00000000_0000_4000_8000_000000000201
        && field.default_source == Some(andthen_core::DefaultSource::TargetLanguage)
        && field.label == "目标语言"
        && field.key == "language"
        && matches!(field.kind, ParameterKind::Choice)
        && field
            .options
            .iter()
            .map(String::as_str)
            .take(3)
            .eq(["英语", "简体中文", "日语"])
}

pub(crate) fn option_label(value: &str, translate: bool) -> &str {
    match (translate, value) {
        (true, "英语") => "English",
        (true, "简体中文") => "Simplified Chinese",
        (true, "日语") => "Japanese",
        _ => value,
    }
}

#[derive(Clone, Deserialize)]
pub struct OptionLabel {
    pub label: String,
    pub selected: bool,
    #[serde(skip)]
    pub unavailable: Option<crate::operations::Reason>,
}

#[derive(Clone, Deserialize)]
pub struct Button {
    pub title: String,
    pub detail: String,
    pub parameter: String,
    pub script: bool,
    pub choices: Vec<OptionLabel>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Surface {
    #[default]
    Text,
    OcrText,
    Image {
        ocr: bool,
    },
    Capture,
    Tips,
    Scripts,
}

impl Surface {
    fn fields(self) -> (bool, usize, bool) {
        let text = matches!(self, Self::Text | Self::OcrText);
        let ocr = matches!(
            self,
            Self::OcrText | Self::Capture | Self::Image { ocr: true }
        );
        (text, usize::from(!text), ocr)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Projection {
    pub lease: u64,
    surface: Surface,
    suggestion: Option<Uuid>,
}

impl Menu {
    // The catalog reuses each immutable definition only while its identity,
    // body and parameters match. Settings also cover model or endpoint edits
    // that leave the displayed name unchanged.
    fn same_revision(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.settings == other.settings
            && self.layout == other.layout
            && self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(&other.items)
                .all(|(a, b)| Arc::ptr_eq(&a.definition, &b.definition) && a.revision == b.revision)
    }

    fn ordered(&self) -> impl Iterator<Item = &MenuItem> {
        self.layout
            .toolbar
            .iter()
            .chain(&self.layout.other)
            .map(|&i| &self.items[i])
    }
    fn menu_for(&self, projection: Projection) -> (Vec<&MenuItem>, usize) {
        match projection.surface {
            Surface::Tips => (self.items.iter().filter(|i| i.tip).take(2).collect(), 0),
            Surface::Scripts => (self.items.iter().filter(|i| i.script).collect(), 0),
            surface => {
                let (text, images, ocr) = surface.fields();
                let rows: Vec<_> = self.ordered().collect();
                let candidates = rows
                    .iter()
                    .map(|item| actions::Candidate {
                        id: *item.id.as_bytes(),
                        script: item.script,
                        enabled: item.definition.operation.preview_fields(text, images, ocr),
                        original: item.stock,
                    })
                    .collect::<Vec<_>>();
                let (layout, _) = actions::choices(
                    &candidates,
                    self.layout.toolbar.len(),
                    projection.suggestion,
                );
                let pinned = layout.toolbar.len();
                (
                    layout
                        .toolbar
                        .into_iter()
                        .chain(layout.other)
                        .map(|index| rows[index])
                        .collect(),
                    pinned,
                )
            }
        }
    }
    fn chooser(&self, projection: Projection, english: bool) -> Vec<(String, String, bool)> {
        self.menu_for(projection)
            .0
            .into_iter()
            .map(|i| (i.revision.clone(), i.title(english).to_owned(), i.enabled))
            .collect()
    }
    fn choice(
        &self,
        projection: Projection,
        index: usize,
        option: Option<usize>,
    ) -> Option<(bool, Selection)> {
        let item = *self.menu_for(projection).0.get(index)?;
        let overrides = match (item.option(), option) {
            (Some(field), Some(n)) => Some(HashMap::from([(
                field.key.clone(),
                field.options.get(n)?.clone(),
            )])),
            (None, None) => None,
            _ => return None,
        };
        Some((
            item.script,
            Selection {
                id: item.id,
                revision: item.revision.clone(),
                overrides,
            },
        ))
    }

    fn template(&self, projection: Projection, revision: &str) -> Option<Uuid> {
        self.menu_for(projection)
            .0
            .into_iter()
            .find(|item| !item.script && item.revision == revision)
            .map(|item| item.id)
    }
}

pub enum Launch {
    Action(Box<crate::operations::Choice>, HashMap<String, String>),
    Conversation(async_channel::Receiver<()>),
}

impl Projection {
    /// Publishing a replacement retires the old chooser entries on both platforms.
    pub fn refresh_local() {
        let app = crate::workspace::DesktopWorkspace::application();
        let next = crate::workspace::DesktopWorkspace::editor()
            .and_then(|editor| editor.menu())
            .map(Rc::new);
        let changed = ACTIVE_MENU.with_borrow_mut(|(revision, active)| {
            if let (Some(old), Some(new)) = (&active, &next)
                && old.same_revision(new)
            {
                return false;
            }
            *revision += 1;
            *active = next.clone();
            true
        });
        if changed && let Some(menu) = next {
            crate::editor::pad::changed();
            if let Some(profile) = app.as_ref().and_then(|app| app.preferences.get()) {
                profile.follow_bindings(
                    menu.ordered()
                        .filter(|r| r.enabled)
                        .map(MenuItem::key)
                        .collect(),
                );
            }
        }
    }

    fn menu(self) -> Option<Rc<Menu>> {
        ACTIVE_MENU.with_borrow(|(revision, menu)| {
            if *revision == self.lease {
                menu.clone()
            } else {
                None
            }
        })
    }

    // Conversation windows operate without a native menu lease. A stale
    // chooser revision cannot select a replacement with the same UUID.
    fn text_menu() -> Option<(Self, Menu)> {
        let menu = crate::workspace::DesktopWorkspace::editor()?.menu()?;
        Some((
            Self {
                surface: Surface::Tips,
                ..Self::default()
            },
            menu,
        ))
    }
    pub(crate) fn selected(self, value: &str) -> Option<(bool, Selection)> {
        let (index, option) = match value.split_once(':') {
            Some((index, option)) => (index, Some(option.parse().ok()?)),
            None => (value, None),
        };
        self.menu()?.choice(self, index.parse().ok()?, option)
    }

    pub fn capture() -> Self {
        Self {
            surface: Surface::Capture,
            ..Self::text(None)
        }
    }

    /// Resolve only against the menu that painted the screenshot toolbar.
    pub fn capture_template(self, index: usize, option: Option<usize>) -> Option<Selection> {
        if self.surface != Surface::Capture {
            return None;
        }
        let (script, selected) = self.menu()?.choice(self, index, option)?;
        (!script).then_some(selected)
    }

    /// Resolve a painted toolbar entry against its original lease and the
    /// live definition. A display index is never an invocation identity.
    pub fn shortcut(
        self,
        value: Option<&str>,
        input: &crate::content::Selection,
        preview: bool,
        current: impl FnOnce() -> bool,
    ) -> Option<Launch> {
        if !current() {
            return None;
        }
        use crate::{
            ai::presenter, ai::session::LibraryInput, ai::session::Origin,
            workspace::DesktopWorkspace,
        };
        let app = DesktopWorkspace::application()?;
        if let Some(value) = value {
            let (script, selected) = self.selected(value)?;
            // Keep refusal reasons for the panel. The live invocation checks
            // the selected branch, including the current model and input.
            let choice = selected.candidate(&app, script, input)?;
            return Some(Launch::Action(
                Box::new(choice),
                selected.overrides.unwrap_or_default(),
            ));
        }
        let selection = app.tasks.bind(input.clone()).ok()?;
        let origin = if preview {
            Origin::Clipboard
        } else {
            Origin::Library
        };
        let ticket = app
            .conversations
            .stage(LibraryInput::selected(selection, origin)?);
        let (tx, rx) = async_channel::bounded(1);
        if !presenter::open_observed(ticket, None, None, true, tx) {
            app.conversations.take_images(ticket);
            return None;
        }
        Some(Launch::Conversation(rx))
    }
    pub(crate) fn text_action(value: &str) -> Option<Uuid> {
        let (projection, menu) = Self::text_menu()?;
        menu.template(projection, value)
    }
    pub(crate) fn text_actions(english: bool) -> Vec<(String, String, bool)> {
        let Some((projection, menu)) = Self::text_menu() else {
            return Vec::new();
        };
        menu.chooser(projection, english)
    }
    pub(crate) fn text(suggestion: Option<Uuid>) -> Self {
        Self {
            lease: active_revision(),
            surface: Surface::Text,
            suggestion,
        }
    }
    pub(crate) fn ocr_text() -> Self {
        Self {
            surface: Surface::OcrText,
            ..Self::text(None)
        }
    }
    pub(crate) fn image(ocr: bool) -> Self {
        Self {
            surface: Surface::Image { ocr },
            ..Self::text(None)
        }
    }
    pub(crate) fn width(self, english: bool) -> f64 {
        let Some(menu) = self.menu() else {
            return 0.0;
        };
        let (rows, pinned) = menu.menu_for(self);
        rows.iter()
            .take(pinned.min(4))
            .map(|row| {
                (34.0 + 13.0 * row.title(english).chars().take(10).count() as f64)
                    .clamp(64.0, 142.0)
            })
            .sum()
    }
    pub fn pinned(self) -> usize {
        self.menu().map_or(0, |menu| menu.menu_for(self).1)
    }
    pub(crate) fn active_scripts() -> Self {
        Self {
            lease: active_revision(),
            surface: Surface::Scripts,
            suggestion: None,
        }
    }
    pub fn active_shortcuts(english: bool) -> Vec<(String, String)> {
        Self {
            lease: active_revision(),
            ..Self::default()
        }
        .shortcuts(english)
    }
    pub fn shortcuts(self, english: bool) -> Vec<(String, String)> {
        let Some(menu) = self.menu() else {
            return vec![];
        };
        menu.ordered()
            .filter(|r| r.enabled)
            .map(|r| (r.key(), r.title(english).to_owned()))
            .collect()
    }
    pub fn buttons(self, english: bool) -> Vec<Button> {
        let Some(menu) = self.menu() else {
            return vec![];
        };
        menu.menu_for(self)
            .0
            .into_iter()
            .map(|item| {
                let title = item.title(english);
                let role = if item.script {
                    if english {
                        "Local Script"
                    } else {
                        "本地脚本"
                    }
                } else {
                    "AI"
                };
                let mut detail = format!("{title} · {role}");
                if !item.script {
                    let target = match &item.destination {
                        Some(Some((name, _))) => name.as_str(),
                        Some(None) if english => "Assigned model unavailable",
                        Some(None) => "指定的模型不可用",
                        None if english => "No model selected",
                        None => "未设置模型",
                    };
                    detail.push_str(" · ");
                    detail.push_str(target);
                }
                let mut parameter = String::new();
                let mut choices = vec![];
                if let Some(field) = item.option() {
                    let translate = english && language_selector(field);
                    let (text, images, ocr) = self.surface.fields();
                    let limit = item
                        .destination
                        .as_ref()
                        .and_then(Option::as_ref)
                        .map(|m| m.1);
                    parameter = if translate {
                        "Target language".into()
                    } else {
                        field.label.clone()
                    };
                    choices = field
                        .options
                        .iter()
                        .map(|value| OptionLabel {
                            label: option_label(value, translate).to_owned(),
                            selected: field.default_value == *value,
                            unavailable: if !item.script && limit.is_none() {
                                Some(crate::operations::Reason::Model)
                            } else {
                                item.definition
                                    .operation
                                    .preview_option(
                                        text,
                                        images,
                                        ocr,
                                        &HashMap::from([(field.key.clone(), value.clone())]),
                                        limit,
                                    )
                                    .err()
                            },
                        })
                        .collect();
                }
                Button {
                    title: title.to_owned(),
                    detail,
                    parameter,
                    script: item.script,
                    choices,
                }
            })
            .collect()
    }
    pub fn chooser(self, english: bool) -> Vec<(String, String, bool)> {
        let Some(menu) = self.menu() else {
            return vec![];
        };
        menu.chooser(self, english)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::live::Live;

    #[test]
    fn image_shortcuts_keep_the_ocr_option_when_model_cannot_receive_pixels() {
        use crate::operations::{Definition, Reason};
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let editor = Session::open(Live::open(&root, false, 4096).unwrap());
        let mut menu = editor.menu().unwrap();
        let item = menu
            .items
            .iter_mut()
            .find(|item| item.option().is_some() && !item.script)
            .unwrap();
        item.name = "Branches".into();
        item.stock = false;
        item.destination = Some(Some(("Text only".into(), 0)));
        let field = &mut item.parameters[0];
        field.key = "mode".into();
        field.default_source = None;
        field.options = vec!["pixels".into(), "ocr".into()];
        field.default_value = "pixels".into();
        item.definition = Arc::new(Definition::template(
            item.id,
            item.name.clone(),
            1,
            "{% if param.mode == 'ocr' %}{{ocr}}{% else %}{{image}}{% endif %}".into(),
            item.parameters.clone(),
            true,
        ));
        let menu = Rc::new(menu);
        let lease = 903;
        ACTIVE_MENU.replace((lease, Some(menu)));
        for surface in [Surface::Image { ocr: true }, Surface::Capture] {
            let projection = Projection {
                lease,
                surface,
                suggestion: None,
            };
            let button = projection
                .buttons(true)
                .into_iter()
                .find(|b| b.title == "Branches")
                .unwrap();
            assert_eq!(button.choices[0].unavailable, Some(Reason::ImageLimit));
            assert_eq!(button.choices[1].unavailable, None);
        }
        for destination in [None, Some(None)] {
            ACTIVE_MENU.with_borrow_mut(|(_, menu)| {
                let menu = Rc::get_mut(menu.as_mut().unwrap()).unwrap();
                menu.items
                    .iter_mut()
                    .find(|item| item.name == "Branches")
                    .unwrap()
                    .destination = destination;
            });
            let projection = Projection {
                lease,
                surface: Surface::Image { ocr: true },
                suggestion: None,
            };
            let button = projection
                .buttons(true)
                .into_iter()
                .find(|b| b.title == "Branches")
                .unwrap();
            assert!(
                button
                    .choices
                    .iter()
                    .all(|option| option.unavailable == Some(Reason::Model))
            );
        }
        ACTIVE_MENU.replace((lease + 1, None));
        drop(editor);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn visible_entries_resolve_only_the_exact_raw_option_and_expire_with_the_lease() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let editor = Session::open(Live::open(&root, false, 4096).unwrap());
        let lease = 1;
        ACTIVE_MENU.replace((lease, Some(Rc::new(editor.menu().unwrap()))));
        let text = Projection {
            lease,
            surface: Surface::Text,
            suggestion: None,
        };
        let buttons = text.buttons(true);
        assert_eq!(buttons[0].title, "Translate");
        assert_eq!(buttons[0].parameter, "Target language");
        assert_eq!(buttons[0].choices[2].label, "Japanese");
        let menu = text.menu().unwrap();
        let (script, pick) = text.selected("0:2").unwrap();
        assert!(!script);
        assert_eq!(pick.overrides.unwrap()["language"], "日语");
        assert!(text.selected("0").is_none());
        assert!(text.selected("0:3").is_none());
        assert!(text.selected("1:1").is_none());
        let tip = Projection {
            surface: Surface::Tips,
            ..text
        };
        assert_eq!(tip.chooser(true).len(), 2);
        assert_eq!(
            menu.template(tip, &tip.chooser(true)[0].0).unwrap(),
            pick.id
        );
        assert!(menu.template(tip, "another revision").is_none());
        let picture = Projection {
            surface: Surface::Image { ocr: false },
            ..text
        };
        assert!(picture.buttons(false).iter().all(|item| !item.script));
        assert!(
            !picture
                .buttons(false)
                .iter()
                .any(|item| item.title == "整理截图文字")
        );
        let capture = Projection::capture();
        let entries = capture.buttons(true);
        assert_eq!(capture.pinned(), 1);
        assert_eq!(
            entries.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
            [
                "Translate",
                "Explain Error",
                "Ask About Image",
                "Organize Screenshot Text"
            ]
        );
        assert!(capture.capture_template(0, None).is_none());
        assert!(capture.capture_template(0, Some(3)).is_none());
        assert!(capture.capture_template(1, Some(0)).is_none());
        let selected = capture.capture_template(0, Some(2)).unwrap();
        assert_eq!(selected.id, pick.id);
        assert_eq!(selected.overrides.unwrap()["language"], "日语");
        assert!(
            capture
                .capture_template(1, None)
                .unwrap()
                .overrides
                .is_none()
        );
        assert!(picture.capture_template(1, None).is_none());
        let json = Projection {
            suggestion: Some(Uuid::from_u128(0x00000000_0000_4000_8000_000000000103)),
            ..text
        };
        let suggested = json.buttons(true);
        assert_eq!(suggested[0].title, "Format JSON");
        assert_eq!(suggested[1].title, "Minify JSON");
        assert_eq!(json.selected("0").unwrap().1.id, json.suggestion.unwrap());
        ACTIVE_MENU.replace((lease + 1, None));
        assert!(text.shortcuts(true).is_empty());
        assert!(tip.chooser(true).is_empty());
        assert!(capture.capture_template(0, Some(2)).is_none());
        drop(editor);
        std::fs::remove_dir_all(root).unwrap();
    }
}
