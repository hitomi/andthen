use gpui::*;

pub(super) struct Zoom {
    base: Size<Pixels>,
    // Keep the exact dimensions. A 1:1 image rarely lands on a whole zoom percent.
    pub(super) size: Size<Pixels>,
    limit: Pixels,
}

impl Zoom {
    pub fn new(base: Size<Pixels>, percent: i32, limit: Pixels) -> Self {
        let mut value = Self {
            base,
            size: base,
            limit,
        };
        value.resize(base);
        value.size *= percent.max(value.minimum()) as f32 / 100.;
        value
    }

    pub fn free(base: Size<Pixels>) -> Self {
        Self {
            base,
            size: base,
            limit: base.width.max(base.height),
        }
    }

    pub fn percent(&self) -> i32 {
        (100. * (self.size.width / self.base.width)).round().max(1.) as i32
    }

    pub fn resize(&mut self, base: Size<Pixels>) {
        let scale = self.size.width / self.base.width;
        self.base = fit_size(base, size(self.limit, self.limit));
        self.size = self.base;
        self.size *= scale;
    }

    pub(super) fn fit(&mut self, limit: Size<Pixels>) -> Size<Pixels> {
        self.size = fit_size(self.size, limit);
        self.size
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
        let previous = self.size;
        let minimum = self.minimum().min(self.percent());
        self.size = self.base;
        self.size *= percent.max(minimum) as f32 / 100.;
        self.fit(limit);
        if self.size == previous {
            return None;
        }
        Some((self.size.width / previous.width, self.percent()))
    }
}

pub(super) fn fit_size(mut size: Size<Pixels>, limit: Size<Pixels>) -> Size<Pixels> {
    size *= (limit.width / size.width)
        .min(limit.height / size.height)
        .min(1.);
    size
}
