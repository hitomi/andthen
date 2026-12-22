//! A single mailbox per library. Admitted writes must finish even if a
//! window disappears. Only navigation to the new note is conditional.
use super::{Error, Mutation};
use crate::{
    pages::{Library, delivery::media::Activity},
    workspace::{Application, jobs},
};
use andthen_core::browse::navigation::Selection;
use andthen_storage::live::Live;
use std::{
    cell::OnceCell,
    rc::{Rc, Weak},
    sync::Arc,
};
use uuid::Uuid;

type Result = std::result::Result<(), Error>;
struct Job {
    store: Arc<Live>,
    edit: Mutation,
    answer: async_channel::Sender<Result>,
    active: Activity,
}

#[derive(Default)]
pub(crate) struct Writer(OnceCell<async_channel::Sender<Job>>);

impl Writer {
    fn submit(
        &self,
        store: Arc<Live>,
        edit: Mutation,
        active: Activity,
    ) -> async_channel::Receiver<Result> {
        let (answer, reply) = async_channel::bounded(1);
        let Some(runtime) = jobs::runtime() else {
            return reply;
        };
        let queue = self.0.get_or_init(|| {
            let (send, inbox) = async_channel::unbounded::<Job>();
            runtime.spawn(async move {
                while let Ok(Job {
                    store,
                    edit,
                    answer,
                    active,
                }) = inbox.recv().await
                {
                    let result = runtime
                        .spawn_blocking(move || {
                            let _active = active;
                            edit.publish(&store)
                        })
                        .await;
                    if let Ok(result) = result {
                        let _ = answer.try_send(result);
                    }
                }
            });
            send
        });
        let _ = queue.try_send(Job {
            store,
            edit,
            answer,
            active,
        });
        reply
    }
}

pub struct Write {
    owner: Weak<Library>,
    note: Option<(Uuid, u64, Selection)>,
    reply: async_channel::Receiver<Result>,
    _active: Activity,
}
impl Write {
    /// A navigation made while waiting for the writer takes priority over
    /// auto-selecting a note. Never return a destination for another owner.
    pub async fn complete(self) -> std::result::Result<Option<Uuid>, Error> {
        self.reply.recv().await.map_err(|_| Error::Database(-1))??;
        Ok(self.note.and_then(|(id, epoch, selection)| {
            let library = self.owner.upgrade()?;
            (library.navigation_epoch() == epoch && library.selection() == selection).then_some(id)
        }))
    }
}

impl Application {
    pub fn commit_visible(&self, edit: Mutation) -> Option<Write> {
        let library = &self.library;
        let note = match &edit {
            Mutation::CreateNote { id } => Some((
                id.parse().ok()?,
                library.navigation_epoch(),
                library.selection(),
            )),
            Mutation::ToggleFavorite { id } | Mutation::TogglePinned { id } => {
                if !library.frame()?.contains(&Uuid::parse_str(id).ok()?) {
                    return None;
                }
                None
            }
        };
        let active = library.begin_transfer();
        Some(Write {
            owner: Rc::downgrade(library),
            note,
            reply: library.writer.submit(self.store()?, edit, active.clone()),
            _active: active,
        })
    }
}
