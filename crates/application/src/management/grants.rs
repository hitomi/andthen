//! Each storage command holds its own file and directory selections across
//! asynchronous reviews. Verify the same objects again before publication.
use super::{Reply, Services};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::Arc,
};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Grant;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::Grant;

#[derive(Default)]
pub struct Selections {
    english: bool,
    folder: RefCell<Option<Arc<Grant>>>,
    file: RefCell<Option<Arc<Grant>>>,
}

impl Selections {
    pub fn new(english: bool) -> Self {
        Self {
            english,
            ..Default::default()
        }
    }
    fn stale(&self) -> Reply {
        Reply::failure(if self.english {
            "File or folder changed. Select it again."
        } else {
            "文件或文件夹已变化，请重新选择。"
        })
    }
    fn slot(&self, folder: bool) -> &RefCell<Option<Arc<Grant>>> {
        if folder { &self.folder } else { &self.file }
    }
    pub fn clear(&self) {
        self.file.take();
        self.folder.take();
    }
    pub async fn choose(&self, port: &impl Services, path: PathBuf, folder: bool) -> Reply {
        self.slot(folder).take();
        let Some(grant) = port.background(move || Grant::open(path, folder)).await else {
            return self.stale();
        };
        let path = grant.path.to_string_lossy().into_owned();
        self.slot(folder).replace(Some(Arc::new(grant)));
        Reply::selected(path)
    }
    pub async fn check(&self, port: &impl Services, folder: bool, path: String) -> Reply {
        let selected = self.slot(folder).borrow().clone();
        let Some(selected) = selected else {
            return if !folder && !path.is_empty() {
                self.choose(port, path.into(), false).await
            } else {
                self.stale()
            };
        };
        if (!path.is_empty() && Path::new(&path) != selected.path)
            || !port
                .background({
                    let selected = selected.clone();
                    move || selected.valid()
                })
                .await
        {
            return self.stale();
        }
        Reply::selected(selected.path.to_string_lossy().into_owned())
    }
    pub async fn restore(&self, port: &impl Services) -> Reply {
        let file = self.file.borrow().clone();
        let folder = self.folder.borrow().clone();
        if port
            .background(move || {
                file.is_some_and(|g| g.valid()) && folder.is_some_and(|g| g.valid())
            })
            .await
        {
            Reply::default()
        } else {
            self.stale()
        }
    }
}
