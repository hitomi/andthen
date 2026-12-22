//! The immediate card thumbnail stays visible while the selected picture
//! is decoded. A card change cancels Vision and invalidates all late work.
use super::*;
use andthen_application::input::ClipboardFrame;

#[derive(Default)]
pub(super) struct Photo {
    bitmap: Option<Arc<RenderImage>>,
    job: Option<Task<()>>,
}
impl Photo {
    pub(super) fn clear(&mut self, cx: &mut App) {
        self.job = None;
        if let Some(old) = self.bitmap.take() {
            cx.drop_image(old, None);
        }
    }
}

impl Quick {
    pub(super) fn history_photo(&self, body: Div) -> Div {
        if let Some(bitmap) = &self.photo.bitmap {
            return body.child(
                img(bitmap.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        }
        body.when_some(self.image.as_ref(), |d, i| d.child(picture(i)))
    }

    pub(super) fn load_photo(&mut self, data: &mut State, cx: &mut Context<Self>) {
        let Some(next) = data
            .preview
            .as_mut()
            .filter(|p| data.mode == "history" && p.kind == "image")
        else {
            self.photo.clear(cx);
            return;
        };
        let Some(token) = next.frame else {
            self.photo.clear(cx);
            return;
        };
        if let Some(old) = self
            .data
            .preview
            .as_ref()
            .filter(|p| p.frame == Some(token) && self.data.mode == "history")
        {
            next.issue.clone_from(&old.issue);
            next.qr = old.qr;
            return;
        }
        self.photo.clear(cx);
        self.photo.job = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(85))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let frame = ClipboardFrame::get(token).ok_or(-14)?;
                    let (pixels, masks) = frame.load_picture()?;
                    let bitmap = crate::platform::preview_pixels(&pixels, 1600, false)
                        .and_then(|p| image::RgbaImage::from_raw(p.width, p.height, p.bgra))
                        .ok_or(-602)?;
                    Ok::<_, i32>((frame, bitmap, Arc::from(pixels), masks.map(Arc::from)))
                })
                .await;
            let source = weak.update(cx, |this, cx| {
                let preview = this
                    .data
                    .preview
                    .as_mut()
                    .filter(|p| p.frame == Some(token))?;
                let (frame, bitmap, pixels, masks) = match result {
                    Ok(v) if v.0.pixels_current() => v,
                    failed => {
                        preview.issue = match failed.err() {
                            Some(-601) => tr(
                                "原件离线，请接回图片卷。",
                                "Reconnect the image volume to view the original.",
                            ),
                            Some(-602) => {
                                tr("无法预览这张图片。", "This image cannot be previewed.")
                            }
                            _ => tr(
                                "图片已变化，请重新选择。",
                                "This image changed. Select it again.",
                            ),
                        }
                        .into();
                        cx.notify();
                        return None;
                    }
                };
                this.photo.bitmap = Some(Arc::new(RenderImage::new([image::Frame::new(bitmap)])));
                cx.notify();
                Some((frame, pixels, masks))
            });
            let Ok(Some((frame, pixels, masks))) = source else {
                return;
            };
            if crate::recognition::probe_pixels(pixels, masks).await != Some(true) {
                return;
            }
            let _ = weak.update(cx, |this, cx| {
                let Some(preview) = this
                    .data
                    .preview
                    .as_mut()
                    .filter(|p| p.frame == Some(token))
                else {
                    return;
                };
                if frame.pixels_current() {
                    preview.qr = true;
                    cx.notify();
                }
            });
        }));
    }
}
