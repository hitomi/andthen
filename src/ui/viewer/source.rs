use super::{ImageViewer, TextViewer, Video, VideoOptions, Viewer};
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::{path::PathBuf, sync::Arc};

pub enum Source {
    Viewer(Viewer),
    Video {
        path: PathBuf,
        options: VideoOptions,
    },
    Image(Arc<RenderImage>),
    Pixels(Arc<::image::RgbaImage>),
    Text(SharedString),
    File(PathBuf),
}

impl From<Arc<RenderImage>> for Source {
    fn from(image: Arc<RenderImage>) -> Self {
        Self::Image(image)
    }
}
impl From<::image::RgbaImage> for Source {
    fn from(image: ::image::RgbaImage) -> Self {
        Self::Pixels(Arc::new(image))
    }
}
impl From<Arc<::image::RgbaImage>> for Source {
    fn from(image: Arc<::image::RgbaImage>) -> Self {
        Self::Pixels(image)
    }
}
impl From<SharedString> for Source {
    fn from(text: SharedString) -> Self {
        Self::Text(text)
    }
}
impl From<String> for Source {
    fn from(text: String) -> Self {
        Self::Text(text.into())
    }
}
impl From<&str> for Source {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned().into())
    }
}
impl From<&std::path::Path> for Source {
    fn from(path: &std::path::Path) -> Self {
        Self::File(path.to_owned())
    }
}
impl From<PathBuf> for Source {
    fn from(path: PathBuf) -> Self {
        Self::File(path)
    }
}
impl<V: Render> From<Entity<V>> for Source {
    fn from(view: Entity<V>) -> Self {
        let view = AnyView::from(view);
        // Preserve the built-in controls and sizing for an existing viewer.
        let view = match view.downcast::<ImageViewer>() {
            Ok(image) => return Self::Viewer(Viewer::Image(image)),
            Err(view) => view,
        };
        Self::Viewer(match view.downcast::<Video>() {
            Ok(video) => Viewer::Video(video),
            Err(view) => Viewer::View(view),
        })
    }
}

impl From<Viewer> for Source {
    fn from(viewer: Viewer) -> Self {
        Self::Viewer(viewer)
    }
}
impl Source {
    pub async fn load(self, visible: bool, cx: &mut AsyncApp) -> anyhow::Result<Viewer> {
        let video = |path: PathBuf, playback, cx: &mut AsyncApp| {
            Viewer::Video(cx.new(|cx| Video::new(&path, playback, visible, cx)))
        };
        Ok(match self {
            Source::Viewer(Viewer::Video(existing)) => {
                let (path, options) = cx.update(|cx| existing.read(cx).source());
                video(path, options, cx)
            }
            Source::Viewer(viewer) => viewer,
            Source::Video { path, options } => video(path, options, cx),
            Source::Image(image) => image_viewer(image, cx),
            Source::Pixels(image) => {
                anyhow::ensure!(image.width() > 0 && image.height() > 0, "Empty image");
                let frame = cx
                    .background_executor()
                    .spawn(async move {
                        // GPUI stores BGRA, while the capture result is RGBA.
                        let mut image = Arc::unwrap_or_clone(image);
                        for pixel in image.pixels_mut() {
                            pixel.0.swap(0, 2);
                        }
                        RenderImage::new([::image::Frame::new(image)])
                    })
                    .await;
                image_viewer(Arc::new(frame), cx)
            }
            Source::Text(text) => Viewer::Text(cx.update(|cx| TextViewer::new(text, cx))),

            Source::File(path) => {
                let mime = mime_guess::from_path(&path).first_or_octet_stream();
                if mime.type_().as_str() == "video" {
                    let options =
                        cx.update(|cx| cx.global::<crate::preferences::Preferences>().video);
                    video(path, options, cx)
                } else if let Some(format) = ImageFormat::from_mime_type(mime.essence_str()) {
                    let renderer = cx.update(|cx| cx.svg_renderer());
                    let image = cx
                        .background_spawn(async move {
                            let data = std::fs::read(path)?;
                            let image = Image::from_bytes(format, data);
                            let frame = image.to_image_data(renderer)?;
                            Ok::<_, anyhow::Error>(frame)
                        })
                        .await?;
                    image_viewer(image, cx)
                } else if mime.type_().as_str() == "text" {
                    let text = cx
                        .background_executor()
                        .spawn(async move { std::fs::read_to_string(path) })
                        .await?;
                    Viewer::Text(cx.update(|cx| TextViewer::new(text.into(), cx)))
                } else {
                    anyhow::bail!("{}", t!("viewer.unreadable"));
                }
            }
        })
    }
}

fn image_viewer(image: Arc<RenderImage>, cx: &mut AsyncApp) -> Viewer {
    Viewer::Image(cx.new(|_| ImageViewer::new(image)))
}
