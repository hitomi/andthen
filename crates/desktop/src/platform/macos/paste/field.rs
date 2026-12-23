//! Native field editor fallback for system sheets. Never use this route to
//! bypass a GPUI document, selection or composition check.
use super::*;
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol},
};
use objc2_app_kit::NSView;
use objc2_foundation::{NSArray, NSRange, NSString};

type Selections = Retained<NSArray<AnyObject>>;
struct Field {
    main: MainThreadMarker,
    window: Weak<NSWindow>,
    picker: RefCell<Weak<NSWindow>>,
    editor: Weak<NSView>,
    delegate: Option<Weak<AnyObject>>,
    ranges: RefCell<Selections>,
}

fn responder(window: &NSWindow) -> Option<Retained<NSView>> {
    let view = window.firstResponder()?.downcast::<NSView>().ok()?;
    if !view.isKindOfClass(class!(NSTextView))
        || view.isHiddenOrHasHiddenAncestor()
        || view.window().is_none_or(|w| !std::ptr::eq(&*w, window))
    {
        return None;
    }
    // SAFETY: we verified the concrete class and are on the main thread.
    let editable: bool = unsafe { msg_send![&*view, isEditable] };
    let marked: bool = unsafe { msg_send![&*view, hasMarkedText] };
    (editable && !marked).then_some(view)
}
fn state(editor: &NSView) -> (Option<Retained<AnyObject>>, Selections) {
    // SAFETY: only called for a verified NSTextView above.
    unsafe {
        (
            msg_send![editor, delegate],
            msg_send![editor, selectedRanges],
        )
    }
}

pub(super) fn capture(main: MainThreadMarker, window: &NSWindow, panel: i64) -> Option<Editor> {
    let view = responder(window)?;
    let (delegate, ranges) = state(&view);
    if let Some(d) = &delegate {
        let secure: bool = unsafe { msg_send![&**d,isKindOfClass:class!(NSSecureTextField)] };
        if secure {
            return None;
        }
    }
    let field = Field {
        main,
        window: Weak::new(window),
        picker: RefCell::default(),
        editor: Weak::new(&*view),
        delegate: delegate.as_deref().map(Weak::new),
        ranges: RefCell::new(ranges),
    };
    field.bind(panel);
    let process = NSRunningApplication::currentApplication();
    Some(Editor {
        name: process
            .localizedName()
            .map_or_else(|| "AndThen".into(), |s| s.to_string()),
        bundle: process.bundleIdentifier().map(|s| s.to_string()),
        lease: Box::new(field),
    })
}
impl LocalEditor for Field {
    fn bind(&self, number: i64) {
        let window = (number > 0)
            .then(|| {
                NSApplication::sharedApplication(self.main).windowWithWindowNumber(number as isize)
            })
            .flatten();
        self.picker
            .replace(window.as_deref().map(Weak::new).unwrap_or_default());
    }
    fn current(&self) -> bool {
        let Some(w) = self.window.load() else {
            return false;
        };
        if !NSApplication::sharedApplication(self.main).isActive()
            || !w.isVisible()
            || w.isMiniaturized()
            || !(w.isKeyWindow() || self.picker.borrow().load().is_some_and(|p| p.isKeyWindow()))
        {
            return false;
        }
        let Some(field) = responder(&w) else {
            return false;
        };
        if !self
            .editor
            .load()
            .is_some_and(|e| std::ptr::eq(&*field, &*e))
        {
            return false;
        }
        let (delegate, ranges) = state(&field);
        let same = match (&self.delegate, delegate) {
            (None, None) => true,
            (Some(owner), Some(d)) => owner.load().is_some_and(|o| std::ptr::eq(&*o, &*d)),
            _ => false,
        };
        same && ranges.isEqualToArray(&self.ranges.borrow())
    }
    fn insert(&self, input: &Selection, gate: &dyn Fn() -> bool) -> bool {
        let Some(text) = input.single().and_then(|item| item.text()) else {
            return false;
        };
        let (Some(w), Some(view)) = (self.window.load(), self.editor.load()) else {
            return false;
        };
        if !self.current() {
            return false;
        }
        if !w.isKeyWindow() {
            w.makeKeyWindow();
        }
        if !w.isKeyWindow() || !self.current() || !gate() || !w.isKeyWindow() || !self.current() {
            return false;
        }
        let value = NSString::from_str(text);
        // SAFETY: the original editor and delegate still have this exact
        // selection. Insert the frozen text without consulting NSPasteboard.
        unsafe {
            let range: NSRange = msg_send![&*view, selectedRange];
            let _: () = msg_send![&*view,insertText: &*value, replacementRange: range];
        }
        self.ranges.replace(state(&view).1);
        true
    }
}
