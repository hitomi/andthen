use gpui::{App, Global};
use std::{fs, io, path::PathBuf};

#[derive(Clone, PartialEq)]
pub struct Language(pub Option<String>);

impl Global for Language {}

fn preference_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("AndThen Next").join("language"))
}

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

    pub fn init(cx: &mut App) {
        let saved = preference_file()
            .and_then(|path| fs::read_to_string(path).ok())
            .filter(|code| rust_i18n::available_locales!().contains(&code.as_str().into()));
        Self(saved).apply(cx);
    }

    fn apply(self, cx: &mut App) {
        let locale = self.0.clone().unwrap_or_else(system_locale);
        rust_i18n::set_locale(&locale);
        cx.set_global(self);
        cx.refresh_windows();
    }

    pub fn select(self, cx: &mut App) {
        if let Err(err) = self.save() {
            eprintln!("Could not save language preference: {err}");
        }
        self.apply(cx);
    }

    fn save(&self) -> io::Result<()> {
        let path =
            preference_file().ok_or_else(|| io::Error::other("No configuration directory"))?;
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, self.0.as_deref().unwrap_or_default())
    }
}
