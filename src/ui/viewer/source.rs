use super::{ImageViewer, TextViewer, Video, VideoOptions, Viewer};
use andthen::Content;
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
    Content(Content),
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
impl From<Content> for Source {
    fn from(content: Content) -> Self {
        Self::Content(content)
    }
}
impl From<SharedString> for Source {
    fn from(text: SharedString) -> Self {
        Self::Content(Content::Text(text.into()))
    }
}
impl From<String> for Source {
    fn from(text: String) -> Self {
        Self::Content(text.into())
    }
}
impl From<&str> for Source {
    fn from(text: &str) -> Self {
        Self::Content(text.into())
    }
}
impl From<&std::path::Path> for Source {
    fn from(path: &std::path::Path) -> Self {
        path.to_owned().into()
    }
}
impl From<PathBuf> for Source {
    fn from(path: PathBuf) -> Self {
        Self::Content(Content::Path(path))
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
            Err(view) => Viewer::View { view, tools: None },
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
                        let mut image = Arc::unwrap_or_clone(image);
                        image_processing::swap_red_blue(&mut image);
                        RenderImage::new([::image::Frame::new(image)])
                    })
                    .await;
                image_viewer(Arc::new(frame), cx)
            }
            Source::Content(Content::Text(text)) => {
                Viewer::Text(TextViewer::new(text.into(), false, cx).await)
            }
            Source::Content(content) => {
                let mime = content.mime();
                if let Content::Path(path) = &content
                    && mime.starts_with("video/")
                {
                    let options =
                        cx.update(|cx| cx.global::<crate::preferences::Preferences>().video);
                    video(path.clone(), options, cx)
                } else if mime.starts_with("text/") {
                    let markdown = matches!(mime, "text/markdown" | "text/x-markdown");
                    let Content::Text(text) =
                        cx.background_spawn(async move { content.read() }).await?
                    else {
                        anyhow::bail!("{}", t!("viewer.unreadable"));
                    };
                    Viewer::Text(TextViewer::new(text.into(), markdown, cx).await)
                } else {
                    let renderer = cx.update(|cx| cx.svg_renderer());
                    let frame = cx
                        .background_spawn(async move {
                            let image = load_image(content)?;
                            image.to_image_data(renderer)
                        })
                        .await?;
                    image_viewer(frame, cx)
                }
            }
        })
    }
}

fn load_image(content: Content) -> anyhow::Result<Image> {
    let unreadable = || anyhow::anyhow!("{}", t!("viewer.unreadable"));
    let Content::Image { bytes, mime } = content.read()? else {
        return Err(unreadable());
    };
    #[cfg(target_os = "macos")]
    if matches!(mime, "image/heic" | "image/heif") {
        let bytes = crate::platform::heic_tiff(&bytes).ok_or_else(unreadable)?;
        return Ok(Image::from_bytes(ImageFormat::Tiff, bytes));
    }
    let format = ImageFormat::from_mime_type(mime).ok_or_else(unreadable)?;
    Ok(Image::from_bytes(format, Arc::unwrap_or_clone(bytes)))
}

fn image_viewer(image: Arc<RenderImage>, cx: &mut AsyncApp) -> Viewer {
    Viewer::Image(cx.new(|_| ImageViewer::new(image)))
}
