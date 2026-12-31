use super::*;
use hashlink::LinkedHashMap;
use std::{collections::HashSet, ops::Range, sync::Arc};

const PLACEHOLDER: Pixels = px(36.);

#[derive(Hash, PartialEq, Eq)]
struct ThumbnailKey {
    library: i64,
    path: PathBuf,
    modified_ns: i64,
    bytes: u64,
}

impl From<&Item> for ThumbnailKey {
    fn from(item: &Item) -> Self {
        Self {
            library: item.library,
            path: item.path.clone(),
            modified_ns: item.modified_ns,
            bytes: item.bytes,
        }
    }
}

fn decode(bytes: Vec<u8>, renderer: &SvgRenderer) -> Option<Arc<RenderImage>> {
    Image::from_bytes(ImageFormat::Png, bytes)
        .to_image_data(renderer.clone())
        .ok()
}

#[derive(Default)]
pub(super) struct Thumbnails {
    images: LinkedHashMap<ThumbnailKey, Arc<RenderImage>>,
    failed: HashSet<ThumbnailKey>,
    bytes: usize,
    pending: Vec<ThumbnailKey>,
    loader: Option<Task<()>>,
}

impl Thumbnails {
    pub(super) fn new(cx: &mut Context<LibraryPanel>) -> Self {
        let mut limit = cx.global::<Preferences>().library.thumbnail_cache_mib;
        cx.observe_global::<Preferences>(move |this, cx| {
            let next = cx.global::<Preferences>().library.thumbnail_cache_mib;
            if limit != next {
                limit = next;
                this.thumbnails.trim(0, cx);
                cx.notify();
            }
        })
        .detach();
        Self::default()
    }

    pub(super) fn get(&self, item: &Item) -> Option<&Arc<RenderImage>> {
        self.images.get(&ThumbnailKey::from(item))
    }

    pub(super) fn render(&self, item: &Item, height: Pixels, top_radius: Pixels, cx: &App) -> Div {
        let placeholder = |icon: IconName| {
            Icon::new(icon)
                .size(PLACEHOLDER)
                .text_color(cx.theme().muted_foreground)
                .into_any_element()
        };
        let content = match item.kind.as_str() {
            "image" => {
                let key = ThumbnailKey::from(item);
                match self.images.get(&key) {
                    Some(image) => img(image.clone())
                        .object_fit(ObjectFit::Contain)
                        .size_full()
                        .into_any_element(),
                    None if self.failed.contains(&key) => placeholder(IconName::ImageOff),
                    None => Spinner::new().small().into_any_element(),
                }
            }
            "video" => placeholder(IconName::Video),
            "audio" => placeholder(IconName::Music),
            "note" | "text" => placeholder(IconName::FileText),
            _ => placeholder(IconName::File),
        };
        h_flex()
            .w_full()
            .h(height)
            .justify_center()
            .relative()
            .overflow_hidden()
            .child(content)
            // GPUI clips to a rectangle. Only the inside corners of this border
            // fall inside the preview, independent of the fitted image bounds.
            .when(top_radius > px(0.), |preview| {
                preview.child(
                    div()
                        .absolute()
                        .inset(-top_radius)
                        .rounded_t(top_radius * 2.)
                        .border(top_radius)
                        .border_color(theme::library_background(cx)),
                )
            })
    }

    pub(super) fn cancel(&mut self) {
        self.loader = None;
        self.pending.clear();
        // Retry missing files on refresh.
        self.failed.clear();
    }

    fn insert(&mut self, key: ThumbnailKey, image: Option<Arc<RenderImage>>, cx: &mut App) {
        let Some(image) = image else {
            if !self.images.contains_key(&key) {
                self.failed.insert(key);
            }
            return;
        };
        self.failed.remove(&key);
        self.bytes += image.as_bytes(0).map_or(0, |data| data.len());
        if let Some(old) = self.images.insert(key, image) {
            self.remove(old, cx);
        }
    }

    fn remove(&mut self, image: Arc<RenderImage>, cx: &mut App) {
        self.bytes -= image.as_bytes(0).map_or(0, |data| data.len());
        cx.drop_image(image, None);
    }

    // Visible entries are at the back. Never evict them while they are being drawn.
    pub(super) fn trim(&mut self, visible: usize, cx: &mut App) {
        let limit = cx
            .global::<Preferences>()
            .library
            .thumbnail_cache_mib
            .min(512)
            * 1024
            * 1024;
        while self.bytes > limit && self.images.len() > visible {
            if let Some((_, image)) = self.images.pop_front() {
                self.remove(image, cx);
            }
        }
    }
}

// Probe only the first screen of the new page, not the entire in-memory cache.
pub(super) async fn preload(
    panel: &WeakEntity<LibraryPanel>,
    items: Vec<Item>,
    cx: &mut AsyncApp,
) -> Vec<Item> {
    let Ok(missing) = panel.read_with(cx, |panel, _| {
        items
            .iter()
            .take(panel.preload_count)
            .enumerate()
            .filter(|(_, item)| item.kind == "image" && panel.thumbnails.get(item).is_none())
            .map(|(ix, _)| ix)
            .collect::<Vec<_>>()
    }) else {
        return items;
    };
    if missing.is_empty() {
        return items;
    }
    let renderer = cx.update(|cx| cx.svg_renderer());
    let (items, previews) = cx
        .background_spawn(async move {
            let mut previews = Vec::new();
            if let Ok(libraries) = Libraries::local() {
                for ix in missing {
                    let item = &items[ix];
                    if let Some(bytes) = libraries.cached_thumbnail(item)
                        && let Some(image) = decode(bytes, &renderer)
                    {
                        previews.push((ThumbnailKey::from(item), image));
                    }
                }
            }
            (items, previews)
        })
        .await;
    if !previews.is_empty() {
        let _ = panel.update(cx, |panel, cx| {
            if panel.preload_count == 0 {
                return;
            }
            for (key, image) in previews {
                panel.thumbnails.insert(key, Some(image), cx);
            }
        });
    }
    items
}

impl LibraryPanel {
    pub(in crate::ui::panels) fn thumbnail_bytes(&self) -> usize {
        self.thumbnails.bytes
    }

    pub(super) fn load_visible(
        &mut self,
        range: Range<usize>,
        lookahead: usize,
        cx: &mut Context<Self>,
    ) {
        if self.changing_folder() {
            return;
        }
        if range.end + lookahead >= self.items().len() {
            self.next_page(cx);
        }
        let detail = self.selected().filter(|ix| {
            (self.preview.is_some() || cx.global::<Layout>().details) && !range.contains(ix)
        });
        self.thumbnails.pending.clear();
        let mut visible = 0;
        for ix in range.chain(detail).rev() {
            let item = &self.items()[ix];
            if item.kind != "image" {
                continue;
            }
            let key = ThumbnailKey::from(item);
            if self.thumbnails.images.to_back(&key).is_some() {
                visible += 1;
            } else if !self.thumbnails.failed.contains(&key) {
                self.thumbnails.pending.push(key);
            }
        }
        let thumbnails = &mut self.thumbnails;
        thumbnails.trim(visible, cx);
        if thumbnails.pending.is_empty() || thumbnails.loader.is_some() {
            return;
        }
        let renderer = cx.svg_renderer();
        thumbnails.loader = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some(key)) = this.update(cx, |this, _| {
                let thumbnails = &mut this.thumbnails;
                std::iter::from_fn(|| thumbnails.pending.pop()).find(|key| {
                    !thumbnails.images.contains_key(key) && !thumbnails.failed.contains(key)
                })
            }) {
                let renderer = renderer.clone();
                let (key, image) = cx
                    .background_spawn(async move {
                        let image = Libraries::local()
                            .and_then(|libraries| libraries.get(key.library)?.thumbnail(&key.path))
                            .ok()
                            .flatten()
                            .and_then(|bytes| decode(bytes, &renderer));
                        (key, image)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.thumbnails.insert(key, image, cx);
                    cx.notify()
                })
                .ok();
            }
            let _ = this.update(cx, |this, _| this.thumbnails.loader = None);
        }));
    }
}
