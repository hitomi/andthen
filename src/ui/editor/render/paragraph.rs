use hashlink::LruCache;
use skia_safe::{Canvas, FontMgr, textlayout::*};
use std::{cell::RefCell, rc::Rc};

#[cfg(target_os = "macos")]
const FAMILIES: &[&str] = &["Helvetica Neue", "PingFang SC", "Apple Color Emoji"];
#[cfg(windows)]
const FAMILIES: &[&str] = &["Segoe UI", "Microsoft YaHei", "Segoe UI Emoji"];

type LayoutCache = LruCache<(String, u32, [u8; 4]), Rc<Layout>>;

// Skia paragraphs stay on their drawing thread, outside Page and undo snapshots.
thread_local! {
    static FONTS: FontCollection = {
        let mut fonts = FontCollection::new();
        fonts.set_default_font_manager(FontMgr::new(), FAMILIES[0]);
        fonts.enable_font_fallback();
        fonts
    };
    static CACHE: RefCell<LayoutCache> = RefCell::new(LayoutCache::new(128));
}

pub(in crate::ui::editor) struct Layout {
    pub paragraph: Paragraph,
    pub margin: f32,
}

pub(in crate::ui::editor) fn layout(value: &str, size: f32, color: [u8; 4]) -> Rc<Layout> {
    CACHE.with_borrow_mut(|cache| {
        let key = (value.to_owned(), size.to_bits(), color);
        if let Some(layout) = cache.get(&key) {
            return layout.clone();
        }
        let mut style = TextStyle::new();
        style
            .set_font_families(FAMILIES)
            .set_font_size(size)
            .set_height(1.25)
            .set_height_override(true)
            .set_color(super::color(color));
        let mut settings = ParagraphStyle::new();
        settings
            .set_text_style(&style)
            .set_text_align(TextAlign::Left);
        let mut builder = ParagraphBuilder::new(&settings, FONTS.with(Clone::clone));
        let mut paragraph = builder.add_text(value).build();
        paragraph.layout(f32::INFINITY);
        let layout = Rc::new(Layout {
            paragraph,
            margin: (size * 0.08).ceil(),
        });
        cache.insert(key, layout.clone());
        layout
    })
}

impl Layout {
    pub fn size(&self) -> (f32, f32) {
        (
            (self.paragraph.longest_line().max(0.) + 2. * self.margin).ceil(),
            self.paragraph.height().ceil(),
        )
    }

    pub fn draw(&self, c: &Canvas, x: f32, y: f32) {
        self.paragraph
            .paint(c, (x.round() + self.margin, y.round()));
    }
}
