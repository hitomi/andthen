//! GPUI edits the active workspace book directly. The native credential
//! adapter receives only scoped writes and journal compensation requests.
mod editor;
pub(crate) mod vault;
mod view;
use crate::library::style;
use andthen_application::ai::service::{
    Book, Failure, endpoint,
    profile::{Change, Edit, ModelRow as Model, Profile, ProviderRow as Service, capability},
};
use editor::Draft;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{self, Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    switch::Switch,
};
use gpui_kit_assets::IconName;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

const OLLAMA: &str = "http://127.0.0.1:11434/v1";
const OPENROUTER: &str = "https://openrouter.ai/api/v1";

fn token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed).to_string()
}

trait Capability {
    fn capability(&self) -> String;
}
impl Capability for Model {
    fn capability(&self) -> String {
        capability(self.max_images as i64, crate::english())
    }
}
fn error(failure: Failure) -> String {
    match failure {
        Failure::Address => label(
            "请使用 HTTPS 或本地回环地址，地址中不得包含密钥、查询参数或片段。",
            "Use HTTPS or a loopback URL without credentials, query parameters, or fragments.",
        ),
        Failure::Name => label("请输入未使用的服务名称。", "Enter an unused provider name."),
        Failure::Models => label(
            "请填写不同的模型名称和有效的上下文长度。",
            "Use unique model IDs and valid context limits.",
        ),
        Failure::Language => label("请填写目标语言。", "Enter a target language."),
        Failure::Key => label(
            "密钥中不能包含换行。",
            "Remove line breaks from the API key.",
        ),
        Failure::Platform => label(
            "无法访问系统凭据，请检查授权后重试。",
            "Could not access system credentials. Check permissions and try again.",
        ),
        Failure::Recovery => label(
            "未能保存设置或还原系统凭据，请重新设置此服务的密钥。",
            "Settings and credentials could not be restored. Re-enter the key for this provider.",
        ),
        Failure::Storage(_) => label(
            "未能保存设置，请检查资料库后重试。",
            "Could not save settings. Check the library and try again.",
        ),
        Failure::Stale => label(
            "设置有变，请核对服务和输入后重试。",
            "Settings changed. Review the provider and try again.",
        ),
    }
    .to_owned()
}
enum Pending {
    SaveDraft,
    UpdateLanguage,
    Refresh,
}

enum Confirmation {
    Delete(Service),
    Discard,
}
pub(crate) struct Services {
    data: Profile,
    language: Entity<InputState>,
    focus: FocusHandle,
    draft: Option<Draft>,
    confirmation: Option<Confirmation>,
    pending: Option<Pending>,
    recovering: bool,
    message: String,
    issue: String,
    scroll: ScrollHandle,
}

impl Services {
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut data = Profile::default();
        let mut issue = String::new();
        if let Some(book) = Book::desktop() {
            match book.profile() {
                Ok(profile) => data = profile,
                Err(failure) => issue = error(failure),
            }
            if issue.is_empty() && book.recovery_failed() && book.interruptions().is_empty() {
                issue = label(
                    "未能完全标记上次中断的调用，请检查资料库是否可写。",
                    "Some interrupted calls were not marked. Check whether the library is writable.",
                ).to_owned();
            }
        } else if andthen_application::workspace::DesktopWorkspace::application().is_some() {
            issue = label(
                "无法读取 AI 设置。请核对资料库。",
                "Could not read AI settings. Check the library.",
            )
            .to_owned();
        }
        let language = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(label("例如 简体中文", "e.g. English"))
                .default_value(data.language.clone())
        });
        cx.subscribe_in(
            &language,
            w,
            |s, _, event: &InputEvent, w, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if s.draft.is_none() => s.set_language(w, cx),
                _ => {}
            },
        )
        .detach();
        Self {
            data,
            language,
            focus: cx.focus_handle(),
            draft: None,
            confirmation: None,
            pending: None,
            recovering: false,
            message: String::new(),
            issue,
            scroll: ScrollHandle::new(),
        }
    }

    fn receive(
        &mut self,
        next: Profile,
        result: Result<Pending, Failure>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut reset_language = next.language != self.data.language
            && (self.data.language.is_empty()
                || self.language.read(cx).value().as_str() == self.data.language);

        match result {
            Ok(effect) => {
                self.issue.clear();
                match effect {
                    Pending::SaveDraft => {
                        self.draft = None;
                        w.focus(&self.focus, cx);
                    }
                    Pending::UpdateLanguage => reset_language = true,
                    Pending::Refresh => {}
                }
            }
            Err(failure) => self.message = error(failure),
        }
        if reset_language {
            self.language
                .update(cx, |f, cx| f.set_value(next.language.clone(), w, cx));
        }
        self.data = next;
        cx.notify();
    }

    pub(crate) fn focused_input(&self, w: &Window, cx: &App) -> Option<Entity<InputState>> {
        if self.confirmation.is_some() || self.pending.is_some() {
            return None;
        }
        match &self.draft {
            Some(d) => d.focused_input(w, cx),
            None => self
                .language
                .focus_handle(cx)
                .is_focused(w)
                .then(|| self.language.clone()),
        }
    }
    pub(crate) fn document(&self) -> String {
        self.draft
            .as_ref()
            .map_or_else(|| "language".to_owned(), |d| d.token.clone())
    }
    pub(crate) fn blocks_navigation(&self) -> bool {
        self.confirmation.is_some() || self.draft.is_some() || self.pending.is_some()
    }
    pub(crate) fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        self.message.clear();
        if self.confirmation.take().is_none() {
            if self.draft.as_ref().is_some_and(|d| d.dirty(cx)) {
                self.confirmation = Some(Confirmation::Discard);
            } else {
                self.draft = None
            }
        }
        cx.notify();
    }

    fn confirm(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        match self.confirmation.take() {
            Some(Confirmation::Delete(old)) => self.submit(Change::Delete(old), w, cx),
            Some(Confirmation::Discard) => {
                self.draft = None;
                self.message.clear();
            }
            None => {}
        }
        cx.notify()
    }

    fn submit(&mut self, change: Change, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.confirmation.is_some() {
            return;
        }
        self.message.clear();
        if let Some(book) = Book::desktop() {
            // Keychain can re-enter the foreground loop. Do not borrow the
            // entity or App across commit. An old window must not write to a
            // different workspace after a library switch.
            self.pending = Some(match change {
                Change::Save(_) => Pending::SaveDraft,
                Change::Language(_) => Pending::UpdateLanguage,
                Change::Delete(_) | Change::Default(_) => Pending::Refresh,
            });
            let commit = andthen_application::workspace::DesktopWorkspace::library()
                .map(|l| l.begin_transfer());
            cx.spawn_in(w, async move |this, cx| {
                let _commit = commit;
                if this.upgrade().is_none() {
                    return;
                }
                let live = || Book::desktop().is_some_and(|active| Rc::ptr_eq(&active, &book));
                let result = if live() {
                    book.commit(change)
                } else {
                    Err(Failure::Stale)
                };
                if result.is_ok() && live() {
                    crate::library::routes::services_changed();
                }
                let _ = cx.update(|w, cx| {
                    this.update(cx, |view, cx| {
                        let Some(effect) = view.pending.take() else {
                            return;
                        };
                        let profile = if live() {
                            book.profile()
                        } else {
                            Err(Failure::Stale)
                        };
                        match profile {
                            Ok(next) => view.receive(next, result.map(|()| effect), w, cx),
                            Err(f) => {
                                view.message = error(result.err().unwrap_or(f));
                                cx.notify();
                            }
                        }
                    })
                });
            })
            .detach();
        } else {
            self.message = error(Failure::Stale);
        }
        cx.notify();
    }

    fn set_language(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let f = self.language.read(cx);
        if f.is_composing() {
            return;
        }
        let text = f.value();
        let value = text.trim();
        if !value.is_empty() && value != self.data.language {
            self.submit(Change::Language(value.to_string()), w, cx)
        }
    }

    fn edit(&mut self, service: Service, w: &mut Window, cx: &mut Context<Self>) {
        if self.blocks_navigation() {
            return;
        }
        let endpoint = if service.id.is_empty() {
            String::new()
        } else {
            endpoint(&service.address).unwrap_or_default()
        };
        self.message.clear();
        self.draft = Some(Draft::new(service, endpoint, w, cx));
        cx.notify();
    }

    fn create(&mut self, preset: &str, address: &str, w: &mut Window, cx: &mut Context<Self>) {
        let mut name = preset.to_owned();
        let mut i = 2;
        while !preset.is_empty() && self.data.services.iter().any(|s| s.name == name) {
            name = format!("{preset} {i}");
            i += 1;
        }
        self.edit(
            Service {
                id: String::new(),
                name,
                address: address.to_owned(),
                models: vec![Model::default()],
            },
            w,
            cx,
        );
    }

    fn save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some()
            || self.confirmation.is_some()
            || self
                .focused_input(w, cx)
                .is_some_and(|input| input.read(cx).is_composing())
        {
            return;
        }
        let Some(d) = &self.draft else { return };
        match d.submission(w, cx) {
            Ok(edit) => self.submit(Change::Save(edit), w, cx),
            Err(msg) => {
                self.message = msg;
                cx.notify()
            }
        }
    }

    fn escape(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .focused_input(w, cx)
            .is_some_and(|input| input.read(cx).is_composing())
        {
            return;
        }
        if self.blocks_navigation() {
            self.request_close(cx);
            cx.stop_propagation();
        } else {
            cx.propagate();
        }
    }
}
