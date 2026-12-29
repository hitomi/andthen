mod components;
mod document;
pub(super) mod floating;
mod gestures;
mod render;
mod surface;
mod text;
mod tools;
mod window;

use document::{Content, Fill, Object, Page, Style};
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use gestures::Interaction;
use gpui::{App, AppContext, Context, Entity, Keystroke, Task, Window};
use gpui_component::history::History;
use image::RgbaImage;
pub(super) use preset::Preset;
use render::backdrop::Backdrop;
use render::preview::Preview;
use skia_safe::Image;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tools::{
    Gesture, Tool, preset,
    properties::{Color, Number, Property, Source},
};

pub(super) use render::from_image;
pub(super) use surface::{preview, surface};
#[cfg(target_os = "macos")]
pub(super) use window::EditorWindow;
#[cfg(windows)]
pub(super) use window::pick_path;
pub(super) use window::{load_image, load_watermark, open};

pub(super) use window::init;

pub(super) fn preset_ids() -> impl Iterator<Item = &'static str> {
    preset::all().map(|preset| preset.id)
}

pub(super) fn preset_icon(id: &str) -> Option<gpui_kit_assets::IconName> {
    preset::all().find(|p| p.id == id).map(|p| p.icon)
}

pub(super) fn shortcut(key: &Keystroke, cx: &App) -> Option<&'static str> {
    crate::keymap::Keymap::action("editor", key, cx)
}

#[derive(Clone, PartialEq)]
struct Snapshot {
    page: Page,
    next_number: u32,
}

impl Snapshot {
    fn place(&mut self, mut object: Object) {
        (object.tool.on_place)(&mut object, self);
        self.page.layers.push(Arc::new(object));
    }

    fn layer_mut(&mut self, i: usize) -> &mut Object {
        Arc::make_mut(&mut self.page.layers[i])
    }
}

struct PendingImage {
    layer: Shared<BoxFuture<'static, Option<Object>>>,
    _insert: Task<()>,
}

/// An editing session owns image pixels, never a path, library record or screen.
pub(super) struct Editor {
    state: Snapshot,
    history: History<Snapshot>,
    selected: Option<usize>,
    preset: &'static Preset,
    styles: HashMap<&'static str, Style>,
    interaction: Interaction,
    pending_image: Option<PendingImage>,
    // A field edits the working snapshot in place until release, blur or another command.
    editing: Option<&'static str>,
    last_scroll: Option<Instant>,
    base: Image,
    preview: Preview,
}

const HISTORY_LIMIT: usize = 150;

impl Editor {
    pub fn new(base: Image, cx: &mut App) -> Entity<Self> {
        let page = Page::new(&base);
        let mut history = History::new().max_entries(HISTORY_LIMIT);
        let state = Snapshot {
            page,
            next_number: 1,
        };
        history.push(state.clone());
        cx.new(|_| Self {
            base,
            preview: Preview::default(),
            state,
            history,
            selected: None,
            preset: &preset::SELECT,
            styles: HashMap::new(),
            interaction: Interaction::Idle,
            pending_image: None,
            editing: None,
            last_scroll: None,
        })
    }

    pub fn editing_text(&self) -> bool {
        matches!(self.interaction, Interaction::Text { .. })
    }

    pub fn can_move_selection(&self) -> bool {
        self.preset.tool.gesture == Gesture::Select
            && self.selected.is_none()
            && matches!(self.interaction, Interaction::Idle)
    }

    pub fn resize_base(
        &mut self,
        image: Image,
        delta: skia_safe::Point,
        ratio: f32,
        cx: &mut Context<Self>,
    ) {
        self.end_edit();
        if let Interaction::Text { input, .. } = &self.interaction
            && ratio != 1.
        {
            input.update(cx, |text, _| text.rescale(ratio));
        }
        let offset = self.state.page.offset.scaled(ratio) + delta;
        self.state
            .page
            .reframe(image.dimensions(), offset, self.state.page.scale * ratio);
        self.base = image;
        // Reframe the committed page too, without committing the draft.
        if matches!(self.interaction, Interaction::Idle) {
            self.history.replace_current(self.state.clone());
        } else if let Some(mut saved) = self.history.current().cloned() {
            saved
                .page
                .reframe(self.base.dimensions(), offset, self.state.page.scale);
            self.history.replace_current(saved);
        }
        self.repaint(cx);
    }

    pub fn render_image(&mut self, cx: &mut Context<Self>) -> Task<Option<RgbaImage>> {
        self.finish(cx);
        let mut state = self.state.clone();
        let image = self.base.clone();
        // Keep the submitted snapshot independent of later edits and window closure.
        let pending = self.pending_image.as_ref().map(|p| p.layer.clone());
        cx.background_spawn(async move {
            if let Some(layer) = pending
                && let Some(layer) = layer.await
            {
                state.place(layer);
            }
            state.page.export(&image)
        })
    }

    fn repaint(&mut self, cx: &mut Context<Self>) {
        self.preview.invalidate();
        cx.notify();
    }

    pub fn unchanged(&self) -> bool {
        self.state.page.layers.is_empty()
            && !self.state.page.backdrop.enabled
            && self.state.page.crop == self.base.bounds()
    }

    fn selected(&self) -> Option<&Object> {
        self.selected.map(|i| self.state.page.layers[i].as_ref())
    }

    fn active(&self) -> &'static Tool {
        self.selected().map_or(self.preset.tool, |layer| layer.tool)
    }

    fn properties(&self) -> &'static [Property] {
        (self.active().properties)(self.style())
    }

    fn style(&self) -> Style {
        if let Some(layer) = self.selected() {
            return layer.style;
        }
        self.preset_style(self.preset)
    }

    fn preset_style(&self, preset: &Preset) -> Style {
        self.styles.get(preset.id).copied().unwrap_or(preset.style)
    }

    pub fn activate(
        &mut self,
        preset: &'static Preset,
        pick: impl FnOnce(&mut App) -> Task<Option<Image>>,
        cx: &mut Context<Self>,
    ) {
        if preset.tool.gesture != Gesture::Image {
            return self.choose(preset, cx);
        }
        self.choose(&preset::SELECT, cx);
        let style = self.preset_style(preset);
        let layer = pick(cx)
            .map(move |image| {
                let mut layer = Object::new(preset.tool, skia_safe::Point::default(), style);
                layer.content = Content::Image(image?);
                Some(layer)
            })
            .boxed()
            .shared();
        let load = layer.clone();
        let insert = cx.spawn(async move |editor, cx| {
            let layer = load.await;
            let _ = editor.update(cx, |editor, cx| {
                editor.pending_image = None;
                if let Some(layer) = layer {
                    editor.place(layer, cx);
                } else {
                    cx.notify();
                }
            });
        });
        self.pending_image = Some(PendingImage {
            layer,
            _insert: insert,
        });
    }

    fn choose(&mut self, preset: &'static Preset, cx: &mut Context<Self>) {
        self.pending_image = None;
        // Switching tools dismisses the pending crop without applying it.
        if matches!(self.interaction, Interaction::Crop(_)) {
            self.interaction = Interaction::Idle;
        }
        self.finish(cx);
        self.selected = None;
        self.preset = preset;
        cx.notify();
    }

    fn number(&self, n: Number) -> f32 {
        match n.source {
            Source::Style(field) => *field(&mut self.style()),
            Source::Data { read, .. } => read(&self.state, self.selected()),
        }
    }

    fn step_number(&mut self, n: Number, direction: f32, cx: &mut Context<Self>) {
        self.set_number(n, n.step(self.number(n), direction), cx);
        self.end_edit();
    }

    fn set_number(&mut self, n: Number, value: f32, cx: &mut Context<Self>) {
        if self.number(n) == value {
            return;
        }
        match n.source {
            Source::Style(field) => {
                let mut style = self.style();
                *field(&mut style) = value;
                self.update_style(style, Some(n.id), cx);
            }
            Source::Data { write, .. } if self.selected.is_none() => {
                // The next stamp number belongs to history, but changes no pixels.
                self.begin_edit(Some(n.id));
                write(&mut self.state, None, value);
                cx.notify();
            }
            Source::Data { write, .. } => {
                let selected = self.selected;
                self.command(Some(n.id), cx, |s| write(s, selected, value));
            }
        }
    }

    fn pick_color(&mut self, channel: Color, value: [u8; 4], cx: &mut Context<Self>) {
        let mut style = self.style();
        *channel.edit(&mut style) = value;
        self.update_style(style, None, cx);
    }

    fn apply_color(
        &mut self,
        color: Color,
        change: impl FnOnce(&mut [u8; 4]),
        cx: &mut Context<Self>,
    ) {
        let mut style = self.style();
        change(color.edit(&mut style));
        self.update_style(style, Some(color.id()), cx);
    }

    fn update_style(&mut self, style: Style, field: Option<&'static str>, cx: &mut Context<Self>) {
        if style == self.style() {
            return;
        }
        let Some(i) = self.selected else {
            self.styles.insert(self.preset.id, style);
            cx.notify();
            return;
        };
        let object = &self.state.page.layers[i];
        if object.style.stroke && !style.stroke && !object.can_fill() {
            return;
        }
        if let Interaction::Text { input, .. } = &self.interaction {
            let new_edit = field.is_none() || self.editing != field;
            self.editing = field;
            input.update(cx, |text, cx| {
                text.set_style(style.font, style.color, new_edit, cx)
            });
        } else {
            self.command(field, cx, |s| s.layer_mut(i).style = style);
        }
    }

    fn update_backdrop(
        &mut self,
        frame: Backdrop,
        field: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        if self.state.page.backdrop == frame {
            return;
        }
        if matches!(self.interaction, Interaction::Text { .. }) {
            self.finish(cx);
        }
        if matches!(self.interaction, Interaction::Idle) {
            self.command(field, cx, |s| s.page.backdrop = frame);
        }
    }

    fn push(&mut self, object: Object) {
        self.selected = Some(self.state.page.layers.len());
        self.state.page.layers.push(Arc::new(object));
    }

    fn place(&mut self, object: Object, cx: &mut Context<Self>) {
        self.selected =
            (object.tool.gesture != Gesture::Stamp).then_some(self.state.page.layers.len());
        self.command(None, cx, |state| state.place(object));
    }

    fn command(
        &mut self,
        field: Option<&'static str>,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Snapshot),
    ) {
        self.begin_edit(field);
        apply(&mut self.state);
        if self.editing.is_none() && matches!(self.interaction, Interaction::Idle) {
            self.commit();
        }
        self.repaint(cx);
    }

    fn begin_edit(&mut self, field: Option<&'static str>) {
        if self.editing != field && matches!(self.interaction, Interaction::Idle) {
            self.end_edit();
            self.editing = field;
        }
    }

    fn end_edit(&mut self) {
        if self.editing.take().is_some() && matches!(self.interaction, Interaction::Idle) {
            self.commit();
        }
        self.last_scroll = None;
    }

    // Only a completed edit can discard the redo branch.
    fn commit(&mut self) {
        if self.history.current() != Some(&self.state) {
            self.history.push(self.state.clone());
        }
    }

    fn restore(&mut self, mut snapshot: Snapshot, cx: &mut Context<Self>) {
        snapshot.page.reframe(
            self.base.dimensions(),
            self.state.page.offset,
            self.state.page.scale,
        );
        self.interaction = Interaction::Idle;
        self.selected = None;
        if self.state.page != snapshot.page {
            self.preview.invalidate();
        }
        if self.history.current() != Some(&snapshot) {
            self.history.replace_current(snapshot.clone());
        }
        self.state = snapshot;
        cx.notify();
    }

    fn can_restore(&self, redo: bool, cx: &App) -> bool {
        match &self.interaction {
            Interaction::Text { input, .. } => input.read(cx).can_restore(redo),
            Interaction::Idle
                if self.editing.is_some() && self.history.current() != Some(&self.state) =>
            {
                !redo
            }
            Interaction::Idle if redo => self.history.can_forward(),
            Interaction::Idle => self.pending_image.is_some() || self.history.can_back(),
            _ => !redo,
        }
    }

    fn change_history(&mut self, redo: bool, window: &Window, cx: &mut Context<Self>) {
        if !redo && self.pending_image.is_some() {
            self.cancel(cx);
            return;
        }
        self.end_edit();
        if let Interaction::Text { input, .. } = &self.interaction {
            input.update(cx, |text, cx| text.restore(redo, window, cx));
        } else if matches!(self.interaction, Interaction::Idle) {
            if let Some(snapshot) = if redo {
                self.history.forward()
            } else {
                self.history.back()
            } {
                self.pending_image = None;
                self.restore(snapshot, cx);
            }
        } else if !redo {
            self.cancel(cx);
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        match self.interaction {
            Interaction::Draw | Interaction::Polygon => {
                self.cancel(cx);
                return;
            }
            Interaction::Transform { .. } | Interaction::Crop(_) => return,
            Interaction::Text { .. } => {
                // A new text layer has never been committed. Remove it as a draft.
                self.interaction = Interaction::Idle;
                self.editing = None;
            }
            Interaction::Idle => {}
        }
        if let Some(i) = self.selected.take() {
            self.command(None, cx, |s| {
                s.page.layers.remove(i);
            });
        }
    }

    fn reorder_target(&self, up: bool) -> Option<(usize, usize)> {
        let i = self.selected?;
        let next = if up { i + 1 } else { i.checked_sub(1)? };
        (matches!(self.interaction, Interaction::Idle) && next < self.state.page.layers.len())
            .then_some((i, next))
    }

    fn reorder(&mut self, up: bool, cx: &mut Context<Self>) {
        if let Some((i, next)) = self.reorder_target(up) {
            self.selected = Some(next);
            self.command(None, cx, |s| s.page.layers.swap(i, next));
        }
    }

    fn correct(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.selected
            && let Some(tool) = tools::correct(&self.state.page.layers[i])
        {
            self.command(None, cx, |s| s.layer_mut(i).correct(tool));
        }
    }
}
