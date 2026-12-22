//! The library is a GPUI tree, including both sides of the split and the
//! title bar. Catalog cards come directly from the Rust application page.
//! In particular, a row number is never used to identify a record on disk.
mod actions;
pub(crate) use actions::edit;
pub(crate) mod batch;
mod paste;
pub(crate) mod style;
pub(crate) use paste::Editor;
mod browser;
pub(crate) mod chat;
mod filters;
mod inspector;
pub(crate) mod management;
pub(crate) mod notes;
mod player;
mod preview;
mod probe;
mod processing;
pub(crate) mod projection;
pub(crate) mod routes;
pub(crate) mod runtime;
pub(crate) use probe::cancel as cancel_probe;
mod storage;
mod strip;
pub(crate) mod text;

use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement,
    spinner::Spinner,
    text::TextViewState,
};
use gpui_kit_assets::IconName;
use std::{collections::HashMap, sync::Arc};

pub(crate) fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

/// Note creation from chat or a script is completed on the same GPUI
/// window. An existing library refreshes independently of native observers.
pub(crate) fn note_result(status: i32, w: &mut Window, cx: &mut App) {
    use gpui_component::{WindowExt, notification::Notification};
    let notice = if status == 0 {
        refresh(cx);
        Notification::success(label("已保存为笔记。", "Saved as a note."))
    } else {
        Notification::error(label(
            "无法保存笔记，请检查资料库。",
            "Could not save the note. Check your library.",
        ))
    };
    w.push_notification(notice, cx);
}

pub(crate) fn refresh(cx: &mut App) {
    use andthen_application::workspace::DesktopWorkspace;
    if crate::shell::library_window().is_none() {
        return;
    }
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let Some(store) = app.store() else { return };
    let library = app.library.clone();
    cx.spawn(async move |cx| {
        // Don't interrupt an in-flight page navigation or filter edit.
        while library.page_status().0 {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            if crate::shell::library_window().is_none()
                || !DesktopWorkspace::library().is_some_and(|l| std::rc::Rc::ptr_eq(&library, &l))
            {
                return;
            }
        }
        if !library.refresh_committed(store).await {
            return;
        }
        cx.update(|cx| {
            if !DesktopWorkspace::library().is_some_and(|l| std::rc::Rc::ptr_eq(&library, &l)) {
                return;
            }
            crate::shell::with_library(cx, |view, w, cx| {
                if view.data.section != library.section() {
                    return;
                }
                (view.data.loading, view.data.more, view.data.newer) = library.page_status();
                view.data.refresh_rows(&library);
                let rows = view.data.rows.take();
                view.install_rows(rows, cx);
                w.refresh();
            });
        });
    })
    .detach();
}

fn send(op: &str, id: &str, value: &str) {
    if matches!(op, "chat" | "chat.new") {
        crate::conversation::new_draft();
        return;
    }
    if op == "delete" && crate::conversation::discard(id) {
        return;
    }
    andthen_application::dispatch(
        &crate::platform::System,
        andthen_application::Surface::Library,
        op,
        id,
        value,
    );
}

fn edit_note(id: &str, version: i64, base: SharedString, text: SharedString) {
    // Register the committed edit before the window can close. The
    // application sends redraws and copy receipts back on the main queue.
    if let Some(library) = andthen_application::workspace::DesktopWorkspace::library() {
        library.edit_note(id, version, base.into(), text.into());
    }
}

#[derive(Default)]
struct Row {
    id: String,
    kind: String,
    title: String,
    subtitle: String,
    day: String,
    time: String,
    version: i64,
    favorite: bool,
    picture: bool,
    files: bool,
    video: bool,
    offline: bool,
    thumbnail: Option<Arc<Vec<u8>>>,
}

struct Detail {
    version: i64,
    id: String,
    text: SharedString,
    ocr: SharedString,
    tags: SharedString,
    comment: SharedString,
    issue: SharedString,
    qr: bool,
}

/// One buffer per editor. A host refresh can belong to another window, or
/// acknowledge an earlier keystroke. Only advance the base when we actually
/// replace the field or send the user's next committed edit.
#[derive(Default)]
pub(crate) struct NoteBuffer {
    previous: SharedString,
    version: i64,
}

impl NoteBuffer {
    pub(crate) fn loaded(&mut self, value: SharedString) {
        self.previous = value;
    }

    fn submit(&mut self, id: &str, value: SharedString) {
        if self.previous != value {
            let base = std::mem::replace(&mut self.previous, value.clone());
            edit_note(id, self.version, base, value);
        }
    }

    pub(crate) fn change(&mut self, value: SharedString) -> Option<String> {
        if self.previous == value {
            return None;
        }
        let payload = Self::edit(&self.previous, &value)?;
        self.previous = value;
        Some(payload)
    }

    fn edit(base: &str, text: &str) -> Option<String> {
        #[derive(serde::Serialize)]
        struct Change<'a> {
            base: &'a str,
            text: &'a str,
        }
        serde_json::to_string(&Change { base, text }).ok()
    }
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub section: String,
    trial: bool,
    history_paused: bool,
    paste_denied: bool,
    pub(crate) detected_code: String,
    query: String,
    focus: String,
    pub(crate) error: String,
    chosen: Vec<String>,
    compact: bool,
    restricted: bool,
    loading: bool,
    newer: bool,
    more: bool,
    pub(crate) recording_warning: bool,
    rows: Option<Vec<Row>>,
    detail: Option<Detail>,
    orphan: String,
    filters: filters::FiltersSnapshot,
    inspector: inspector::InspectorSnapshot,
    chat: chat::ChatSnapshot,
    preview: preview::PreviewSnapshot,
    pub(crate) player: player::PlayerSnapshot,
    actions: actions::ActionsSnapshot,
    storage: storage::StorageSnapshot,
    strip: strip::StripSnapshot,
    input: Option<andthen_application::pages::delivery::ActiveSource>,
    hits: Vec<andthen_application::pages::delivery::ActiveSource>,
    match_status: Option<(bool, bool)>,
    navigation_matches: Vec<andthen_application::pages::Hit>,
    searchable: bool,
    sheet: batch::Snapshot,
}

impl Snapshot {
    pub(crate) fn set_selection(&mut self, selection: andthen_core::browse::navigation::Selection) {
        self.focus = selection
            .focus
            .map(|id| id.to_string().to_ascii_uppercase())
            .unwrap_or_default();
        self.chosen = selection
            .chosen
            .into_iter()
            .map(|id| id.to_string().to_ascii_uppercase())
            .collect();
    }
    pub(crate) fn attach_storage(&mut self, view: Arc<andthen_application::management::View>) {
        self.storage.0 = view;
    }
    pub(crate) fn attach_editor(&mut self, editor: Option<&andthen_application::editor::Session>) {
        if let Some(editor) = editor {
            self.actions = editor.view().into();
        }
    }
}

fn tool(id: &'static str, icon: IconName, title: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .with_size(px(22.))
        .w(px(29.))
        .h(px(29.))
        .rounded(px(14.))
        .icon(Icon::new(icon).with_size(px(16.)))
        .accessibility_label(title)
        .tooltip(title)
}

fn command(op: &'static str, icon: IconName, title: &'static str, id: &str) -> Button {
    let id = id.to_owned();
    tool(op, icon, title).on_click(move |_, _, _| send(op, &id, ""))
}

pub(crate) fn tools_menu(
    mut menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    menu = menu.item(
        PopupMenuItem::new(label("导入并保存文本…", "Import and save text…"))
            .icon(IconName::FileText)
            .on_click(|_, _, cx| processing::import_text(None, cx)),
    );
    for (name, op, icon) in [
        (
            label("导入图片…", "Import images…"),
            "import",
            IconName::ImagePlus,
        ),
        (label("新建笔记", "New note"), "note", IconName::NotebookPen),
        (
            label("新建对话", "New chat"),
            "chat",
            IconName::MessageSquarePlus,
        ),
        #[cfg(target_os = "macos")]
        (
            label("管理贴窗", "Manage pins"),
            "managePins",
            IconName::Pin,
        ),
    ] {
        menu = menu.item(menu_item(name, op, "", "").icon(icon));
    }
    #[cfg(windows)]
    {
        menu = menu.separator();
        for (op, name, icon) in crate::shell::windows_tools() {
            menu = menu.item(
                PopupMenuItem::new(name)
                    .icon(icon)
                    .on_click(move |_, _, _| {
                        andthen_application::dispatch(
                            &crate::platform::System,
                            andthen_application::Surface::Shell,
                            op,
                            "",
                            "",
                        );
                    }),
            );
        }
    }
    menu.separator().submenu_with_icon(
        Some(Icon::new(IconName::Trash)),
        label("清空一类历史", "Clear history by type"),
        window,
        cx,
        |mut menu, _, _| {
            for (kind, title) in [
                ("capture", label("图片（仅截图）…", "Screenshots only…")),
                ("clipboard", label("剪贴板…", "Clipboard…")),
                ("note", label("笔记…", "Notes…")),
                ("recording", label("录屏…", "Recordings…")),
                ("conversation", label("AI 对话…", "AI chats…")),
            ] {
                menu = menu.item(menu_item(title, "requestClear", "", kind));
            }
            menu
        },
    )
}

fn menu_item(
    title: &'static str,
    op: &'static str,
    id: &str,
    value: &'static str,
) -> PopupMenuItem {
    let id = id.to_owned();
    PopupMenuItem::new(title).on_click(move |_, _, _| send(op, &id, value))
}

fn preview_image(bytes: Vec<u8>) -> Arc<Image> {
    let format = if bytes.starts_with(&[0xff, 0xd8]) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    };
    Arc::new(Image::from_bytes(format, bytes))
}

mod page;
pub(crate) use page::calendar_day;
pub(crate) use player::PlayerSnapshot;

pub(crate) fn video_update(mut next: PlayerSnapshot, cx: &mut App) {
    crate::shell::with_library(cx, |view, w, cx| {
        next.attach(&view.data.section);
        if next.visible && view.data.player.visible {
            view.player
                .update(cx, |player, cx| player.apply(next, w, cx));
        }
    });
}

struct Thumbnail {
    version: i64,
    image: Arc<Image>,
}

pub(crate) struct Library {
    data: Snapshot,
    pub inset: f32,
    rows: Vec<Row>,
    images: HashMap<String, Thumbnail>,
    filters: Entity<filters::Filters>,
    inspector: Entity<inspector::Inspector>,
    chat: Entity<chat::Chat>,
    chat_load: Option<Task<()>>,
    preview: Entity<preview::Preview>,
    player: Entity<player::Player>,
    actions: Entity<actions::Actions>,
    processing: Option<Entity<crate::operations::Panel>>,
    sheet: Entity<batch::Sheet>,
    search: Entity<InputState>,
    note: Entity<TextareaState>,
    note_buffer: NoteBuffer,
    reading: Entity<TextareaState>,
    note_preview: Option<Entity<TextViewState>>,
    browsing: FocusHandle,
    scroll: ScrollHandle,
    list_hidden: bool,
    narrow_list: bool,
    reveal: bool,
    columns: usize,
    preferred_column: Option<usize>,
    target: Option<(paste::Target, u64)>,
}

impl Library {
    pub fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(w, cx).placeholder(label("搜索资料库", "Search library")));
        let reading = cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true).rows(12));
        let note = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(12)
                .soft_wrap(true)
                .placeholder(label("开始书写…", "Start writing…"))
        });
        crate::lifecycle::watch_library_input(&search, InputState::is_composing, cx);
        cx.subscribe_in(&search, w, |this, input, event: &InputEvent, _, cx| {
            let field = input.read(cx);
            if matches!(event, InputEvent::Change) && !field.is_composing() {
                send("search", &this.data.section, &field.value());
            }
        })
        .detach();
        crate::lifecycle::watch_library_input(&note, TextareaState::is_composing, cx);
        cx.subscribe_in(&note, w, |this, input, event: &InputEvent, _, cx| {
            let field = input.read(cx);
            if matches!(event, InputEvent::Change)
                && !field.is_composing()
                && this.data.section == "notes"
                && let Some(detail) = &this.data.detail
                && detail.id == this.data.focus
            {
                this.note_buffer.submit(&detail.id, field.value());
            }
        })
        .detach();
        let filters = cx.new(|cx| filters::Filters::new(w, cx));
        cx.subscribe_in(&filters, w, |this, _, _: &filters::Closed, w, cx| {
            this.data.filters.visible = false;
            w.focus(&this.browsing, cx);
            cx.notify();
        })
        .detach();
        let browsing = cx.focus_handle();
        w.focus(&browsing, cx);
        cx.on_release(|this, cx| {
            for (_, thumb) in this.images.drain() {
                thumb.image.release_asset(cx);
            }
        })
        .detach();
        Self {
            data: Snapshot::default(),
            inset: 198.,
            rows: Vec::new(),
            images: HashMap::new(),
            filters,
            inspector: cx.new(|cx| inspector::Inspector::new(w, cx)),
            chat: cx.new(|cx| chat::Chat::new(w, cx)),
            chat_load: None,
            preview: cx.new(|cx| preview::Preview::new(w, cx)),
            player: cx.new(|cx| player::Player::new(w, cx)),
            actions: cx.new(|cx| actions::Actions::new(w, cx)),
            processing: None,
            sheet: cx.new(|cx| batch::Sheet::new(w, cx)),
            search,
            note,
            note_buffer: NoteBuffer::default(),
            reading,
            browsing,
            scroll: ScrollHandle::new(),
            list_hidden: false,
            narrow_list: false,
            reveal: false,
            note_preview: None,
            columns: 1,
            preferred_column: None,
            target: None,
        }
    }

    pub(crate) fn storage_changed(
        &mut self,
        view: Arc<andthen_application::management::View>,
        w: &mut Window,
    ) {
        if self.data.section == "storage" {
            self.data.storage.0 = view;
            w.refresh();
        }
    }
    fn install_rows(&mut self, rows: Option<Vec<Row>>, cx: &mut App) {
        if let Some(mut rows) = rows {
            let mut images = HashMap::new();
            for row in &mut rows {
                let bytes = row.thumbnail.take();
                if bytes.is_some()
                    && self
                        .images
                        .get(&row.id)
                        .is_some_and(|t| t.version == row.version)
                    && let Some(thumb) = self.images.remove(&row.id)
                {
                    images.insert(row.id.clone(), thumb);
                } else if let Some(bytes) = bytes {
                    // GPUI caches by encoded bytes, including across windows.
                    let image = preview_image(Arc::unwrap_or_clone(bytes));
                    image.claim_asset(cx);
                    images.insert(
                        row.id.clone(),
                        Thumbnail {
                            version: row.version,
                            image,
                        },
                    );
                }
            }
            for (_, thumb) in std::mem::replace(&mut self.images, images) {
                thumb.image.release_asset(cx);
            }
            self.rows = rows;
        }
    }
    pub(crate) fn apply_conversation(
        &mut self,
        id: &str,
        frame: impl FnOnce() -> chat::ChatSnapshot,
        w: &mut Window,
        cx: &mut App,
    ) {
        if self.data.section == "conversations" && self.data.focus == id {
            if let Some(library) = andthen_application::workspace::DesktopWorkspace::library() {
                self.data.refresh_rows(&library);
                let rows = self.data.rows.take();
                self.install_rows(rows, cx);
            }
            self.chat.update(cx, |view, cx| view.apply(frame(), w, cx));
        }
    }

    pub fn apply(&mut self, mut next: Snapshot, w: &mut Window, cx: &mut Context<Self>) {
        let changed = next.section != self.data.section;
        let switched = changed || next.focus != self.data.focus;
        if switched && self.data.section == "conversations" {
            crate::conversation::leave(&self.data.focus);
        }
        if changed {
            self.list_hidden = false;
            self.scroll = ScrollHandle::new();
            self.preferred_column = None;
            w.focus(&self.browsing, cx);
        }
        if switched {
            self.narrow_list = false;
            self.reveal = true;
            self.note_preview = None;
        }
        if changed || (next.query != self.data.query && !self.search.focus_handle(cx).is_focused(w))
        {
            self.search
                .update(cx, |field, cx| field.set_value(next.query.clone(), w, cx));
        }
        if !changed
            && let Some(rows) = next.rows.as_ref()
            && let Some(first) = rows.first()
            && !self.rows.iter().any(|old| old.id == first.id)
        {
            self.scroll = ScrollHandle::new();
            self.preferred_column = None;
        }
        self.install_rows(next.rows.take(), cx);
        // Unrelated status, thumbnail and AI updates share the same text.
        // Avoid asking the editor to materialize its rope on those frames.
        let update_text = switched
            || next.detail.as_ref().is_some_and(|item| {
                self.data
                    .detail
                    .as_ref()
                    .is_none_or(|old| old.id != item.id || old.text != item.text)
            });
        if self.note_preview.is_some() && update_text {
            self.note_preview = next
                .detail
                .as_ref()
                .map(|detail| chat::reply_state(&detail.text, cx));
        }
        if next.section == "clipboard"
            && let Some(item) = &next.detail
            && update_text
        {
            self.reading
                .update(cx, |field, cx| field.set_value(item.text.clone(), w, cx));
        } else if changed && self.data.section == "clipboard" {
            self.reading
                .update(cx, |field, cx| field.set_value("", w, cx));
        }
        if next.section == "notes"
            && let Some(item) = &next.detail
            && (update_text || item.version != self.note_buffer.version)
        {
            let field = self.note.read(cx);
            let opened = switched
                || self
                    .data
                    .detail
                    .as_ref()
                    .is_none_or(|old| old.id != item.id);
            // Sync external edits even when focused, but never replace an
            // in-flight edit or a marked IME range with a delayed snapshot.
            let clean = || {
                let current = field.value();
                item.text != current
                    && self
                        .data
                        .detail
                        .as_ref()
                        .is_some_and(|old| old.text == current)
            };
            if opened || (!field.is_composing() && clean()) {
                let value = item.text.clone();
                self.note_buffer.version = item.version;
                self.note_buffer.loaded(value.clone());
                self.note
                    .update(cx, |field, cx| field.set_value(value, w, cx));
                if opened && item.text.is_empty() {
                    w.focus(&self.note.focus_handle(cx), cx);
                }
            } else if !field.is_composing() && self.note_buffer.previous == item.text {
                // Acknowledging our own save advances the version without
                // replacing the editor. A marked IME run keeps its old base.
                self.note_buffer.version = item.version;
            }
        }
        if self.data.section == "notes"
            && self.data.detail.is_some()
            && (changed || next.detail.is_none())
        {
            // The editor must not retain the previous note after deselection.
            self.note_buffer.version = 0;
            self.note_buffer.loaded(SharedString::default());
            self.note.update(cx, |field, cx| field.set_value("", w, cx));
        }
        if self.data.preview.visible && !next.preview.visible {
            w.focus(&self.browsing, cx);
        }
        let seed = std::mem::take(&mut next.filters.seed);
        next.filters.visible = self
            .filters
            .update(cx, |view, cx| view.sync(&next.section, seed, w, cx));
        if self.data.filters.visible && !next.filters.visible {
            w.focus(&self.browsing, cx);
        }
        let visible = next.inspector.visible;
        if self.data.inspector.visible && !visible {
            w.focus(&self.browsing, cx);
        }
        self.inspector.update(cx, |view, cx| {
            view.apply(std::mem::take(&mut next.inspector), w, cx)
        });
        next.inspector.visible = visible;
        next.player.attach(&next.section);
        let playing = next.player.visible;
        self.player.update(cx, |view, cx| {
            view.apply(std::mem::take(&mut next.player), w, cx)
        });
        next.player.visible = playing;
        let visible = next.preview.visible;
        self.preview.update(cx, |view, cx| {
            view.apply(std::mem::take(&mut next.preview), w, cx)
        });
        next.preview.visible = visible;
        if switched {
            self.chat_load.take();
        }
        if next.section == "conversations" && !next.focus.is_empty() {
            if let Some(frame) = crate::conversation::library_frame(&next.focus) {
                self.chat_load.take();
                next.chat = frame;
            } else if self.chat_load.is_none()
                && let Ok(uuid) = next.focus.parse()
                && let Some(read) =
                    andthen_application::ai::directory::ArchiveRead::start(uuid, crate::english())
            {
                let id = next.focus.clone();
                self.chat_load = Some(cx.spawn_in(w, async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { read.load() })
                        .await;
                    let _ = cx.update(|w, cx| {
                        this.update(cx, |this, cx| {
                            this.chat_load.take();
                            if this.data.section != "conversations"
                                || this.data.focus != id
                                || !andthen_application::workspace::DesktopWorkspace::library()
                                    .and_then(|l| l.frame())
                                    .is_some_and(|f| f.contains(&uuid))
                            {
                                return;
                            }
                            let frame = crate::conversation::loaded(&id, result);
                            this.chat.update(cx, |view, cx| view.apply(frame, w, cx));
                            cx.notify();
                        })
                    });
                }));
            }
        }
        self.chat.update(cx, |view, cx| {
            view.apply(std::mem::take(&mut next.chat), w, cx)
        });
        self.actions.update(cx, |view, cx| {
            view.apply(std::mem::take(&mut next.actions), w, cx)
        });
        let sheet_id = next.sheet.id.clone();
        if !self.data.sheet.id.is_empty() && sheet_id.is_empty() {
            w.focus(&self.browsing, cx);
        }
        self.sheet.update(cx, |view, cx| {
            view.apply(std::mem::take(&mut next.sheet), w, cx)
        });
        next.sheet.id = sheet_id;
        self.data = next;
        if let Some(panel) = &self.processing {
            panel.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn gallery(&self) -> bool {
        matches!(
            self.data.section.as_str(),
            "library" | "favorites" | "images"
        )
    }

    fn titlebar(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let section = self.data.section.as_str();
        let title = crate::shell::section_title(section);
        let width = f32::from(w.viewport_size().width) - self.inset;
        let stacked = self.data.trial && width < 590.;
        let drag = crate::chrome::drag_area("library-drag", w, cx);
        let mut bar = div()
            .relative()
            .flex()
            .w_full()
            .h(px(49.))
            .flex_shrink_0()
            .items_center()
            .gap(px(9.))
            .px(px(16.))
            .child(
                div()
                    .flex_1()
                    .relative()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .when(stacked, |d| d.flex_col().items_start().justify_center())
                    .child(drag)
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(self.data.trial, |d| {
                        d.child(
                            div()
                                .when(!stacked, |d| d.ml(px(9.)))
                                .truncate()
                                .text_size(px(11.))
                                .text_color(cx.theme().muted_foreground)
                                .child(label("临时资料库", "Temporary library")),
                        )
                    }),
            );
        bar = bar.child(self.pending_button(cx));
        #[cfg(feature = "operation-probe")]
        let mut bar = crate::operations::probe::measure(bar, 1, "pending");
        if section == "storage" {
            return bar;
        }
        if section == "followUps" {
            return bar.child(
                tool(
                    "create",
                    IconName::Plus,
                    label("新建后续操作", "New action"),
                )
                .dropdown_menu(|menu, _, _| {
                    menu.item(menu_item(
                        label("AI 模板", "AI template"),
                        "action.newAI",
                        "",
                        "",
                    ))
                    .item(menu_item(
                        label("本地脚本", "Local script"),
                        "action.newScript",
                        "",
                        "",
                    ))
                }),
            );
        }
        if self.gallery() {
            let mut switch = style::capsule(cx).gap(px(2.));
            for (compact, id, icon, tip) in [
                (
                    false,
                    "grid",
                    IconName::LayoutGrid,
                    label("画廊", "Gallery"),
                ),
                (true, "list", IconName::List, label("列表", "List")),
            ] {
                switch = switch.child(
                    tool(id, icon, tip)
                        .when(compact == self.data.compact, |b| {
                            b.bg(cx.theme().primary.opacity(0.12))
                                .text_color(cx.theme().primary)
                        })
                        .on_click(move |_, _, _| {
                            send("compact", "", if compact { "1" } else { "0" })
                        }),
                );
            }
            bar = bar.child(switch)
        } else {
            bar = bar.child(
                style::capsule(cx).child(
                    tool(
                        "list",
                        IconName::PanelLeft,
                        label("显示或隐藏列表", "Toggle list"),
                    )
                    .disabled(self.rows.is_empty())
                    .on_click(cx.listener(|this, _, w, cx| {
                        if f32::from(w.viewport_size().width) - this.inset < 620. {
                            this.narrow_list = !this.narrow_list;
                            this.reveal = this.narrow_list;
                        } else {
                            this.list_hidden = !this.list_hidden;
                        }
                        cx.notify();
                    })),
                ),
            );
        }
        let group = style::capsule(cx).gap(px(2.));
        let group = match section {
            "images" | "library" => group.child(command(
                "import",
                IconName::ImagePlus,
                label("导入图片", "Import images"),
                "",
            )),
            "notes" => group.child(command(
                "note",
                IconName::NotebookPen,
                label("新建笔记", "New note"),
                "",
            )),
            "conversations" => group.child(command(
                "chat",
                IconName::MessageSquarePlus,
                label("新建对话", "New chat"),
                "",
            )),
            "recordings" => group.child(command(
                "record",
                IconName::Video,
                label("录屏", "Record screen"),
                "",
            )),
            _ => group,
        };
        let reserved = if stacked { 342. } else { 318. };
        #[cfg(windows)]
        let reserved = reserved + if section == "recordings" { 68. } else { 34. };
        let search_width = (width - reserved).clamp(110., 190.);
        let focused = self.search.focus_handle(cx).is_focused(w);
        #[cfg(windows)]
        let group = group
            .when(self.data.section == "recordings", |g| {
                g.child(command(
                    "video.pick",
                    IconName::Pin,
                    label("贴视频…", "Pin video…"),
                    "",
                ))
            })
            .child(command(
                "clipboard.read",
                IconName::ClipboardPaste,
                label("从剪贴板添加", "Add from clipboard"),
                "",
            ));
        let group = group.child(
            tool(
                "filters.open",
                IconName::ListFilter,
                label("筛选", "Filter"),
            )
            .on_click(cx.listener(|this, _, w, cx| {
                this.data.filters.visible = this.filters.update(cx, |f, cx| f.open(w, cx));
                cx.notify();
            }))
            .when(self.data.restricted, |b| b.text_color(cx.theme().primary)),
        );
        let group = group.child(
            command(
                "info",
                IconName::PanelRight,
                label("查看详情", "Show details"),
                &self.data.focus,
            )
            .disabled(self.data.detail.is_none()),
        );
        bar.child(group).child(
            style::capsule(cx)
                .px(px(6.))
                .w(px(search_width))
                .h(px(35.))
                .when(focused, |d| d.border_color(cx.theme().primary))
                .child(
                    Input::new(&self.search)
                        .small()
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).small())
                        .aria_label(label("搜索资料库", "Search library")),
                ),
        )
    }
}

impl Render for Library {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::canvas(cx))
            .text_color(theme.foreground)
            .text_size(px(13.))
            .track_focus(&self.browsing)
            .on_action(cx.listener(Self::card_action))
            .on_action(cx.listener(Self::keyboard_menu))
            .on_drop(|paths: &ExternalPaths, _, cx| {
                if let [file] = paths.paths()
                    && file
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
                {
                    processing::import_text(Some(file.clone()), cx);
                    return;
                }
                let files: Vec<_> = paths
                    .paths()
                    .iter()
                    .filter_map(|path| path.to_str())
                    .collect();
                if let Ok(data) = serde_json::to_string(&files) {
                    send("drop", "", &data);
                }
            })
            .capture_key_down(cx.listener(Self::keyboard));
        let width = f32::from(w.viewport_size().width) - self.inset;
        root = root.child(self.titlebar(w, cx));
        root = match self.data.section.as_str() {
            "" => root.child(
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(Spinner::new()),
            ),
            "storage" => root.child(storage::render(&self.data.storage, w, cx)),
            "followUps" => root.child(self.actions.clone()),
            _ => root.child(self.browser(width, w, cx)),
        };
        if self.data.player.visible && self.gallery() {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(49.))
                    .occlude()
                    .child(self.player.clone()),
            );
        }
        if !self.data.error.is_empty() || !self.data.orphan.is_empty() {
            let orphan = self.data.error.is_empty();
            let msg = if orphan {
                label("有一份笔记草稿未保存", "Unsaved note draft")
            } else {
                &self.data.error
            };
            let id = self.data.orphan.clone();
            root = root.child(
                div()
                    .absolute()
                    // Keep pending notices clear of the selection and match controls.
                    .top(px(58.))
                    .left(px(16.))
                    .right(px(16.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .occlude()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .p(px(10.))
                            .max_w(px(540.))
                            .rounded(px(12.))
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .shadow_md()
                            .child(msg.to_owned())
                            .when(orphan, |d| {
                                d.child(
                                    tool(
                                        "copy-draft",
                                        IconName::Copy,
                                        label("复制草稿", "Copy draft"),
                                    )
                                    .on_click(move |_, _, _| send("orphan", &id, "copy")),
                                )
                                .child(command(
                                    "orphan",
                                    IconName::Save,
                                    label("另存为新笔记", "Save as new note"),
                                    &self.data.orphan,
                                ))
                            })
                            .when(!orphan, |d| {
                                d.child(command("dismiss", IconName::X, label("关闭", "Close"), ""))
                            }),
                    ),
            );
        }
        if self.data.filters.visible {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .child(self.filters.clone()),
            );
        }
        if self.data.inspector.visible {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .child(self.inspector.clone()),
            );
        }
        if self.data.preview.visible {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .child(self.preview.clone()),
            );
        }
        if !self.data.sheet.id.is_empty() {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .child(self.sheet.clone()),
            );
        }
        if let Some(panel) = &self.processing {
            root = root.child(div().absolute().inset_0().occlude().child(panel.clone()));
        }
        root
    }
}
