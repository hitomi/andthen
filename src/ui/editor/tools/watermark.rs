use super::*;
const OPACITY: Number = Number {
    unit: Unit::Percent,
    ..Number::new("opacity", (0.05, 1., 0.05), |s| &mut s.opacity)
};

pub(super) const TOOL: Tool = Tool {
    id: "watermark",
    on_image: Some(watermark),
    properties: |_| &[Property::Number(OPACITY)],
    paint: draw,
    ..Tool::DEFAULT
};

fn draw(dst: &mut Surface, object: &Object, crop: Rect) -> Option<()> {
    let Content::Image(image) = &object.content else {
        return None;
    };
    let mut ink = skia_safe::Paint::default();
    ink.set_alpha_f(object.style.opacity);
    dst.canvas().draw_image_rect_with_sampling_options(
        image,
        None,
        object.bounds(crop),
        skia_safe::FilterMode::Linear,
        &ink,
    );
    Some(())
}

fn watermark(bitmap: Image, crop: skia_safe::IRect, style: Style) -> Object {
    let (w, h) = (bitmap.width() as f32, bitmap.height() as f32);
    let scale = (crop.width() as f32 / w)
        .min(crop.height() as f32 / h)
        .min(1.);
    let a = Point::new(
        crop.x() as f32 + (crop.width() as f32 - w * scale) / 2.,
        crop.y() as f32 + (crop.height() as f32 - h * scale) / 2.,
    );
    let mut layer = Object::new(&TOOL, a, style);
    layer.b = a + Point::new(w * scale, h * scale);
    layer.content = Content::Image(bitmap);
    layer
}
