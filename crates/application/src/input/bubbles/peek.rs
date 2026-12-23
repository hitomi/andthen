//! One frozen source plus the exact order at invocation. The system supplies
//! its current sample once. Pagination and selected versions stay in Rust.
use super::*;
use andthen_core::input::clipboard::control::{Peek, andthen_peek, andthen_peek_accepts};
use andthen_storage::clipboard::index::Order;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct Book {
    cursor: Peek,
    origin: u64,
    members: Vec<(u64, monitor::NativeSnapshot)>,
    historical: u64,
    frozen: Option<Arc<Mutex<Order>>>,
    count: usize,
    excluded: [u8; 16],
    ready: bool,
    error: i32,
    rich: bool,
}
impl Book {
    fn origins(&self) -> usize {
        self.members.len().max(1)
    }
    fn selected(&self) -> u64 {
        if let Some((id, _)) = self.members.get(self.cursor.index) {
            *id
        } else if self.cursor.index == 0 {
            self.origin
        } else {
            self.historical
        }
    }
}
impl Drop for Book {
    fn drop(&mut self) {
        for id in [self.origin, self.historical]
            .into_iter()
            .chain(self.members.iter().map(|(id, _)| *id))
        {
            if id != 0 {
                ClipboardFrame::retire(id);
            }
        }
    }
}
pub struct View {
    pub frame: u64,
    pub index: usize,
    pub count: usize,
    pub ready: bool,
    pub error: i32,
    pub original: bool,
}
pub fn peek_view() -> Option<View> {
    let d = driver()?;
    let held = d.state.peek.borrow();
    let b = held.as_ref()?;
    let frame = b.selected();
    Some(View {
        frame,
        index: b.cursor.index,
        count: b.count + b.origins(),
        ready: b.ready,
        error: b.error,
        original: if let Some((_, item)) = b.members.get(b.cursor.index) {
            matches!(
                item,
                monitor::NativeSnapshot::Text { rtf: Some(_), .. }
                    | monitor::NativeSnapshot::Text { html: Some(_), .. }
            )
        } else if b.cursor.index == 0 {
            b.rich
        } else {
            ClipboardFrame::get(frame).is_some_and(|f| f.original())
        },
    })
}
fn publish() {
    if let Some(ui) = UI.get() {
        (ui.peek)();
    }
}

pub(super) fn open(d: &Rc<Driver>, hint: Option<monitor::Hint>) {
    let dismiss = hint.is_none() && d.state.peek.borrow().is_some();
    d.close();
    if dismiss {
        return;
    }
    let ticket = d.state.ticket();
    let Some(monitor) = bind(d) else { return };
    let (mut source, material, event) = if let Some(hint) = hint {
        let mut source = d.describe_material(hint.generation, &hint.material);
        (source.app, source.url) = (hint.app, hint.url);
        (source, hint.material, hint.event)
    } else {
        let Some((mut source, material)) = d.read_board(ticket) else {
            return;
        };
        (source.app, source.url) = monitor.identity(source.generation);
        (source, material, Record::now())
    };
    if !d.live(ticket) {
        d.native.release(ticket);
        return;
    }
    if let monitor::NativeSnapshot::Group(items) = material {
        group(d, ticket, source, items, event, false);
        return;
    }
    let session = DesktopWorkspace::worker_token().unwrap_or_default();
    let rich = source.rich;
    let image = source.image;
    let Some(live) = crate::workspace::CatalogSession::resolve(session) else {
        d.native.release(ticket);
        return;
    };
    let info = Transient {
        event,
        member: 0,
        ticket,
        special: false,
        peek: true,
        anchor: source.facts.anchor,
        bundle: None,
    };
    d.state.active.set(ticket);
    d.state.anchor.set(info.anchor);
    let mut book = Book {
        rich,
        cursor: Peek::default(),
        origin: 0,
        members: Vec::new(),
        historical: 0,
        frozen: None,
        count: 0,
        excluded: [0; 16],
        ready: false,
        error: 0,
    };
    let mut text = source.text.take().unwrap_or_default();
    let mut files = std::mem::take(&mut source.items);
    if !image {
        d.state.snapshot.replace(Some(material.clone()));
        book.origin = ClipboardFrame::peek(
            session,
            info.clone(),
            std::mem::take(&mut text),
            source.app.take(),
            source.url.take(),
            std::mem::take(&mut files),
            None,
        );
    }
    d.state.peek.replace(Some(book));
    crate::ai::presenter::dismiss();
    d.palette(shortcut::Action::Peek);
    if !d.live(ticket) {
        return;
    }
    let owner = d.clone();
    let scheduled = crate::workspace::jobs::task(async move {
        let Some(runtime) = crate::workspace::jobs::runtime() else {
            owner.fail_peek(ticket, -2);
            return Ok(());
        };
        let order = runtime.spawn_blocking(move || Order::open(live.root()));
        let thumbnail = if image {
            let (tx, rx) = async_channel::bounded(1);
            payload::thumbnail(&material, tx);
            Some(rx)
        } else {
            None
        };
        let Ok(excluded) = material.clone().duplicate(&monitor).await else {
            owner.fail_peek(ticket, -2);
            return Ok(());
        };
        if !owner.live(ticket) {
            return Ok(());
        }
        owner.state.snapshot.replace(Some(material));
        if let Some(rx) = thumbnail {
            let Ok(thumb) = rx.recv().await else {
                owner.fail_peek(ticket, -601);
                return Ok(());
            };
            if !owner.live(ticket) {
                return Ok(());
            }
            if let Some(book) = owner.state.peek.borrow_mut().as_mut() {
                book.origin = ClipboardFrame::peek(
                    session,
                    info,
                    text,
                    source.app,
                    source.url,
                    files,
                    Some(thumb),
                );
            }
            publish();
        }
        let Ok(Ok(order)) = order.await else {
            owner.fail_peek(ticket, -2);
            return Ok(());
        };
        owner.install_order(ticket, order, excluded).await;
        Ok(())
    });
    if !scheduled {
        d.close();
    }
}

/// Keep each native item independently selectable, including duplicate images.
pub(super) fn group(
    d: &Rc<Driver>,
    ticket: u64,
    source: Reading,
    items: Vec<monitor::NativeSnapshot>,
    event: Record,
    special: bool,
) {
    use monitor::NativeSnapshot as Port;
    let Some(session) = DesktopWorkspace::worker_token() else {
        d.close();
        return;
    };
    let Some(live) = crate::workspace::CatalogSession::resolve(session) else {
        d.close();
        return;
    };
    let info = Transient {
        event,
        member: 0,
        ticket,
        special,
        peek: true,
        anchor: source.facts.anchor,
        bundle: source.bundle.map(Into::into),
    };
    d.state.active.set(ticket);
    d.state.anchor.set(info.anchor);
    d.state.peek.replace(Some(Book::default()));
    crate::ai::presenter::dismiss();
    d.palette(shortcut::Action::Peek);
    let owner = d.clone();
    let scheduled = crate::workspace::jobs::task(async move {
        let Some(runtime) = crate::workspace::jobs::runtime() else {
            owner.fail_peek(ticket, -2);
            return Ok(());
        };
        let result = runtime
            .spawn_blocking(move || {
                items
                    .into_iter()
                    .map(|item| {
                        let thumb = if matches!(item, Port::Image { .. }) {
                            Some(item.thumbnail()?)
                        } else {
                            None
                        };
                        Some((item, thumb))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .await;
        if !owner.live(ticket) {
            return Ok(());
        }
        let Ok(Some(members)) = result else {
            owner.fail_peek(ticket, -601);
            return Ok(());
        };
        let mut book = Book::default();
        for (member, (item, thumb)) in members.into_iter().enumerate() {
            let files = if let Port::Files { paths, .. } = &item {
                paths.clone()
            } else {
                Vec::new()
            };
            let id = ClipboardFrame::peek(
                session,
                Transient {
                    member,
                    ..info.clone()
                },
                item.text().unwrap_or_default().to_owned(),
                source.app.clone(),
                source.url.clone(),
                files,
                thumb,
            );
            book.members.push((id, item));
        }
        let Some((_, item)) = book.members.first() else {
            owner.fail_peek(ticket, -601);
            return Ok(());
        };
        owner.state.snapshot.replace(Some(item.clone()));
        owner.state.peek.replace(Some(book));
        publish();
        let order = runtime
            .spawn_blocking(move || Order::open(live.root()))
            .await;
        match order {
            Ok(Ok(order)) => owner.install_order(ticket, order, [0; 16]).await,
            _ => owner.fail_peek(ticket, -2),
        }
        Ok(())
    });
    if !scheduled {
        d.close();
    }
}

impl Driver {
    fn fail_peek(self: &Rc<Self>, ticket: u64, code: i32) {
        if !self.live(ticket) {
            return;
        }
        if let Some(book) = self.state.peek.borrow_mut().as_mut() {
            book.error = code;
            book.ready = true;
        }
        publish();
    }
    async fn install_order(self: &Rc<Self>, ticket: u64, order: Order, excluded: [u8; 16]) {
        let Some(runtime) = crate::workspace::jobs::runtime() else {
            return self.fail_peek(ticket, -2);
        };
        let Ok(Ok((order, count))) = runtime
            .spawn_blocking(move || order.count(excluded).map(|count| (order, count)))
            .await
        else {
            return self.fail_peek(ticket, -2);
        };
        if !self.live(ticket) {
            return;
        }
        if let Some(book) = self.state.peek.borrow_mut().as_mut() {
            book.count = count;
            book.excluded = excluded;
            book.frozen = Some(Arc::new(Mutex::new(order)));
            book.ready = true;
        }
        publish();
    }
}
pub(super) fn move_by(delta: i64) {
    let Some(d) = driver() else {
        return;
    };
    let ticket = d.state.active.get();
    let (cursor, key, session) = {
        let mut held = d.state.peek.borrow_mut();
        let Some(book) = held.as_mut() else {
            return;
        };
        let Some(origin) =
            ClipboardFrame::get(book.members.first().map_or(book.origin, |(id, _)| *id))
        else {
            return;
        };
        let next = andthen_peek(book.cursor, book.count + book.origins(), delta, false);
        if next.generation == book.cursor.generation {
            return;
        }
        book.cursor = next;
        book.error = 0;
        if book.historical != 0 {
            ClipboardFrame::retire(std::mem::take(&mut book.historical));
        }
        if let Some((_, item)) = book.members.get(next.index) {
            d.state.snapshot.replace(Some(item.clone()));
        }
        (
            next,
            next.index
                .checked_sub(book.origins())
                .and_then(|i| book.frozen.clone().map(|order| (order, book.excluded, i))),
            origin.session,
        )
    };
    publish();
    let Some((order, excluded, index)) = key else {
        return;
    };
    let Some(runtime) = crate::workspace::jobs::runtime() else {
        d.fail_peek(ticket, -2);
        return;
    };
    crate::workspace::jobs::task(async move {
        let result = runtime
            .spawn_blocking(move || {
                let observation = order.lock().map_err(|_| -2)?.at(excluded, index)?;
                crate::input::archive::load::peek(session, observation)
            })
            .await
            .unwrap_or(Err(-2));
        if !d.live(ticket) {
            return Ok(());
        }
        {
            let mut held = d.state.peek.borrow_mut();
            let Some(book) = held.as_mut() else {
                return Ok(());
            };
            if !andthen_peek_accepts(
                book.cursor,
                cursor.generation,
                cursor.index,
                book.frozen.is_some() && cursor.index.checked_sub(book.origins()) == Some(index),
            ) {
                return Ok(());
            }
            match result {
                Ok(frame) => book.historical = frame.retain(),
                Err(code) => book.error = code,
            }
        }
        publish();
        Ok(())
    });
}

pub fn andthen_peek_selected(frame: u64) -> bool {
    frame != 0 && peek_view().is_some_and(|v| v.frame == frame)
}
pub fn peek_action(op: &str, id: &str) -> bool {
    let Some(d) = driver().filter(|d| d.state.peek.borrow().is_some()) else {
        return false;
    };
    match op {
        "previous" => move_by(-1),
        "more" => move_by(1),
        "close" => d.close(),
        _ => {
            let Ok(frame) = id.parse() else {
                return true;
            };
            if !andthen_peek_selected(frame) {
                return true;
            }
            match op {
                "finishPreview" => d.close(),
                "copy" => {
                    let ticket = d.state.active.get();
                    let original = ClipboardFrame::get(frame).is_some_and(|f| f.ephemeral);
                    let capture = if original {
                        d.state.snapshot.borrow().clone()
                    } else {
                        None
                    };
                    use crate::input::paste::native;
                    let intent = match native::preview_intent() {
                        Ok(intent) => intent,
                        Err(code) => {
                            d.fail_peek(ticket, code);
                            return true;
                        }
                    };
                    crate::workspace::jobs::task(async move {
                        let result = native::copy_preview(intent, frame, capture).await;
                        if d.live(ticket) && andthen_peek_selected(frame) {
                            match result {
                                Ok(()) => d.close(),
                                Err(code) => d.fail_peek(ticket, code),
                            }
                        }
                        Ok(())
                    });
                }
                "pin" | "ocr" | "qr" => {
                    picture::launch(frame, picture::Source::Peek, op);
                }
                _ => (),
            }
        }
    }
    true
}
