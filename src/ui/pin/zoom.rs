use gpui::*;

pub(super) struct Zoom {
    base: Size<Pixels>,
    zoom: i32,
    limit: Pixels,
}

impl Zoom {
    pub fn new(base: Size<Pixels>, percent: i32, limit: Pixels) -> Self {
        let mut value = Self {
            base,
            zoom: 100,
            limit,
        };
        value.resize(base);
        value.zoom = percent.max(value.minimum());
        value
    }

    pub fn free(base: Size<Pixels>) -> Self {
        Self {
            base,
            zoom: 100,
            limit: base.width.max(base.height),
        }
    }

    pub fn percent(&self) -> i32 {
        self.zoom
    }

    pub fn resize(&mut self, base: Size<Pixels>) {
        self.base = base;
        self.base *= (self.limit / base.width.max(base.height)).min(1.);
    }

    pub fn size(&self) -> Size<Pixels> {
        let mut size = self.base;
        size *= self.zoom as f32 / 100.;
        size
    }

    fn maximum(&self, limit: Size<Pixels>) -> i32 {
        let scale = (limit.width / self.base.width).min(limit.height / self.base.height);
        (scale * 100.).floor().max(1.) as i32
    }

    pub(super) fn fit(&mut self, limit: Size<Pixels>) -> Size<Pixels> {
        self.zoom = self.zoom.min(self.maximum(limit));
        self.size()
    }

    pub(super) fn drag_percent(&self, corner: Point<Pixels>, step: i32) -> i32 {
        let base = self.base;
        let w = base.width.as_f32();
        let h = base.height.as_f32();
        // Project the pointer onto the image diagonal to preserve the aspect ratio.
        let scale = (corner.x.as_f32() * w + corner.y.as_f32() * h) / (w * w + h * h);
        (100. * scale / step as f32).round() as i32 * step
    }

    fn minimum(&self) -> i32 {
        let min = px(60.) / self.base.width.min(self.base.height) * 100.;
        min.ceil().min(100.) as i32
    }

    // Return the relative scale so the window can keep its anchor under the pointer.
    pub(super) fn zoom_to(&mut self, percent: i32, limit: Size<Pixels>) -> Option<(f32, i32)> {
        let next = percent.max(self.minimum()).min(self.maximum(limit));
        if next == self.zoom {
            return None;
        }
        let factor = next as f32 / self.zoom as f32;
        self.zoom = next;
        Some((factor, next))
    }
}
