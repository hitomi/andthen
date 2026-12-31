use crate::preferences::Preferences;
use gpui::{App, Global};

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Language(pub Option<String>);

pub struct LocaleChanged;
impl Global for LocaleChanged {}

fn system_locale() -> String {
    let available = rust_i18n::available_locales!();
    for preferred in sys_locale::get_locales() {
        let language = preferred.split('-').next();
        if let Some(locale) = available
            .iter()
            .find(|l| l.eq_ignore_ascii_case(&preferred))
            .or_else(|| available.iter().find(|l| l.split('-').next() == language))
        {
            return locale.to_string();
        }
    }
    "en".into()
}

impl Language {
    pub fn options() -> impl Iterator<Item = Self> {
        std::iter::once(Self(None)).chain(
            rust_i18n::available_locales!()
                .into_iter()
                .map(|l| Self(Some(l.into_owned()))),
        )
    }

    pub fn name(&self) -> String {
        match &self.0 {
            None => rust_i18n::t!("settings.system").into_owned(),
            Some(code) => rust_i18n::t!("language_name", locale = code.as_str()).into_owned(),
        }
    }

    pub fn apply(&mut self, cx: &mut App) {
        if self
            .0
            .as_ref()
            .is_some_and(|code| !rust_i18n::available_locales!().contains(&code.as_str().into()))
        {
            self.0 = None;
        }
        rust_i18n::set_locale(&self.0.clone().unwrap_or_else(system_locale));
        cx.set_global(LocaleChanged);
    }

    pub fn select(mut self, cx: &mut App) {
        self.apply(cx);
        Preferences::update(cx, |prefs| prefs.language = self);
        cx.refresh_windows();
    }
}
