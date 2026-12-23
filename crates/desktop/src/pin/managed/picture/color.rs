use super::*;
use gpui::{PathPromptOptions, RenderImage};
use std::{path::Path, sync::Arc, time::Duration};

#[derive(Default)]
pub(super) struct Preview {
    busy: Cell<bool>,
    generation: Cell<u64>,
    paths: RefCell<Vec<String>>,
    monitor: RefCell<Option<Task<()>>>,
    samples: RefCell<Option<Pixels>>,
}
struct Pixels {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}
struct Frame {
    display: Arc<RenderImage>,
    thumbnail: Vec<u8>,
    samples: Option<Pixels>,
    fallback: bool,
}

#[cfg(any(target_os = "macos", test))]
fn unpack(data: &[u8], width: u32, height: u32, stride: usize) -> Option<Pixels> {
    let row = width as usize * 4;
    if !(1..=16384).contains(&width)
        || !(1..=16384).contains(&height)
        || u64::from(width) * u64::from(height) > 134217728
        || stride < row
        || stride.checked_mul(height as usize)? != data.len()
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(row * height as usize);
    for line in data.chunks_exact(stride) {
        bytes.extend_from_slice(&line[..row]);
    }
    Some(Pixels {
        bytes,
        width,
        height,
    })
}

#[cfg(target_os = "macos")]
fn convert(port: Port, png: &[u8], effect: Option<&str>) -> Option<Pixels> {
    extern "C" fn store(
        context: *mut c_void,
        width: u32,
        height: u32,
        stride: usize,
        bytes: BytesRef,
    ) {
        // SAFETY: the synchronous adapter lends the vImage buffer only until return.
        let Some(data) = (unsafe { bytes.read() }) else {
            return;
        };
        // SAFETY: context is a unique stack slot valid until convert returns.
        unsafe { *context.cast::<Option<Pixels>>() = unpack(data, width, height, stride) }
    }
    let mut out = None;
    let (mode, profile) = match effect {
        Some("gray") => (1, Vec::new()),
        Some(p) => (2, profiles::read(Path::new(p))?),
        None => (0, Vec::new()),
    };
    crate::platform::macos::library::with_image(png, |image| {
        (port.convert)(
            image,
            mode,
            BytesRef::of(&profile),
            std::ptr::from_mut(&mut out).cast(),
            store,
        )
    })?;
    out
}
#[cfg(windows)]
fn convert(port: Port, png: &[u8], effect: Option<&str>) -> Option<Pixels> {
    let pixels = port.decode(png, effect)?;
    Some(Pixels {
        width: pixels.width(),
        height: pixels.height(),
        bytes: pixels.into_raw(),
    })
}
/// Use the full-size sRGB composite. Grayscale and print proofing only
/// affect the display and must not change an exported image.
pub(super) fn composite(port: Port, bytes: &[u8]) -> Option<image::RgbaImage> {
    let pixels = convert(port, bytes, None)?;
    image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.bytes)
}

fn frame(
    port: Port,
    png: &[u8],
    effect: Option<&str>,
    sampling: bool,
    original: bool,
) -> Option<Frame> {
    let (pixels, fallback) = match convert(port, png, effect) {
        Some(p) => (p, false),
        None if effect.is_some() => (convert(port, png, None)?, true),
        None => return None,
    };
    let samples = if !sampling {
        None
    } else if original && effect.is_some() && !fallback {
        Some(convert(port, png, None)?)
    } else {
        Some(Pixels {
            width: pixels.width,
            height: pixels.height,
            bytes: pixels.bytes.clone(),
        })
    };
    let mut image = image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.bytes)?;
    let mut out = std::io::Cursor::new(Vec::new());
    let scale = (112.0 / f64::from(pixels.width))
        .min(88.0 / f64::from(pixels.height))
        .min(1.);
    let scaled = |n: u32| (f64::from(n) * scale).round().max(1.) as u32;
    image::imageops::thumbnail(&image, scaled(pixels.width), scaled(pixels.height))
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    for p in image.pixels_mut() {
        p.0.swap(0, 2)
    }
    Some(Frame {
        display: Arc::new(RenderImage::new([image::Frame::new(image)])),
        thumbnail: out.into_inner(),
        samples,
        fallback,
    })
}

fn name(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

impl Decoder {
    pub(in crate::pin::managed) fn sample_source(
        &self,
        _original: bool,
    ) -> Option<sampling::Source> {
        if self.color.busy.get() || !self.preview_current() {
            return None;
        }
        let source = pins::original(&self.owner)?;
        let pixels = self.color.samples.take()?;
        Some(sampling::Source {
            bytes: pixels.bytes.into(),
            rgba: Some((pixels.width, pixels.height)),
            gray: false,
            markup: source.markup(),
        })
    }

    pub(super) fn render(&self) {
        self.sampling.invalidate();
        self.color.samples.take();
        let epoch = self.color.generation.get().wrapping_add(1);
        self.color.generation.set(epoch);
        // Serial per window. Ignore obsolete conversions and retain at most one
        // pending request even while a previous color conversion is running.
        if !self.preview_current() || self.color.busy.replace(true) {
            return;
        }
        let Some(source) = pins::original(&self.owner) else {
            self.color.busy.set(false);
            return;
        };
        let effect = pins::effect(&self.owner);
        let (port, token, sampling) = (self.port, self.token, self.inspect());
        let original = self.sampling.original();
        self.cx
            .spawn(async move |cx| {
                let render_effect = effect.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        frame(
                            port,
                            &source.pixels(),
                            render_effect.as_deref(),
                            sampling,
                            original,
                        )
                    })
                    .await;
                let Some(d) = get(token) else { return };
                let Some(c) = d.decoder.get() else { return };
                c.color.busy.set(false);
                // A gesture may have started during color conversion.
                // Await its checkpoint or rollback before exposing any pixels.
                if !c.preview_current() {
                    return;
                }
                if c.color.generation.get() != epoch || (!sampling && c.inspect()) {
                    c.render();
                    return;
                }
                let Some(frame) = result else {
                    if pins::awaiting_frame(&d.owner) {
                        // Reject the pending handoff. The saved capture remains
                        // available in its original editor for a retry.
                        crate::overlay::close(token);
                        return;
                    }
                    let mut state = c.state.borrow_mut();
                    state.ready = false;
                    state.image = false;
                    state.issue = label("图像解码失败。", "Image decoding failed.").into();
                    post(Event::Update(token));
                    return;
                };
                let effect = if frame.fallback {
                    pins::set_effect(&c.owner, None);
                    post(Event::Feedback(label(
                        "无法使用目标色彩配置，已恢复原色。",
                        "Profile unavailable. Restored original colors.",
                    )));
                    None
                } else {
                    effect
                };
                let mut state = c.state.borrow_mut();
                state.image = true;
                state.ready = true;
                state.issue.clear();
                state.effect = match effect.as_deref() {
                    None => "original",
                    Some("gray") => "gray",
                    _ => "proof",
                }
                .into();
                let profile = effect.filter(|p| p != "gray");
                state.profile = profile.as_deref().map(name).unwrap_or_default();
                drop(state);
                c.watch(profile);
                crate::raster::put(token, 0, frame.display);
                pins::thumbnail(&d.owner, &frame.thumbnail);
                if c.inspect() {
                    c.color.samples.replace(frame.samples);
                    c.sampling.reload()
                }
                post(Event::Reload);
                post(Event::Update(token));
            })
            .detach();
    }
    fn watch(&self, profile: Option<String>) {
        self.color.monitor.take();
        let Some(path) = profile else { return };
        let token = self.token;
        self.color
            .monitor
            .replace(Some(self.cx.spawn(async move |cx| {
                let mut last = None;
                loop {
                    let target = path.clone();
                    let stamp =
                        cx.background_executor()
                            .spawn(async move {
                                std::fs::metadata(target).and_then(|m| m.modified()).ok()
                            })
                            .await;
                    if stamp.is_none() || last.is_some() && stamp != last {
                        if let Some(d) = get(token)
                            && let Some(c) = d.decoder.get()
                        {
                            c.render()
                        }
                        break;
                    }
                    last = stamp;
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                }
            })));
    }
    pub(in crate::pin::managed) fn profiles(&self) {
        let (token, port) = (self.token, self.port);
        self.cx
            .spawn(async move |cx| {
                let paths = cx
                    .background_executor()
                    .spawn(async move { port.profiles() })
                    .await;
                if let Some(d) = get(token)
                    && let Some(c) = d.decoder.get()
                {
                    c.state.borrow_mut().profiles = paths.iter().map(|p| name(p)).collect();
                    c.color.paths.replace(paths);
                    post(Event::Update(token));
                }
            })
            .detach()
    }
    pub(super) fn effect(&self, op: &str, id: &str) -> bool {
        let key = if op == "gray" {
            if self.state.borrow().effect == "gray" {
                "original"
            } else {
                "gray"
            }
        } else {
            id
        };
        match key {
            "original" => pins::set_effect(&self.owner, None),
            "gray" => pins::set_effect(&self.owner, Some("gray")),
            "browse" => {
                let token = self.token;
                let generation = self.color.generation.get();
                self.cx
                    .spawn(async move |cx| {
                        let paths = cx.update(|cx| {
                            cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some(label("选择 ICC 配置", "Choose ICC profile").into()),
                            })
                        });
                        if let Ok(Ok(Some(paths))) = paths.await
                            && let Some(path) = paths.first().and_then(|p| p.to_str())
                            && let Some(d) = get(token)
                            && let Some(c) = d.decoder.get()
                            && c.color.generation.get() == generation
                        {
                            if !Path::new(path).extension().is_some_and(|ext| {
                                ext.eq_ignore_ascii_case("icc") || ext.eq_ignore_ascii_case("icm")
                            }) {
                                post(Event::Feedback(label(
                                    "请选择 ICC 或 ICM 配置。",
                                    "Choose an ICC or ICM profile.",
                                )));
                                return;
                            }
                            pins::set_effect(&c.owner, Some(path));
                            c.render();
                        }
                    })
                    .detach();
                return true;
            }
            _ => {
                let Ok(index) = key.parse::<usize>() else {
                    return false;
                };
                let paths = self.color.paths.borrow();
                let Some(path) = paths.get(index) else {
                    return false;
                };
                pins::set_effect(&self.owner, Some(path))
            }
        }
        self.render();
        true
    }
    pub(in crate::pin::managed) fn request_sample(&self) {
        self.render();
    }
    pub(super) fn clear_samples(&self) {
        self.color.samples.take();
    }
}

#[cfg(test)]
mod tests {
    use super::unpack;
    #[test]
    fn straight_alpha_rows_keep_color_without_alignment_bytes() {
        let data = [23, 87, 55, 1, 255, 255, 44, 91, 224, 0, 255, 255];
        let pixels = unpack(&data, 1, 2, 6).unwrap();
        assert_eq!(pixels.bytes, [23, 87, 55, 1, 44, 91, 224, 0]);
        assert!(unpack(&data, 2, 2, 6).is_none());
        assert!(unpack(&data, 1, 3, 6).is_none());
        assert!(unpack(&data, 1, 2, usize::MAX).is_none());
    }
}
