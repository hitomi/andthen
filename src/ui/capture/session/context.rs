use super::*;

#[derive(Clone)]
pub(in crate::ui::capture) struct Screen {
    pub id: DisplayId,
    pub bounds: Rect,
    // Desktop units per logical UI point, independent of capture resolution.
    pub ui_scale: f32,
    pub frame: Arc<RenderImage>,
}

impl Screen {
    pub fn desktop_point(&self, p: Pos, viewport: Size<Pixels>) -> Pos {
        self.bounds.origin
            + point(
                p.x * (self.bounds.size.width / viewport.width),
                p.y * (self.bounds.size.height / viewport.height),
            )
    }

    pub fn local(&self, p: Pos, viewport: Size<Pixels>) -> Pos {
        let p = p - self.bounds.origin;
        point(
            p.x * (viewport.width / self.bounds.size.width),
            p.y * (viewport.height / self.bounds.size.height),
        )
    }

    fn density(&self) -> f32 {
        self.frame.size(0).width.0 as f32 / f32::from(self.bounds.size.width)
    }
}

pub(in crate::ui::capture) struct CaptureContext {
    pub screens: Vec<Screen>,
    pub windows: Vec<WindowHandle<Viewport>>,
    pub pointer: Pos,
    pub frozen: Vec<WindowTarget>,
    pub display_mode: bool,
    pub result: async_channel::Sender<Option<RgbaImage>>,
}

impl CaptureContext {
    pub(super) fn new(result: async_channel::Sender<Option<RgbaImage>>) -> Self {
        Self {
            screens: vec![],
            windows: vec![],
            pointer: Pos::default(),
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

    pub fn label_screen(&self, rect: Rect) -> Option<DisplayId> {
        let area = |s: &Screen| {
            let size = s.bounds.intersect(&rect).size;
            f32::from(size.width) * f32::from(size.height)
        };
        self.screens
            .iter()
            .filter(|s| s.bounds.intersects(&rect))
            .max_by(|a, b| area(a).total_cmp(&area(b)))
            .map(|s| s.id)
    }

    pub fn density(&self, rect: Rect) -> f32 {
        self.screens
            .iter()
            .filter(|s| s.bounds.intersects(&rect))
            .map(Screen::density)
            .fold(1., f32::max)
    }

    pub fn snap(&self, p: Pos) -> Pos {
        let bounds = self.bounds();
        let p = p.clamp(&bounds.origin, &bounds.bottom_right());
        let scale = self.at(p).map_or(1., Screen::density);
        p.map(|v| (v * scale).round() / scale)
    }

    pub fn cancel(&self) {
        let _ = self.result.try_send(None);
    }

    pub fn confirm(&self, rect: Rect, cx: &App) {
        let screens = self
            .screens
            .iter()
            .filter(|s| s.bounds.intersects(&rect))
            .cloned()
            .collect::<Vec<_>>();
        if screens.is_empty() {
            return;
        }
        let scale = self.density(rect);
        let result = self.result.clone();
        cx.background_executor()
            .spawn(async move {
                let image = crate::ui::capture::image::compose(&screens, rect, scale);
                let _ = result.try_send(Some(image));
            })
            .detach();
    }
}
