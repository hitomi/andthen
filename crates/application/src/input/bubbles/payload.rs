use super::*;
use crate::input::{archive::port::Port, monitor::Header, output::NativeRead};
use crate::workspace::jobs;

pub struct Activity {
    pub pid: i32,
    pub bundle: Option<String>,
    pub generation: i64,
    pub pressed: bool,
}

/// A synchronous read yields ordinary owned data, never a platform object.
/// The clipboard counter is checked again after every delayed provider.
pub trait Reader {
    fn activity(&self) -> Activity;
    fn authorized(&self, bundle: Option<&str>) -> bool;
    /// Matching full and visible frames in global display points.
    fn displays(&self) -> (Vec<Rect>, Vec<Rect>);
    /// A registered in-process editor can deliver without simulated keys.
    fn editor(&self, panel: i64) -> Option<surface::Editor>;
    fn control(&self, bundle: Option<&str>, app: &str);
    fn generation(&self) -> Option<i64>;
    fn header(&self) -> Option<Header>;
    fn position(&self) -> Rect;
    fn read(&self) -> Result<NativeRead, ReadError>;
    fn recognize(
        &self,
        _composite: std::sync::Arc<[u8]>,
        _markup: Option<std::sync::Arc<[u8]>>,
        _frame: Option<std::sync::Arc<ClipboardFrame>>,
        _qr: bool,
    ) -> bool {
        false
    }
    fn vision(&self) -> Option<crate::images::vision::Reader> {
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    Unsupported,
    Sensitive,
    Denied,
}

impl Driver {
    /// Automatic selection needs an actual visible glyph. Dedicated copy
    /// and explicit shortcuts may fall back to the pointer or source window.
    pub(super) fn observation(&self, op: Op, ticket: u64) -> Option<Reading> {
        let mut source = self.native.read(op, ticket)?;
        let facts = &mut source.facts;
        if !facts.local
            && matches!(
                op,
                Op::Selection | Op::Locate | Op::CopyTarget | Op::Anchor | Op::Shortcut
            )
        {
            use andthen_core::input::placement;
            let (frames, visible) = self.board.displays();
            let caret = facts.located.then_some(facts.anchor);
            let window = facts.has_window.then_some(facts.window);
            if matches!(op, Op::Selection | Op::Locate) {
                let clipped =
                    caret.and_then(|rect| placement::visible_caret(rect, window, &visible));
                facts.located = clipped.is_some();
                facts.anchor = clipped.unwrap_or_default();
            } else {
                facts.anchor = placement::anchor(
                    caret,
                    window,
                    self.board.position().origin(),
                    &frames,
                    &visible,
                );
            }
        }
        Some(source)
    }
    pub(super) fn fetch(self: &Rc<Self>, ticket: u64) -> Result<(Reading, Port), i32> {
        let result = (|| {
            let monitor = bind(self).ok_or(0)?;
            if monitor.writing.get() {
                return Err(0);
            }
            let generation = self.board.generation().ok_or(0)?;
            let data = self.board.read();
            let after = self.board.generation().ok_or(0)?;
            if after != generation {
                return Err(2);
            }
            let NativeRead {
                mut material,
                positions,
            } = data.map_err(|e| match e {
                ReadError::Unsupported => 6,
                ReadError::Sensitive => 7,
                ReadError::Denied => 0,
            })?;
            let items = match &mut material {
                Port::Group(group) => group.as_mut_slice(),
                item => std::slice::from_mut(item),
            };
            let app = DesktopWorkspace::application().ok_or(0)?;
            if !Rc::ptr_eq(&app.clipboard(generation), &monitor) {
                return Err(0);
            }
            let grant = app
                .verify_clipboard_read(generation, &positions, items)
                .map_err(|_| 6)?;
            if !self.live(ticket) {
                return Err(0);
            }
            self.state.recognition.replace(Some((ticket, grant)));
            let mut source = Reading {
                generation,
                ..Default::default()
            };
            source.facts.anchor = self.board.position();
            match &material {
                Port::Group(_) => (),
                Port::Image { .. } => source.image = true,
                Port::Text { text, rtf, html } => {
                    source.text = Some(text.clone());
                    source.rich = rtf.is_some() || html.is_some();
                }
                Port::Files { paths, .. } => source.items = paths.clone(),
            }
            Ok((source, material))
        })();
        if !self.live(ticket) {
            return Err(0);
        }
        result
    }
    pub(super) fn read_board(self: &Rc<Self>, ticket: u64) -> Option<(Reading, Port)> {
        match self.fetch(ticket) {
            Ok(data) => Some(data),
            Err(code) => {
                if code != 0 {
                    self.alert(code);
                }
                None
            }
        }
    }

    pub(super) async fn protect(
        self: &Rc<Self>,
        ticket: u64,
        material: &mut Port,
    ) -> Option<[u8; 16]> {
        let monitor = bind(self)?;
        let result = material.clone().protect(&monitor).await;
        if !self.live(ticket) {
            return None;
        }
        let (id, protection) = match result {
            Ok(v) => v,
            Err(code) => {
                self.alert(code);
                return None;
            }
        };
        if let Port::Image { masks, .. } = material {
            *masks = protection;
        }
        Some(id)
    }
}

pub(super) fn thumbnail(material: &Port, target: async_channel::Sender<Vec<u8>>) {
    let material = material.clone();
    if let Some(runtime) = jobs::runtime() {
        runtime.spawn_blocking(move || {
            if !target.is_closed()
                && let Some(data) = material.thumbnail()
            {
                let _ = target.try_send(data);
            }
        });
    }
}
