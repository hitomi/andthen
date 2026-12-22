//! Immutable media preparation on a blocking pool. Verify every attachment
//! before publishing any new image; never substitute a live source for a retry.
use super::*;
use crate::ai::{
    archive::EPOCH,
    submission::{self, MediaReply, MediaStep},
};
use andthen_core::intelligence::{attachments::RequestImage, source, wire};
use andthen_storage::documents::Catalog;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Prepared {
    pub journal: Journal,
    pub payload: Vec<u8>,
    pub proof: Option<Proof>,
}
impl Proof {
    pub(super) fn authorized(&self) -> bool {
        self.source.authorized(&self.usage)
    }

    pub fn verify(&self, catalog: &Catalog<'_>) -> Result<(), String> {
        let src = &self.source;
        // The catalog validated the final selection at admission. The
        // registration transaction checks its frozen versions again. A
        // background OCR refresh alone may not replace or invalidate it.
        if !self.authorized() {
            return Err(errors::input_changed(src.english));
        }
        if src.selection.is_some() {
            return Ok(());
        }
        let fields = source::Fields {
            primary: src.source.record.is_some(),
            has_text: src.text.is_some(),
            temporary_ocr: src.temporary,
            image: self.usage.contains("image"),
            ocr: self.usage.contains("ocr"),
            text: self.usage.contains("text"),
        };
        let images = src
            .images
            .iter()
            .map(|i| source::Image {
                linked: i.link.record.is_some(),
                has_id: i.id.is_some(),
            })
            .collect::<Vec<_>>();
        let result = source::verify(fields, &images, |query| {
            let image = src.images.get(query.image);
            let link = if query.primary {
                &src.source
            } else {
                &image?.link
            };
            let record = link.record.as_ref()?;
            let mut seen = source::Observation::default();
            catalog
                .browse(std::slice::from_ref(record), false, |_, row| {
                    #[derive(Deserialize)]
                    struct Row {
                        version: isize,
                        #[serde(rename = "imageID")]
                        image: Option<String>,
                        ocr: Option<String>,
                    }
                    let row_data: Row = serde_json::from_slice(row.body).map_err(|_| -2)?;
                    let same_markup = match image.and_then(|i| i.attachment.as_ref()) {
                        Some(Attachment::Stored(markup)) => row.markup == markup.as_deref(),
                        Some(Attachment::Selected(item)) => catalog
                            .read_revision(item.reference())?
                            .is_some_and(|proof| {
                                proof.current && proof.markup.as_deref() == row.markup
                            }),
                        _ => false,
                    };
                    let ocr = row_data.ocr.as_deref();
                    seen = source::Observation {
                        version: row_data.version,
                        expected: link.version.unwrap_or_default(),
                        found: true,
                        has_expected: link.version.is_some(),
                        has_image: row_data.image.is_some(),
                        same_image: row_data.image.as_deref()
                            == image.and_then(|i| i.id.as_deref()),
                        same_markup: !query.primary && same_markup,
                        has_ocr: ocr.is_some(),
                        same_text: ocr == src.text.as_deref(),
                        same_ocr: ocr == src.ocr.as_deref(),
                    };
                    Ok(())
                })
                .ok()?;
            Some(seen)
        });
        let en = src.english;
        match result.result {
            source::READY => Ok(()),
            source::STALE_IMAGE => {
                let title = &src.images[result.image].title;
                Err(if en {
                    format!("“{title}” changed or was removed. Select it again.")
                } else {
                    format!("「{title}」已更新或移除，请重新选择后发送。")
                })
            }
            source::STALE_OCR => Err(t(
                en,
                "识别文字已更新，请重新选择图片并核对文字。",
                "Recognized text changed. Select the image again and check the text.",
            )
            .into()),
            _ => Err(t(
                en,
                "来源图片已更新或移除，请重新选择后发送。",
                "Source image changed or was removed. Select it again.",
            )
            .into()),
        }
    }
}

impl Admission {
    pub(super) fn prepare(
        mut self,
        system: &dyn System,
        cancel: &AtomicBool,
    ) -> Result<Prepared, String> {
        let en = self.journal.english;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| String::new())?
            .as_secs_f64();
        let history = self
            .history
            .iter()
            .flat_map(|r| &r.prompt.images)
            .collect::<Vec<_>>();
        let prior = history.len();
        let mut ids = vec![String::new()];
        let mut table = HashMap::new();
        let mut rows: Vec<_> = history
            .iter()
            .copied()
            .chain(&self.turn.prompt.images)
            .enumerate()
            .map(|(i, image)| {
                let source = image.id.as_ref().map_or(0, |id| {
                    *table.entry(id.clone()).or_insert_with(|| {
                        ids.push(id.clone());
                        ids.len() - 1
                    })
                });
                RequestImage {
                    source,
                    inline_bytes: i >= prior
                        && self
                            .guard
                            .as_ref()
                            .and_then(|g| g.source.images.get(i - prior))
                            .is_some_and(|im| im.inline),
                    action: 0,
                    snapshot: 0,
                }
            })
            .collect();
        let mut snapshots = vec![Vec::new(); rows.len()];
        let mut order = Vec::new();
        let mut failure = None;
        // Conversion can outlive the source. Recheck before borrowing the
        // next image and again under the volume writer, before any append.
        let allowed = || {
            !cancel.load(Ordering::Acquire)
                && self.access.valid()
                && self.guard.as_ref().is_none_or(Proof::authorized)
        };
        let valid = submission::prepare(&mut rows, prior, |step, index, snapshot, source| {
            if !allowed() {
                return MediaReply::default();
            }
            let mut reply = MediaReply {
                source,
                ok: true,
                converted: false,
            };
            match step {
                MediaStep::Load => {
                    let image = if index < prior {
                        history[index]
                    } else {
                        &self.turn.prompt.images[index - prior]
                    };
                    let incoming = index.checked_sub(prior).filter(|&i| {
                        self.guard
                            .as_ref()
                            .and_then(|s| s.source.images.get(i))
                            .is_some_and(|im| im.inline)
                    });
                    let bytes = if let Some(i) = incoming {
                        match self
                            .guard
                            .as_ref()
                            .and_then(|g| g.source.images.get(i))
                            .and_then(|m| m.attachment.as_ref())
                        {
                            Some(Attachment::Selected(item)) => {
                                item.session_image().map(|image| image.pixels.to_vec())
                            }
                            Some(Attachment::Native(slot)) => system.inline(*slot),
                            _ => system.inline(i),
                        }
                    } else {
                        image
                            .id
                            .as_ref()
                            .and_then(|id| self.store.image(id).ok().flatten())
                    };
                    let Some(bytes) = bytes else {
                        let title = &image.title;
                        failure = Some(if en {
                            format!(
                                "“{title}” is offline or missing. Reconnect the volume or reduce the context."
                            )
                        } else {
                            format!(
                                "「{title}」原图缺失或离线。请接回图片卷、移除此图或缩小上下文。"
                            )
                        });
                        return MediaReply::default();
                    };
                    snapshots[snapshot] = match system.convert(&bytes) {
                        Ok(None) => bytes,
                        Ok(Some(output)) => {
                            reply.converted = true;
                            output
                        }
                        Err(reason) => {
                            failure = Some(format!("{} · {reason}", image.title));
                            return MediaReply::default();
                        }
                    };
                }
                MediaStep::Write => {
                    match self
                        .store
                        .put_chat_image(&snapshots[snapshot], now, allowed)
                    {
                        Ok(id) => {
                            reply.source = ids.len();
                            ids.push(id);
                        }
                        Err(_) => {
                            failure = Some(
                                t(
                                    en,
                                    "未能保存图片，请检查资料库与可用空间。",
                                    "Could not save the image. Check storage and free space.",
                                )
                                .into(),
                            );
                            reply.ok = false;
                        }
                    }
                }
                MediaStep::BindPrompt | MediaStep::BindHistory => {
                    order.push(snapshot);
                    if step == MediaStep::BindPrompt {
                        self.turn.prompt.images[index - prior].id = Some(ids[source].clone());
                    }
                }
            }
            reply
        });
        if !allowed() {
            return Err(errors::input_changed(en));
        }
        if !valid {
            return Err(failure.unwrap_or_else(|| {
                t(
                    en,
                    "历史图片缺少原件标识，请缩小上下文。",
                    "A historical image is missing. Reduce the context.",
                )
                .into()
            }));
        }
        let exchanges: Vec<_> = self
            .history
            .iter()
            .map(AsRef::as_ref)
            .chain(std::iter::once(&self.turn))
            .map(|row| wire::Exchange {
                before: &row.prompt.before,
                after: &row.prompt.after,
                answer: &row.answer,
                image_count: row.prompt.images.len(),
            })
            .collect();
        let images: Vec<_> = order.iter().map(|&i| snapshots[i].as_slice()).collect();
        let payload = wire::encode(
            self.turn.target["model"]["name"]
                .as_str()
                .ok_or_else(String::new)?,
            self.turn.target["directAnswer"] == true,
            &exchanges,
            &images,
        )
        .ok_or_else(|| errors::response(400, false, en))?;
        self.turn.created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| String::new())?
            .as_secs_f64()
            - EPOCH;
        self.journal.turns.push(Arc::new(self.turn));
        Ok(Prepared {
            journal: self.journal,
            payload,
            proof: self.guard,
        })
    }
}
