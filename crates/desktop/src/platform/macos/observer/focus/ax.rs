//! Narrow ApplicationServices bindings. A missing optional attribute and a
//! failed IPC call are distinct. Copy/Create results always belong to CF.
use super::Post;
use andthen_core::{Point, Rect};
use core_foundation::{
    base::{CFRange, CFType, CFTypeID, CFTypeRef, TCFType},
    boolean::CFBoolean,
    number::CFNumber,
    string::{CFString, CFStringGetCharacters, CFStringGetLength},
};
use std::{ffi::c_void, ptr};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, timeout: f32) -> i32;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        name: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: CFTypeRef,
        name: CFTypeRef,
        argument: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueCreate(kind: u32, bytes: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, bytes: *mut c_void) -> u8;
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceCreate(state: i32) -> CFTypeRef;
    fn CGEventCreateKeyboardEvent(source: CFTypeRef, key: u16, down: bool) -> CFTypeRef;
    fn CGEventSetFlags(event: CFTypeRef, flags: u64);
    fn CGEventPostToPid(pid: i32, event: CFTypeRef);
}
fn owned(raw: CFTypeRef) -> Option<CFType> {
    // SAFETY: only passed non-borrowed results from Copy and Create APIs here.
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw) })
}

pub(super) struct Keys(CFType, CFType);
impl Keys {
    pub(super) fn new(copy: bool) -> Option<Self> {
        // SAFETY: private source, physical C/V and the Command mask only.
        let source = owned(unsafe { CGEventSourceCreate(-1) })?;
        let key = if copy { 8 } else { 9 };
        let make = |down| unsafe {
            let event = owned(CGEventCreateKeyboardEvent(source.as_CFTypeRef(), key, down))?;
            CGEventSetFlags(event.as_CFTypeRef(), 1 << 20);
            Some(event)
        };
        Some(Self(make(true)?, make(false)?))
    }
    pub(super) fn send(self, pid: i32) {
        // SAFETY: both events kept alive through the two targeted posts.
        unsafe {
            CGEventPostToPid(pid, self.0.as_CFTypeRef());
            CGEventPostToPid(pid, self.1.as_CFTypeRef());
        }
    }
}

fn text(value: &CFType) -> Option<String> {
    let string = value.downcast::<CFString>()?;
    let raw = string.as_concrete_TypeRef();
    // SAFETY: CFString lengths count UTF-16 units, as do AX offsets. Reject
    // malformed pairs instead of conflating distinct document identities.
    let length = unsafe { CFStringGetLength(raw) };
    let mut units = vec![0u16; usize::try_from(length).ok()?];
    if length > 0 {
        unsafe { CFStringGetCharacters(raw, CFRange::init(0, length), units.as_mut_ptr()) };
    }
    String::from_utf16(&units).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    pub location: isize,
    pub length: isize,
}
impl Span {
    fn new(location: isize, length: isize) -> Option<Self> {
        location.checked_add(length)?;
        ((0..isize::MAX).contains(&location) && length >= 0).then_some(Self { location, length })
    }
    fn end(self) -> isize {
        self.location + self.length
    }
    fn glyph(self, other: Self) -> bool {
        other.length > 0 && other.location >= self.location && self.end() == other.end()
    }
    fn value(self) -> Option<CFType> {
        let span = CFRange::init(self.location, self.length);
        // SAFETY: kAXValueTypeCFRange is 4. AXValueCreate copies the range.
        owned(unsafe { AXValueCreate(4, (&raw const span).cast()) })
    }
    fn from(value: &CFType) -> Option<Self> {
        let mut r = CFRange::init(0, 0);
        // SAFETY: kind 4 exactly matches CFRange.
        unsafe { unpack(value, 4, (&raw mut r).cast()) }?;
        Self::new(r.location, r.length)
    }
}
unsafe fn unpack(value: &CFType, kind: u32, out: *mut c_void) -> Option<()> {
    // SAFETY: callers provide storage for the exact requested AXValueType.
    unsafe {
        (value.type_of() == AXValueGetTypeID()
            && AXValueGetValue(value.as_CFTypeRef(), kind, out) != 0)
            .then_some(())
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Element(CFType);
type Query<T> = Result<Option<T>, Post>;
impl Element {
    fn open(value: CFType) -> Result<Self, Post> {
        // SAFETY: only validated AX elements can be bound as a focus lease.
        if value.type_of() != unsafe { AXUIElementGetTypeID() } {
            return Err(Post::Lost);
        }
        unsafe {
            AXUIElementSetMessagingTimeout(value.as_CFTypeRef(), 0.16);
        }
        Ok(Self(value))
    }
    pub(super) fn root(pid: i32) -> Result<Self, Post> {
        // SAFETY: pid is from the captured NSRunningApplication.
        Self::open(owned(unsafe { AXUIElementCreateApplication(pid) }).ok_or(Post::Lost)?)
    }
    fn query(&self, name: &str, arg: Option<CFType>) -> Query<CFType> {
        let attr = CFString::new(name);
        let key = attr.as_CFTypeRef();
        let element = self.0.as_CFTypeRef();
        let mut result = ptr::null();
        // SAFETY: element and optional parameter are retained for this call.
        let status = unsafe {
            match arg.as_ref() {
                Some(a) => AXUIElementCopyParameterizedAttributeValue(
                    element,
                    key,
                    a.as_CFTypeRef(),
                    &mut result,
                ),
                None => AXUIElementCopyAttributeValue(element, key, &mut result),
            }
        };
        match status {
            0 => owned(result).map(Some).ok_or(Post::Lost),
            -25205 | -25212 => Ok(None), // unsupported or no value
            -25213 | -25201 if arg.is_some() => Ok(None),
            -25211 => Err(Post::Denied),
            _ => Err(Post::Lost),
        }
    }
    pub(super) fn element(&self, name: &str) -> Query<Self> {
        self.query(name, None)?.map(Self::open).transpose()
    }
    pub(super) fn string(&self, name: &str) -> Query<String> {
        self.query(name, None)?
            .map(|x| text(&x).ok_or(Post::Lost))
            .transpose()
    }
    pub(super) fn range(&self) -> Query<Span> {
        self.query("AXSelectedTextRange", None)?
            .map(|x| Span::from(&x).ok_or(Post::Lost))
            .transpose()
    }
    pub(super) fn unprotected(&self) -> bool {
        privacy(self.string("AXSubrole"), || {
            self.query("AXProtectedContent", None)
        })
    }
    pub(super) fn frame(&self) -> Option<Rect> {
        let origin = self.query("AXPosition", None).ok()??;
        let extent = self.query("AXSize", None).ok()??;
        let (mut p, mut size) = (Point::default(), Point::default());
        // SAFETY: CGPoint and CGSize each contain two CGFloat coordinates.
        unsafe {
            unpack(&origin, 1, (&raw mut p).cast())?;
            unpack(&extent, 2, (&raw mut size).cast())?;
        }
        Some(Rect::new(p.x, p.y, size.x, size.y))
    }
    fn bounds(&self, span: Span) -> Query<Rect> {
        let Some(v) = self.query("AXBoundsForRange", Some(span.value().ok_or(Post::Lost)?))? else {
            return Ok(None);
        };
        let mut rect = Rect::default();
        // SAFETY: repr(C) Rect stores the origin and size as four CGFloat.
        if unsafe { unpack(&v, 3, (&raw mut rect).cast()) }.is_none() {
            return Ok(None);
        }
        Ok((rect.width >= 0.
            && rect.height > 0.
            && [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]
                .into_iter()
                .all(f64::is_finite))
        .then_some(rect))
    }
    pub(super) fn caret(&self, span: Span) -> Query<Rect> {
        // A trailing UTF-16 unit may belong to a composed emoji. Prefer
        // its entire glyph, then the insertion point. Stop on a timeout.
        if span.length > 1 {
            let index = span.end() - 1;
            if let Some(group) = self
                .query(
                    "AXRangeForIndex",
                    Some(CFNumber::from(index as i64).as_CFType()),
                )?
                .as_ref()
                .and_then(Span::from)
                .filter(|g| span.glyph(*g))
                && let Some(rect) = self.bounds(group)?
            {
                return Ok(Some(rect));
            }
        }
        if span.length > 0 {
            if let Some(rect) = self.bounds(Span {
                location: span.end() - 1,
                length: 1,
            })? {
                return Ok(Some(rect));
            }
            if let Some(trailing) = Span::new(span.end(), 0)
                && let Some(rect) = self.bounds(trailing)?
            {
                return Ok(Some(rect));
            }
        }
        if span.length == 1 {
            Ok(None)
        } else {
            self.bounds(span)
        }
    }
}

// Optional attributes can be absent, but a timed-out or malformed attribute
// never authorizes a read. In particular numeric zero isn't kCFBooleanFalse.
fn privacy(role: Query<String>, flag: impl FnOnce() -> Query<CFType>) -> bool {
    match role {
        Ok(role) if role.as_deref() != Some("AXSecureTextField") => {}
        _ => return false,
    }
    match flag() {
        Ok(None) => true,
        Ok(Some(flag)) => flag.downcast::<CFBoolean>() == Some(CFBoolean::false_value()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_attributes_are_distinct_from_errors_and_confusable_values() {
        assert!(privacy(Ok(None), || Ok(None)));
        assert!(privacy(Ok(None), || Ok(Some(
            CFBoolean::false_value().as_CFType()
        ))));
        assert!(!privacy(Err(Post::Denied), || panic!()));
        assert!(!privacy(Ok(Some("AXSecureTextField".into())), || panic!()));
        assert!(!privacy(Ok(None), || Err(Post::Lost)));
        assert!(!privacy(Ok(None), || Ok(Some(
            CFBoolean::true_value().as_CFType()
        ))));
        assert!(!privacy(Ok(None), || Ok(Some(
            CFNumber::from(0i32).as_CFType()
        ))));
    }
    #[test]
    fn range_and_unicode_round_trip_without_asking_the_os_for_selection() {
        let value = "汉字👨‍👩‍👧‍👦á";
        assert_eq!(
            text(&CFString::new(value).as_CFType()).as_deref(),
            Some(value)
        );
        let span = Span::new(7, 5).unwrap();
        assert_eq!(Span::from(&span.value().unwrap()), Some(span));
        assert_eq!(Span::from(&CFNumber::from(7i32).as_CFType()), None);
        assert!(span.glyph(Span::new(10, 2).unwrap()));
        assert!(!span.glyph(Span::new(11, 2).unwrap()));
        assert!(Span::new(isize::MAX, 0).is_none());
        assert!(Span::new(isize::MAX - 1, 2).is_none());
        assert!(Span::new(-1, 2).is_none());
    }
}
