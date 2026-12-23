//! Serialized local-library interaction. The desktop sends gestures and
//! supplies native dialogs and output. Navigation, selection, paging and
//! drafts always belong to the active application library.
use super::*;
use crate::platform::{ReadError, Sequence};
use andthen_core::browse::navigation::{Mode, Section};
use uuid::Uuid;

pub trait Surface {
    fn active(&self) -> bool;
    fn render(&self, mode: Option<Mode>);
    fn index(&self, job: crate::input::monitor::Recognition);
    fn warn(&self, text: &'static str);
}

impl Session {
    pub fn section(&self) -> &str {
        self.application().library.section()
    }
    fn label(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.english() { en } else { zh }
    }
    fn error(&self, port: &impl Surface, error: Error) {
        port.warn(match error {
            Error::Offline => self.label(
                "图片卷离线，请接回原件。",
                "Image volume offline. Reconnect the original.",
            ),
            Error::Invalid => self.label("无法读取这项内容。", "This item could not be read."),
            _ => self.label(
                "资料库操作失败，请检查目录、可用空间和文件权限。",
                "Library operation failed. Check the folder, free space and permissions.",
            ),
        });
    }
    fn reload(&mut self, port: &impl Surface) {
        if port.active() {
            port.render(
                (!matches!(self.section(), "followUps" | "storage")).then_some(Mode::Refresh),
            );
        }
    }
    fn inserted(&self, id: &str, image: bool) {
        if self.section() == "followUps" {
            return;
        }
        let section = match self.section() {
            "images" if image => Section::Images,
            "clipboard" => Section::Clipboard,
            _ => Section::Library,
        };
        self.application()
            .visit_library(section, Uuid::parse_str(id).ok());
    }

    /// Capture both grants before the native read. The original image may
    /// further narrow recognition, independently of this explicit save.
    pub async fn clipboard(
        &mut self,
        expected: std::result::Result<Sequence, ReadError>,
        read: impl Future<Output = std::result::Result<crate::input::output::NativeRead, ReadError>>,
        current: impl FnOnce() -> std::result::Result<Sequence, ReadError>,
        port: &impl Surface,
    ) -> std::result::Result<(), ReadError> {
        let generation = expected?;
        let app = self.application();
        let access = app.tasks.history_access();
        let recognition = app.tasks.recognition_grant();
        if !port.active() || !access.valid() || app.tasks.check_open().is_err() {
            return Err(ReadError::Unavailable);
        }
        let input = read.await?;
        if generation != current()? || !port.active() || !access.valid() {
            return Err(ReadError::Changed);
        }
        let (item, original) = input
            .verified(app, generation.0 as i64)
            .map_err(|_| ReadError::Unsupported)?;
        if !original
            .iter()
            .all(|grant| grant.allows(crate::content::Permission::Save))
        {
            return Err(ReadError::Unsupported);
        }
        let origin = app
            .clipboard(generation.0 as i64)
            .identity(generation.0 as i64);
        let image = matches!(item, crate::input::monitor::NativeSnapshot::Image { .. });
        let uses = original.clone();
        match self
            .run(move |db| db.publish_snapshot(item, origin, access, uses))
            .await
        {
            Ok(publication::Saved { id, scan }) => {
                // The synchronous handoff captures the current vision grant.
                // Neither an old board nor a grant renewed during I/O can
                // authorize a scan of the newly saved version.
                if let Some(scan) = scan
                    && recognition.valid()
                    && original.iter().all(|grant| {
                        grant.can_recognize() && grant.allows(crate::content::Permission::Save)
                    })
                    && app.tasks.check_open().is_ok()
                {
                    port.index(scan);
                }
                if port.active() {
                    self.inserted(&id, image);
                }
                self.reload(port);
            }
            Err(error) => self.error(port, error),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BrowserCommand, BrowserEffect, Command, editor,
        library::Decision,
        local::tests::{Root, png},
    };

    fn attach(root: &Root, trial: bool) -> Session {
        let settings = root.0.join("Options");
        let library = Library::open(&root.0.join("Library")).unwrap();
        let profile = crate::preferences::Profile::open(&settings);
        Session::attach(
            crate::startup::Catalog {
                library,
                settings,
                trial,
            },
            profile,
        )
        .unwrap()
    }

    #[test]
    fn trial_session_cannot_publish_a_durable_switch() {
        let root = Root::new();
        let mut browser = attach(&root, true);
        assert!(browser.bind_desktop(false, |_, _| true, |_| false));
        assert!(crate::workspace::DesktopWorkspace::is_trial());
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        assert!(matches!(
            rt.block_on(browser.switch("other", || true)),
            Err(Error::Unavailable)
        ));
        assert!(!root.0.join("Options/SelectedLibrary").exists());
    }

    #[test]
    fn local_browser_binds_one_store_and_retires_script_tickets_on_switch() {
        use crate::{ai::service::Book, workspace::DesktopWorkspace as Desktop};
        use std::{rc::Rc, sync::Arc};
        let a = Root::new();
        let b = Root::new();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut browser = attach(&a, false);
        use andthen_core::input::shortcuts::workspace::Exit;
        let exit = |action| action == Exit::Confirm as i32 || action == Exit::FlushPins as i32;
        assert!(browser.bind_desktop(false, |_, _| true, exit));
        assert!(!browser.bind_desktop(false, |_, _| true, |_| false));
        let app = browser.application();
        let db = rt
            .block_on(browser.run(|library| Ok(library.store())))
            .unwrap();
        assert!(Arc::ptr_eq(&db, &Desktop::store().unwrap()));
        assert!(Rc::ptr_eq(&app.editor(), &Desktop::editor().unwrap()));
        assert!(Rc::ptr_eq(
            &app.conversations,
            &Desktop::conversations().unwrap()
        ));
        assert!(Rc::ptr_eq(
            &app.editor().services().unwrap(),
            &Book::desktop().unwrap()
        ));
        let menu = editor::menu::Projection::active_scripts();
        assert!(!menu.chooser(false).is_empty());
        let worker = Desktop::worker_token().unwrap();
        assert!(Arc::ptr_eq(
            &crate::workspace::CatalogSession::resolve(worker).unwrap(),
            &db
        ));
        let selection = app
            .tasks
            .temporary("跨库不可用", crate::content::Origin::Operation);
        std::fs::create_dir_all(&b.0).unwrap();
        let restored = crate::management::tests::restore_bound(&app.management, &b.0);
        let expected = app.management.restored_store(&restored).unwrap();
        let old = Desktop::generation().unwrap();
        assert!(
            rt.block_on(browser.switch("/unverified-restore", || true))
                .is_err()
        );
        assert_eq!(Desktop::generation(), Some(old));
        // If permission is withdrawn between checking and publication the
        // current catalog, worker and durable selection must all survive.
        let allowed = std::cell::Cell::new(true);
        assert!(
            rt.block_on(browser.switch(&restored, || allowed.replace(false)))
                .is_err()
        );
        assert_eq!(Desktop::generation(), Some(old));
        assert_eq!(Desktop::worker_token(), Some(worker));
        assert!(Arc::ptr_eq(&db, &Desktop::store().unwrap()));
        assert!(!a.0.join("Options/SelectedLibrary").exists());
        rt.block_on(browser.switch(&restored, || true)).unwrap();
        assert!(!browser.bind_desktop(false, |_, _| true, exit));
        assert_ne!(Desktop::generation(), Some(old));
        assert_eq!(
            std::fs::read_to_string(a.0.join("Options/SelectedLibrary")).unwrap(),
            restored
        );
        assert!(Arc::ptr_eq(&expected, &Desktop::store().unwrap()));
        assert!(!Arc::ptr_eq(&db, &Desktop::store().unwrap()));
        assert!(crate::workspace::CatalogSession::resolve(worker).is_none());
        assert_ne!(Desktop::worker_token(), Some(worker));
        assert!(menu.chooser(false).is_empty());
        let current = Desktop::application().unwrap();
        assert!(current.tasks.bind(selection).is_err());
        let fresh = current
            .tasks
            .temporary("本库可用", crate::content::Origin::Operation);
        assert!(current.tasks.bind(fresh).is_ok());
        drop(browser);
        assert!(Desktop::application().is_none());
        editor::menu::Projection::refresh_local();
    }

    #[test]
    fn local_editor_retains_drafts_and_confirms_interrupted_runs() {
        let root = Root::new();
        let open = || {
            let live = andthen_storage::live::Live::open(&root.0, false, 4 << 30).unwrap();
            let app = crate::workspace::Application::new(live);
            let editor = app.editor();
            assert!(std::rc::Rc::ptr_eq(&editor, &app.editor()));
            assert!(editor.prepare_local(false));
            editor
        };
        let editor = open();
        let edit = |op, id: &str, value: &str| {
            editor.edit_local(Command { op, id, value }, |_, _| panic!())
        };
        edit("action.newScript", "", "");
        let id = editor.view().id;
        edit("action.name", &id, "本地操作");
        edit("action.body", &id, "return input.trim()");
        editor.blur_local();
        assert!(!editor.leave_local(|_| Decision::Cancel as i32));
        assert!(editor.view().dirty);
        assert!(editor.leave_local(|_| Decision::Accept as i32));
        assert!(!editor.view().dirty);
        editor::fixture::bind(&editor);
        let pending = edit("action.run", &id, "{}").unwrap();
        assert!(editor.interrupts_local(None));
        assert!(!editor.interrupts_local(Some(Command {
            op: "action.select",
            id: &id,
            value: ""
        })));
        editor.reset_local();
        editor::fixture::drive();
        assert!(
            !crate::workspace::jobs::runtime()
                .unwrap()
                .block_on(editor.observe(pending))
        );
        editor::fixture::drain();
        drop(editor);
        assert!(
            open()
                .view()
                .items
                .iter()
                .any(|action| action.id == id && action.title == "本地操作")
        );
    }

    #[test]
    fn import_reuses_clean_pixels_and_page_refresh_drops_stale_focus() {
        let root = Root::new();
        let db = Library::open(&root.0).unwrap();
        let input = root.0.join("测试.png");
        let mut data = png();
        data.extend_from_slice(b"not part of the image");
        std::fs::write(&input, data).unwrap();
        let app = std::rc::Rc::new(crate::workspace::Application::new(db.store()));
        let _desktop = crate::workspace::DesktopWorkspace::adopt(
            app.clone(),
            root.0.clone(),
            false,
            |_, _| true,
            |_| false,
        )
        .unwrap();
        let mut batch = crate::pages::delivery::media::Import::begin(false).unwrap();
        let file = batch.prepare(input);
        let saved = batch.accept(file.publish_png()).unwrap();
        let id = saved.id.to_string().to_ascii_uppercase();
        assert_eq!(batch.finish().unwrap().0, Some(saved.id));
        assert!(matches!(db.content(&id),Ok(ClipboardContent::Png(b)) if b == png()));

        let browser = Session::default();
        browser.application().visit_library(Section::Notes, None);
        browser.inserted(&id, true);
        assert_eq!(browser.section(), "library");
        let library = &browser.application().library;
        crate::local::tests::read(library, &db, Mode::Refresh);
        assert_eq!(
            library.selection().focus,
            Some(Uuid::parse_str(&id).unwrap())
        );
        let browse = |cmd| {
            let job = BrowserCommand::parse(cmd)?;
            job.resolve_library(library.browser_context(Some(&id)), library)
        };
        let cmd = Command {
            op: "delete",
            id: &id,
            value: "",
        };
        assert_eq!(browse(cmd), Some(BrowserEffect::ConfirmDelete));
        assert_eq!(
            browse(Command {
                op: "search",
                id: "library",
                value: "missing"
            }),
            Some(BrowserEffect::ReloadFilter)
        );
        crate::local::tests::read(library, &db, Mode::Filter);
        assert!(library.selection().focus.is_none() && library.selection().anchor.is_none());
        assert!(browse(cmd).is_none());
    }
}
