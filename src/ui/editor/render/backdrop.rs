use skia_safe::ISize;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::ui::editor) struct Backdrop {
    pub enabled: bool,
    pub padding: u32,
    pub radius: u32,
    pub shadow: u32,
    pub ratio: Option<(u32, u32)>,
    pub gradient: bool,
    pub color: [u8; 4],
    pub second: [u8; 4],
}

impl Default for Backdrop {
    fn default() -> Self {
        Self {
            enabled: false,
            padding: 64,
            radius: 18,
            shadow: 17,
            ratio: None,
            gradient: true,
            color: [235, 240, 245, 255],
            second: [166, 189, 212, 255],
        }
    }
}

impl Backdrop {
    pub fn layout(self, width: i32, height: i32) -> (ISize, i32, i32) {
        let (width, height) = (width as u32, height as u32);
        let mut w = width + 2 * self.padding;
        let mut h = height + 2 * self.padding;
        // Grow the frame in whole units of the chosen aspect ratio, never rescale the image.
        if let Some((x, y)) = self.ratio {
            let units = w.div_ceil(x).max(h.div_ceil(y));
            (w, h) = (units * x, units * y);
        }
        let left = (w - width).div_ceil(2) as i32;
        let top = ((h - height) / 2) as i32;
        (ISize::new(w as i32, h as i32), left, top)
    }

    pub fn draw(self, c: &skia_safe::Canvas, w: i32, h: i32) {
        use super::color;
        use skia_safe::*;
        let (size, x, y) = self.layout(w, h);
        let mut ink = Paint::default();
        ink.set_color(color(self.color));
        if self.gradient {
            let colors = [color(self.color).into(), color(self.second).into()];
            let stops = gradient::Colors::new_evenly_spaced(&colors, TileMode::Clamp, None);
            let gradient = gradient::Gradient::new(stops, gradient::Interpolation::default());
            ink.set_shader(gradient::shaders::linear_gradient(
                ((0., 0.), (size.width as f32, size.height as f32)),
                &gradient,
                None,
            ));
        }
        c.draw_paint(&ink);
        let bounds = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32);
        let r = self.radius as f32;
        if self.shadow > 0 {
            let s = self.shadow as f32;
            let mut shadow = Paint::default();
            shadow
                .set_anti_alias(true)
                .set_color(Color::from_argb(70, 0, 0, 0))
                .set_mask_filter(MaskFilter::blur(BlurStyle::Normal, s, None));
            c.save();
            c.translate((0., s * 0.4));
            c.draw_round_rect(bounds, r, r, &shadow);
            c.restore();
        }
        c.clip_rrect(RRect::new_rect_xy(bounds, r, r), None, true);
    }
}
