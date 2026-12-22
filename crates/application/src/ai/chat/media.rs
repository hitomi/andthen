//! A frozen list of image references outlives its UI frame. Read the originals
//! under the Rust catalog lease, then release it before entering ImageIO.
use super::*;
use andthen_storage::live::Live;

pub(in crate::ai) struct Batch {
    store: Arc<Live>,
    rows: Vec<(String, Option<String>)>,
    native: std::collections::HashMap<usize, usize>,
    english: bool,
}

fn unavailable(store: &Live, id: &str, en: bool) -> String {
    let volumes = store
        .read(|db, _| {
            db.volume_locations(id)?
                .iter()
                .map(|key| db.metadata(key).map(|v| v.number))
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap_or_default();
    if volumes.is_empty() {
        return if en {
            "Original Missing"
        } else {
            "原图缺失"
        }
        .to_owned();
    }
    let numbers = volumes
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(if en { ", " } else { "、" });
    if en {
        format!("Offline · Volume {numbers}")
    } else {
        format!("离线 · 卷 {numbers}")
    }
}

impl Batch {
    pub(in crate::ai) fn render(
        &self,
        mut thumbnail: impl FnMut(usize, Option<&[u8]>) -> Option<Option<Arc<[u8]>>>,
    ) -> Option<Pictures> {
        let mut output = Vec::with_capacity(self.rows.len());
        for (index, (label, digest)) in self.rows.iter().enumerate() {
            let mut title = label.clone();
            let png = if let Some(id) = digest {
                if let Ok(Some(bytes)) = self.store.image(id) {
                    thumbnail(index, Some(&bytes))?
                } else {
                    title.push_str(" · ");
                    title.push_str(&unavailable(&self.store, id, self.english));
                    None
                }
            } else {
                thumbnail(*self.native.get(&index).unwrap_or(&index), None)?
            };
            output.push(Picture::new(title, png))
        }
        Some(Pictures(output))
    }
}

impl Batch {
    pub(in crate::ai) fn freeze(session: &Session, store: Arc<Live>, english: bool) -> Self {
        let journal = session.journal.borrow();
        let mut native = std::collections::HashMap::new();
        let rows = if journal.is_none()
            && let Some(batch) = session.batch.borrow().as_ref()
        {
            batch
                .rows
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    if let Some(crate::ai::delivery::Attachment::Native(slot)) = row.attachment {
                        native.insert(index, slot);
                    }
                    (row.title.clone(), row.id.clone())
                })
                .collect()
        } else {
            journal
                .iter()
                .flat_map(|j| &j.turns)
                .flat_map(|turn| &turn.prompt.images)
                .map(|image| (image.title.clone(), image.id.clone()))
                .collect()
        };
        Self {
            native,
            store,
            rows,
            english,
        }
    }
    pub(in crate::ai) fn labels(&self) -> Vec<Picture> {
        self.rows
            .iter()
            .map(|(title, _)| Picture::new(title.clone(), None))
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_read_precedes_imageio_and_releases_the_store_before_rendering() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let store = Live::open(&root, false, 4096).unwrap();
        let id = store.put_image(b"pixels", 1_000_000_000.).unwrap();
        let batch = Batch {
            native: Default::default(),
            store: store.clone(),
            english: false,
            rows: vec![
                ("原图".into(), Some(id)),
                ("草稿".into(), None),
                ("失联".into(), Some("a".repeat(64))),
            ],
        };
        let output = batch
            .render(|index, bytes| {
                if index == 0 {
                    assert_eq!(bytes, Some(b"pixels".as_slice()));
                } else {
                    assert_eq!(index, 1);
                    assert!(bytes.is_none());
                }
                assert!(store.read(|_, _| Ok(())).is_ok());
                Some(Some(Arc::from([index as u8])))
            })
            .unwrap();
        assert_eq!(output.0.len(), 3);
        assert_eq!(output.0[0].png.as_deref(), Some([0].as_slice()));
        assert_eq!(output.0[2].title, "失联 · 原图缺失");
        assert!(batch.render(|_, _| None).is_none());
        drop(batch);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
