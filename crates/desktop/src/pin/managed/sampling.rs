//! One inspector per live image. Sampling follows the registry's existing
//! handoff state, but immutable color jobs never retain a display or window.
use super::super::{Entry, Sample, label};
use super::{Event, Part, Snapshot, get, picture, pins, post, schedule};
use andthen_application::pins::colors::{Inspector, Pixel, Raster, Rgb, strip};
use andthen_core::{
    Point,
    pins::sampler::{Change, Effect},
};
use gpui::{AnyWindowHandle, App, AsyncApp, RenderImage};
use std::{
    cell::{Cell, OnceCell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

thread_local! {static APP:OnceCell<AsyncApp>=const{OnceCell::new()};}
pub(super) fn install(cx: &mut App) {
    APP.with(|app| {
        let _ = app.set(cx.to_async());
    });
}

pub(super) struct Source {
    pub bytes: Arc<[u8]>,
    pub markup: Option<Arc<[u8]>>,
    pub gray: bool,
    pub rgba: Option<(u32, u32)>,
}

// Moving a point or toggling labels changes the strip without decoding a new image.
struct PaletteExport {
    decode: u64,
    colors: Vec<Rgb>,
    labels: bool,
}

impl PaletteExport {
    fn current(&self, decode: u64, change: &Change, colors: &[Rgb]) -> bool {
        change.active
            && self.decode == decode
            && self.labels == change.settings.labels
            && self.colors == colors
    }
}

pub(super) struct Panel {
    token: u64,
    owner: String,
    parent: AnyWindowHandle,
    cx: AsyncApp,
    model: RefCell<Inspector>,
    raster: RefCell<Option<Arc<Raster>>>,
    decode: Cell<u64>,
    colors: RefCell<Vec<Rgb>>,
    pending: RefCell<Option<Arc<AtomicBool>>>,
    lens_pixel: Cell<Option<Pixel>>,
    lens_epoch: Cell<u64>,
    probe: RefCell<Option<gpui::Task<()>>>,
    detected: Cell<Option<bool>>,
    hovering: Cell<bool>,
}

fn sample(point: Pixel) -> Sample {
    Sample {
        x: point.x as i32,
        y: point.y as i32,
    }
}

impl Panel {
    pub fn new(token: u64, owner: &str, parent: AnyWindowHandle) -> Self {
        let model = pins::colors(owner).expect("registered image pin");
        Self {
            token,
            owner: owner.into(),
            parent,
            cx: APP.with(|app| app.get().expect("pin driver installed").clone()),
            model: RefCell::new(model),
            raster: Default::default(),
            decode: Default::default(),
            colors: Default::default(),
            pending: Default::default(),
            lens_pixel: Default::default(),
            lens_epoch: Default::default(),
            probe: Default::default(),
            detected: Default::default(),
            hovering: Default::default(),
        }
    }
    pub fn picture_changed(&self) {
        self.probe.take();
        self.detected.set(None);
        if self.hovering.get() {
            self.hover(true);
        }
    }
    pub fn reoriented(&self) {
        if let Some(model) = pins::colors(&self.owner) {
            self.model.replace(model);
        }
        self.picture_changed();
    }

    fn hover(&self, inside: bool) {
        self.hovering.set(inside);
        if !inside {
            self.probe.take();
            self.lens_pixel.set(None);
            post(Event::Lens(self.token));
            return;
        }
        if self.detected.get().is_some() || self.probe.borrow().is_some() {
            return;
        }
        let token = self.token;
        self.probe.replace(Some(self.cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(350))
                .await;
            // Do not retain the caller's window during the asynchronous scan.
            let image = {
                let Some(d) = get(token) else {
                    return;
                };
                let Some(decoder) = d.decoder.get() else {
                    return;
                };
                let Some(view) = pins::view(&d.owner) else {
                    return;
                };
                if view.folded || view.hidden || decoder.state.borrow().editing {
                    return;
                }
                let Some(image) = pins::original(&d.owner) else {
                    return;
                };
                image
            };
            if let Some(found) = crate::recognition::probe(image).await
                && let Some(d) = get(token)
                && let Some(decoder) = d.decoder.get()
                && !decoder.state.borrow().editing
            {
                decoder.sampling.detected.set(Some(found));
                if found {
                    post(Event::Update(token));
                }
            }
        })));
    }
    fn cancel_palette(&self) {
        if let Some(old) = self.pending.take() {
            old.store(true, Ordering::Release);
        }
        self.colors.borrow_mut().clear();
    }
    pub fn invalidate(&self) {
        self.cancel_palette();
        self.decode.set(self.decode.get().wrapping_add(1));
        self.raster.take();
        self.lens_pixel.set(None);
        if self.inspect() {
            self.model.borrow_mut().apply("invalidate", "", "", None);
            post(Event::Update(self.token));
        }
    }
    pub fn reload(&self) {
        if !self.inspect() {
            return;
        }
        self.invalidate();
        let token = self.token;
        let generation = self.decode.get();
        let Some(d) = get(token) else { return };
        let Some(source) = d
            .decoder
            .get()
            .and_then(|decoder| decoder.sample_source(self.original()))
        else {
            return;
        };
        self.cx
            .spawn(async move |cx| {
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let bitmap = match source.rgba {
                            Some((w, h)) => {
                                Raster::rgba(&source.bytes, w, h, source.markup.as_deref())
                            }
                            None => {
                                Raster::decode(&source.bytes, source.markup.as_deref(), source.gray)
                            }
                        }?;
                        let mut image = bitmap.thumbnail();
                        for p in image.pixels_mut() {
                            p.0.swap(0, 2);
                        }
                        Some((
                            Arc::new(bitmap),
                            Arc::new(RenderImage::new([image::Frame::new(image)])),
                        ))
                    })
                    .await;
                let Some(d) = get(token) else { return };
                let Some(codec) = d.decoder.get() else { return };
                let panel = &codec.sampling;
                if panel.decode.get() != generation || !panel.inspect() {
                    return;
                }
                if let Some((bitmap, thumbnail)) = decoded {
                    crate::raster::put(token, 1, thumbnail);
                    panel.raster.replace(Some(bitmap));
                    panel.cluster();
                } else {
                    post(Event::Feedback(label(
                        "无法安全读取取色区域。",
                        "Could not safely read the sample area.",
                    )));
                }
                post(Event::Update(token));
            })
            .detach();
    }
    fn cluster(&self) {
        self.cancel_palette();
        let Some(bitmap) = self.raster.borrow().clone() else {
            return;
        };
        let prefs = self.model.borrow().change.settings;
        if !prefs.automatic {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.pending.replace(Some(stop.clone()));
        let token = self.token;
        self.cx
            .spawn(async move |cx| {
                let cancelled = stop.clone();
                let colors = cx
                    .background_executor()
                    .spawn(async move {
                        bitmap.palette(prefs.region, || cancelled.load(Ordering::Acquire))
                    })
                    .await;
                if !stop.load(Ordering::Acquire)
                    && let Some(d) = get(token)
                    && let Some(c) = d.decoder.get()
                {
                    c.sampling.colors.replace(colors);
                    post(Event::Update(token));
                }
            })
            .detach();
    }
    fn swatches(&self) -> Vec<Rgb> {
        let model = self.model.borrow();
        if model.change.choosing {
            return vec![];
        }
        let guard = self.raster.borrow();
        let Some(bitmap) = guard.as_ref() else {
            return vec![];
        };
        if model.change.settings.automatic {
            self.colors.borrow().clone()
        } else {
            model
                .points()
                .iter()
                .filter_map(|&point| bitmap.at(point))
                .collect()
        }
    }
    fn deliver(&self, op: &str, id: &str, value: &str) -> Option<()> {
        let model = self.model.borrow();
        let color = match op {
            "copyPoint" => self
                .raster
                .borrow()
                .as_ref()?
                .at(model.checked(id, value)?)?
                .label(model.rgb),
            "swatch" => {
                let c = *self.swatches().get(id.parse::<usize>().ok()?)?;
                if c.hex() != value {
                    return None;
                }
                c.label(model.rgb)
            }
            "copyValues" => self
                .swatches()
                .iter()
                .map(|c| c.label(model.rgb))
                .collect::<Vec<_>>()
                .join(" "),
            "copyPalette" | "exportPalette" => {
                let colors = self.swatches();
                if colors.is_empty() {
                    return None;
                }
                let palette = PaletteExport {
                    decode: self.decode.get(),
                    colors,
                    labels: model.change.settings.labels,
                };
                let copy = (op == "copyPalette").then(crate::platform::copy_intent);
                let token = self.token;
                self.cx
                    .spawn(async move |cx| {
                        let (palette, output) = cx
                            .background_executor()
                            .spawn(async move {
                                let output = strip(&palette.colors, palette.labels)
                                    .and_then(|pixels| picture::prepare(pixels, copy.is_some()));
                                (palette, output)
                            })
                            .await;
                        let Some(d) = get(token) else { return };
                        let Some(c) = d.decoder.get() else { return };
                        let p = &c.sampling;
                        if !palette.current(p.decode.get(), &p.model.borrow().change, &p.swatches())
                        {
                            return;
                        }
                        if !output.is_some_and(|image| picture::deliver(p.parent, image, copy)) {
                            post(Event::Feedback(label(
                                "未能输出色板图片。",
                                "Could not output the palette image.",
                            )));
                        }
                    })
                    .detach();
                return Some(());
            }
            _ => return None,
        };
        if color.is_empty() {
            return None;
        }
        let w = self.parent;
        let mut cx = self.cx.clone();
        w.update(&mut cx, |_, w, cx| {
            crate::platform::copy_output(&color, w, cx)
        })
        .ok()
    }

    pub fn invoke(&self, op: &str, id: &str, value: &str) -> Option<bool> {
        if matches!(
            op,
            "copyPoint" | "copyValues" | "swatch" | "copyPalette" | "exportPalette"
        ) {
            return Some(self.inspect() && self.deliver(op, id, value).is_some());
        }
        if op == "hover" {
            self.hover(id == "1");
            return Some(true);
        }
        let result =
            self.model
                .borrow_mut()
                .apply(op, id, value, self.raster.borrow().as_deref())?;
        if result.save {
            pins::store_colors(&self.owner, &self.model.borrow());
        }
        if matches!(op, "beginSample" | "source" | "endSample")
            && let Some(d) = get(self.token)
            && let Some(c) = d.decoder.get()
        {
            c.state.borrow_mut().sampling = self.inspect();
            if self.inspect() {
                c.request_sample();
            } else {
                self.invalidate();
            }
        }
        match result.effect {
            Effect::Close => super::command(self.token, "stopSampling", "", ""),
            Effect::Blocked => {
                post(Event::Feedback(label(
                    "无法取样透明或被遮挡的像素。",
                    "Transparent or protected pixels cannot be sampled.",
                )));
            }
            Effect::Refresh => self.cluster(),
            Effect::Hide => {
                self.lens_pixel.set(None);
                post(Event::Lens(self.token));
            }
            Effect::Brief | Effect::Pin => {
                self.lens_pixel.set(Some(result.point));
                let epoch = self.lens_epoch.get().wrapping_add(1);
                self.lens_epoch.set(epoch);
                post(Event::Lens(self.token));
                if result.effect == Effect::Brief {
                    schedule(Event::ExpireLens(self.token, epoch), 850);
                }
            }
            Effect::None => {}
        }
        if op != "lens" && !result.save {
            post(Event::Update(self.token));
        }
        Some(true)
    }
    pub fn original(&self) -> bool {
        self.model.borrow().original
    }
    pub fn inspect(&self) -> bool {
        self.model.borrow().change.active
    }
    pub fn expire_lens(&self, epoch: u64) -> bool {
        epoch == self.lens_epoch.get() && self.lens_pixel.take().is_some()
    }
    pub fn lens(&self) -> Option<Point> {
        let pixel = self.lens_pixel.get()?;
        let (w, h) = self.raster.borrow().as_ref()?.size();
        let frame = pins::view(&self.owner)?.frame;
        Some(Point::new(
            frame.x + (pixel.x as f64 + 0.5) * frame.width / f64::from(w),
            frame.top() - (pixel.y as f64 + 0.5) * frame.height / f64::from(h),
        ))
    }
    pub fn project(&self, part: Part, s: &mut Snapshot) {
        s.detected = self.detected.get() == Some(true) && !s.editing;
        let model = self.model.borrow();
        let change = &model.change;
        if !change.active {
            return;
        }
        s.sampling = true;
        let raster = self.raster.borrow();
        let bitmap = raster.as_deref();
        s.ready = bitmap.is_some();
        s.choosing = change.choosing;
        s.selected = model.selected();
        s.revision = change.revision as u64;
        let prefs = change.settings;
        if part == Part::Body {
            if let Some(bitmap) = bitmap {
                let (w, h) = bitmap.size();
                s.width = w as i32;
                s.height = h as i32;
                if prefs.visible {
                    s.points = model.points().iter().copied().map(sample).collect();
                }
                let area = if change.choosing {
                    change.preview
                } else {
                    prefs.region
                };
                if prefs.automatic && area.width > 0. && area.height > 0. {
                    s.area = vec![area.x, area.y, area.width, area.height];
                }
            }
            return;
        }
        if !matches!(part, Part::Colors | Part::Lens) {
            return;
        }
        s.source = if model.original {
            label("原图", "Original")
        } else if s.effect == "gray" {
            label("灰度预览", "Grayscale preview")
        } else if s.effect == "proof" {
            label("ICC 预览", "ICC preview")
        } else {
            label("当前预览", "Preview")
        }
        .into();
        if part == Part::Lens {
            if let (Some(p), Some(bitmap)) = (self.lens_pixel.get(), bitmap) {
                for y in -5..=5 {
                    for x in -5..=5 {
                        s.cells.push(
                            bitmap
                                .at(Pixel {
                                    x: p.x + x,
                                    y: p.y + y,
                                })
                                .map(Rgb::hex)
                                .unwrap_or_default(),
                        );
                    }
                }
                if let Some(color) = bitmap.at(p) {
                    let [r, g, b] = color.0;
                    s.value = color.hex();
                    s.source.push_str(&format!(" · {r:3} {g:3} {b:3}"));
                }
            }
            return;
        }
        s.image = s.ready;
        s.automatic = prefs.automatic;
        s.visible = prefs.visible;
        s.labels = prefs.labels;
        s.original = model.original;
        s.format = model.format().into();
        s.swatch = -1;
        let mut usable = 0;
        for (index, p) in model.points().iter().copied().enumerate() {
            let color = bitmap.and_then(|b| b.at(p));
            if color.is_some() {
                if !s.automatic && index == s.selected {
                    s.swatch = usable;
                }
                usable += 1;
            }
            s.samples.push(Entry {
                point: sample(p),
                color: color.map(Rgb::hex).unwrap_or_default(),
                label: color.map(|c| c.label(model.rgb)).unwrap_or_default(),
            });
        }
        for color in self.swatches() {
            s.palette.push(color.hex());
            s.values.push(color.label(model.rgb));
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.cancel_palette();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_strip_checks_edits_independently_of_image_decode() {
        let mut change = Change {
            active: true,
            ..Default::default()
        };
        let colors = [Rgb([40, 60, 90]), Rgb([80, 100, 70])];
        let export = PaletteExport {
            decode: 7,
            colors: colors.to_vec(),
            labels: false,
        };
        assert!(export.current(7, &change, &colors));
        assert!(!export.current(7, &change, &[colors[1], colors[0]]));
        change.settings.labels = true;
        assert!(!export.current(7, &change, &colors));
        change.settings.labels = false;
        assert!(!export.current(8, &change, &colors));
        change.active = false;
        assert!(!export.current(7, &change, &colors));
    }
}
