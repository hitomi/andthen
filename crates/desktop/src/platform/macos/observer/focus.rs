//! macOS focus leases. Every external target belongs to a retained application
//! instance, and its original window, element, document and UTF-16 selection.
//! A failed query may never downgrade an element lease into a window lease.
mod ax;
use self::ax::{Element, Keys, Span};
use super::{
    super::{clipboard, permissions},
    IsSecureEventInputEnabled,
};
use andthen_application::input::bubbles::{Facts, Op, Post, Reading, TargetPort};
use andthen_core::Rect;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSApplication, NSRunningApplication, NSScreen, NSWorkspace};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Default, Clone)]
struct Position {
    document: Option<String>,
    selection: Option<Span>,
    require_range: bool,
    window_only: bool,
}
impl Position {
    fn matches(&self, now: &Self) -> bool {
        if self.window_only != now.window_only
            || ((self.window_only || self.document.is_some()) && self.document != now.document)
        {
            return false;
        }
        match self.selection {
            Some(span) => now.selection == Some(span),
            None => !self.require_range || now.selection.is_some(),
        }
    }
    fn advance(&mut self) {
        self.require_range |= self.selection.take().is_some();
    }
}
#[derive(Clone)]
struct Focus {
    window: Option<Element>,
    element: Option<Element>,
    position: Position,
}
impl Focus {
    fn read(pid: i32) -> Result<Self, Post> {
        let root = Element::root(pid)?;
        let element = root.element("AXFocusedUIElement")?;
        let window = match root.element("AXFocusedWindow")? {
            Some(w) => Some(w),
            None => element
                .as_ref()
                .map(|e| e.element("AXWindow"))
                .transpose()?
                .flatten(),
        };
        let field = element.as_ref().or(window.as_ref()).ok_or(Post::Lost)?;
        if !field.unprotected() {
            return Err(Post::Protected);
        }
        let position = Position {
            document: window
                .as_ref()
                .map(|w| w.string("AXDocument"))
                .transpose()?
                .flatten(),
            selection: element.as_ref().map(Element::range).transpose()?.flatten(),
            require_range: false,
            window_only: element.is_none(),
        };
        Ok(Self {
            window,
            element,
            position,
        })
    }
    fn matches(&self, now: &Self) -> bool {
        self.window
            .as_ref()
            .is_none_or(|w| Some(w) == now.window.as_ref())
            && self
                .element
                .as_ref()
                .is_none_or(|e| Some(e) == now.element.as_ref())
            && self.position.matches(&now.position)
    }
}
#[derive(Clone)]
struct Target {
    app: Retained<NSRunningApplication>,
    bundle: Option<String>,
    focus: Result<Focus, Post>,
}
impl Target {
    fn acquire() -> Option<Self> {
        let main = MainThreadMarker::new()?;
        if NSApplication::sharedApplication(main).isActive() {
            return None;
        }
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let pid = app.processIdentifier();
        if pid <= 0 || pid as u32 == std::process::id() || app.isTerminated() {
            return None;
        }
        let bundle = app.bundleIdentifier().map(|id| id.to_string());
        let mut target = Self {
            app,
            bundle,
            focus: Err(Post::Lost),
        };
        target.focus = target.gate().and_then(|_| Focus::read(pid));
        Some(target)
    }
    fn gate(&self) -> Result<(), Post> {
        if !permissions::allowed(self.bundle.as_deref()) {
            return Err(Post::Denied);
        }
        if unsafe { IsSecureEventInputEnabled() } != 0 {
            return Err(Post::Protected);
        }
        if self.app.isTerminated()
            || NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .is_none_or(|app| app.processIdentifier() != self.app.processIdentifier())
        {
            return Err(Post::Lost);
        }
        Ok(())
    }
    fn source(&self) -> Result<&Focus, Post> {
        self.focus.as_ref().map_err(|e| *e)
    }
    fn validate(&self) -> Result<(), Post> {
        self.gate()?;
        let initial = self.source()?;
        let now = Focus::read(self.app.processIdentifier())?;
        if !initial.matches(&now) {
            return Err(Post::Lost);
        }
        self.gate()
    }
    fn text(&self) -> Option<String> {
        let focus = self.source().ok()?;
        let field = focus.element.as_ref()?;
        if focus.position.selection.is_some_and(|s| s.length == 0) {
            return None;
        }
        self.gate().ok()?;
        if !field.unprotected() {
            return None;
        }
        let value = field.string("AXSelectedText").ok()??;
        self.gate().ok()?;
        (!value.trim().is_empty()).then_some(value)
    }
    fn url(&self) -> Option<String> {
        let doc = self.source().ok()?.position.document.as_deref()?;
        self.gate().ok()?;
        clipboard::link(doc).then(|| doc.to_owned())
    }
    fn geometry(&self, facts: &mut Facts) {
        let Ok(focus) = self.source() else { return };
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        if self.gate().is_err() {
            return;
        }
        let Some(primary) = NSScreen::screens(main).firstObject() else {
            return;
        };
        let r = primary.frame();
        let top = r.origin.y + r.size.height;
        let desktop = |r: Rect| Rect::new(r.x, top - (r.y + r.height), r.width, r.height);
        if let (Some(field), Some(span)) = (&focus.element, focus.position.selection)
            && let Ok(Some(caret)) = field.caret(span)
        {
            facts.anchor = desktop(caret);
            facts.located = true;
        }
        if let Some(bounds) = focus.window.as_ref().and_then(Element::frame) {
            facts.window = desktop(bounds);
            facts.has_window = true;
        }
    }
    fn metadata(&self) -> Reading {
        Reading {
            facts: Facts {
                pid: self.app.processIdentifier(),
                ..Default::default()
            },
            app: self.app.localizedName().map(|s| s.to_string()),
            bundle: self.bundle.clone(),
            ..Default::default()
        }
    }
}

// Passive observation uses a selection only to attribute a web document.
// Dedicated copy always uses the newly published pasteboard data itself.
pub(super) fn matched_document(pid: i32, text: &str) -> Option<Option<String>> {
    if text.is_empty() {
        return None;
    }
    let target = Target::acquire()?;
    if target.app.processIdentifier() != pid || target.text()?.as_str() != text {
        return None;
    }
    let url = target.url();
    target.validate().ok()?;
    Some(url)
}

#[derive(Default)]
pub(super) struct Targets(RefCell<HashMap<u64, Rc<Target>>>);
impl Targets {
    fn get(&self, ticket: u64) -> Option<Rc<Target>> {
        self.0.borrow().get(&ticket).cloned()
    }
}
impl TargetPort for Targets {
    fn target(&self, op: Op, ticket: u64, generation: i64) -> Option<Reading> {
        match op {
            Op::Selection | Op::CopyTarget | Op::Shortcut | Op::Acquire | Op::Retain => {
                let target = if op == Op::Retain {
                    self.get(generation as u64)?
                } else {
                    Rc::new(Target::acquire()?)
                };
                let mut sample = target.metadata();
                if op == Op::Selection {
                    sample.text = Some(target.text()?)
                } else if op == Op::Shortcut {
                    sample.text = target.text()
                }
                if !matches!(op, Op::Acquire | Op::Retain) {
                    target.geometry(&mut sample.facts);
                    sample.url = target.url();
                }
                self.0.borrow_mut().insert(ticket, target);
                Some(sample)
            }
            Op::Release => {
                self.0.borrow_mut().remove(&ticket);
                None
            }
            Op::Bind => None, // local field editors implement LocalEditor::bind
            Op::After => {
                let mut tokens = self.0.borrow_mut();
                if let Ok(focus) = &mut Rc::make_mut(tokens.get_mut(&ticket)?).focus {
                    focus.position.advance();
                }
                None
            }
            Op::Check | Op::Position | Op::Validate | Op::Inspect | Op::Locate | Op::Anchor => {
                let target = self.get(ticket)?;
                let mut sample = Reading {
                    bundle: target.bundle.clone(),
                    ..Default::default()
                };
                let status = target.validate();
                sample.facts.current = status.is_ok();
                sample.facts.denied = status == Err(Post::Denied);
                sample.facts.protected = status == Err(Post::Protected);
                if sample.facts.current {
                    if op == Op::Check {
                        sample.text = target.text();
                    }
                    if matches!(op, Op::Locate | Op::Anchor) {
                        target.geometry(&mut sample.facts)
                    }
                }
                Some(sample)
            }
        }
    }
    fn post(&self, ticket: u64, copy: bool, _text: bool, proof: &dyn Fn() -> bool) -> Post {
        let Some(target) = self.get(ticket) else {
            return Post::Lost;
        };
        let Some(pair) = Keys::new(copy) else {
            return Post::Denied;
        };
        if let Err(e) = target.validate() {
            return e;
        }
        if !proof() {
            return Post::Changed;
        }
        // The proof may wait on a provider. Do not rely on pre-wait focus
        // or send an event via a stale handle after cancellation.
        if let Err(e) = target.gate() {
            return e;
        }
        if !self.get(ticket).is_some_and(|t| Rc::ptr_eq(&t, &target)) {
            return Post::Lost;
        }
        if !proof() {
            return Post::Changed;
        }
        pair.send(target.app.processIdentifier());
        Post::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range_after_sequential_paste_must_remain_readable_in_the_same_document() {
        let mut initial = Position {
            document: Some("https://example.com/é".into()),
            selection: Some(Span {
                location: 5,
                length: 1,
            }),
            ..Default::default()
        };
        let mut live = initial.clone();
        assert!(initial.matches(&live));
        live.selection = Some(Span {
            location: 12,
            length: 0,
        });
        assert!(!initial.matches(&live));
        initial.advance();
        assert!(initial.matches(&live));
        live.document = Some("https://example.com/é".into());
        assert!(!initial.matches(&live));
        live.document = initial.document.clone();
        live.selection = None;
        assert!(!initial.matches(&live));
    }
    #[test]
    fn fallback_never_adopts_a_new_field_or_document() {
        let initial = Position {
            window_only: true,
            ..Default::default()
        };
        assert!(initial.matches(&initial));
        assert!(!initial.matches(&Position::default()));
        assert!(!initial.matches(&Position {
            document: Some("https://example.org".into()),
            ..initial.clone()
        }));
    }
}
