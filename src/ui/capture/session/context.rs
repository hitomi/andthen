use super::*;
use std::cell::Cell;

#[derive(Clone)]
pub(in crate::ui::capture) struct Screen {
    pub id: DisplayId,
    pub uuid: Option<uuid::Uuid>,
    pub bounds: Rect,
    // Desktop units per logical UI point, independent of capture resolution.
    pub ui_scale: f32,
    pub frame: Arc<RenderImage>,
}

impl Screen {
    pub fn local(&self, p: Pos, viewport: Size<Pixels>) -> Pos {
        let p = p - self.bounds.origin;
        point(
            p.x * (viewport.width / self.bounds.size.width),
            p.y * (viewport.height / self.bounds.size.height),
        )
    }

    pub fn viewport(&self) -> Size<Pixels> {
        self.bounds.size / self.ui_scale
    }

    pub fn desktop_rect(&self, rect: Rect) -> Rect {
        Rect::new(
            self.bounds.origin + rect.origin * self.ui_scale,
            rect.size.map(|n| n * self.ui_scale),
        )
    }

    pub fn density(&self) -> f32 {
        self.frame.size(0).width.0 as f32 / f32::from(self.bounds.size.width)
    }
}

pub(in crate::ui::capture) struct CaptureContext {
    pub screens: Vec<Screen>,
    pub windows: Vec<WindowHandle<gpui_component::Root>>,
    pub pointer: Cell<Pos>,
    pub(super) target: Option<Rect>,
    pub frozen: Vec<WindowTarget>,
    pub display_mode: bool,
    pub(super) result: async_channel::Sender<Completion>,
}

impl CaptureContext {
    pub(super) fn new(result: async_channel::Sender<Completion>) -> Self {
        Self {
            screens: vec![],
            windows: vec![],
            pointer: Cell::default(),
            target: None,
            frozen: vec![],
            display_mode: false,
            result,
        }
    }

    pub fn bounds(&self) -> Rect {
        self.screens
            .iter()
            .map(|s| s.bounds)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default()
    }

    pub fn visible(&self, rect: Rect) -> bool {
        self.screens.iter().any(|s| s.bounds.intersects(&rect))
    }

    pub fn at(&self, p: Pos) -> Option<&Screen> {
        self.screens.iter().find(|s| s.bounds.contains(&p))
    }

    pub fn ui_scale_at(&self, p: Pos) -> f32 {
        self.at(p).map_or(1., |screen| screen.ui_scale)
    }

    pub fn screen_for(&self, rect: Rect) -> Option<&Screen> {
        let area = |s: &Screen| {
            let size = s.bounds.intersect(&rect).size;
            f32::from(size.width) * f32::from(size.height)
        };
        self.screens
            .iter()
            .filter(|s| s.bounds.intersects(&rect))
            .max_by(|a, b| area(a).total_cmp(&area(b)))
    }

    pub fn snap(&self, p: Pos) -> Pos {
        let bounds = self.bounds();
        let p = p.clamp(&bounds.origin, &bounds.bottom_right());
        let scale = self.at(p).map_or(1., Screen::density);
        p.map(|v| (v * scale).round() / scale)
    }

    pub fn cancel(&self) {
        self.result.close();
    }

    pub fn submit(&self, rect: Rect, output: Output, cx: &App) {
        let screens: Vec<_> = self
            .screens
            .iter()
            .filter(|screen| screen.bounds.intersects(&rect))
            .cloned()
            .collect();
        let image = cx.background_spawn(async move { image::compose(&screens, rect) });
        let _ = self.result.try_send(Completion::Image((output, image)));
    }
}
