use super::*;
use metadata::SUFFIX;
use notify::Watcher;

impl Library<'_> {
    /// notify owns the callback thread, so it gets its own SQLite connection.
    pub fn watch(
        &self,
        changed: impl Fn(Result<()>) + Send + 'static,
    ) -> Result<notify::RecommendedWatcher> {
        let libraries = Libraries::open(self.local)?;
        let id = self.id;
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(library) = libraries.get(id) else {
                    return;
                };
                match event {
                    Ok(e) if e.need_rescan() || e.paths.is_empty() => {
                        changed(library.rescan().map(|_| ()))
                    }
                    Ok(e) if !e.kind.is_access() => {
                        for path in e.paths {
                            match library.refresh_path(&path) {
                                Ok(false) => {}
                                result => changed(result.map(|_| ())),
                            }
                        }
                    }
                    Err(error) => changed(Err(error.into())),
                    _ => {}
                }
            })?;
        watcher.watch(&self.root, notify::RecursiveMode::Recursive)?;
        Ok(watcher)
    }

    fn refresh_path(&self, full: &Path) -> Result<bool> {
        let path = full.strip_prefix(&self.root)?;
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            self.rescan()?;
            return Ok(true);
        };
        if index::ignored(name) {
            return Ok(false);
        }
        let path = if let Some(base) = name.strip_suffix(SUFFIX) {
            let Some(original) = base.strip_prefix('.') else {
                return Ok(false);
            };
            if original.is_empty() {
                return Ok(false);
            }
            path.with_file_name(original)
        } else {
            path.to_owned()
        };
        let key = path_key(&path)?;
        match self.inspect(&path) {
            Ok((_, info)) if info.is_dir() => {
                self.scan(&path, false)?;
            }
            Ok((_, info)) if info.is_file() => return self.refresh_file(&key, &info, true),
            Ok(_) => return Ok(false),
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                ensure!(self.online(), "Library offline");
                return self.remove_index(&key);
            }
            Err(e) => return Err(e),
        }
        Ok(true)
    }
}
