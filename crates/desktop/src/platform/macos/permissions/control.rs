//! Accessibility permission preflight and consent. On scoped systems the
//! all-applications constant is used only for *checking*. Explicit management
//! of that grant is routed by the guide to System Settings.
use andthen_application::permissions::Status;
use core_foundation::{
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    string::{CFString, CFStringRef},
};
use std::ffi::{CStr, c_char, c_void};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

pub(super) fn scoped() -> bool {
    objc2::available!(macos = 27.3)
}

struct Scope {
    option: CFString,
    all: CFString,
}

impl Scope {
    fn load() -> Option<Self> {
        if !scoped() {
            return None;
        }
        fn constant(name: &CStr) -> Option<CFString> {
            // Darwin RTLD_DEFAULT searches the already loaded ApplicationServices
            // image. Each of these two SDK exports is a CFStringRef constant.
            let handle = (-2isize) as *mut c_void;
            let symbol = unsafe { dlsym(handle, name.as_ptr()) }.cast::<CFStringRef>();
            let raw = unsafe { *symbol.as_ref()? };
            (!raw.is_null()).then(|| unsafe { CFString::wrap_under_get_rule(raw) })
        }
        Some(Self {
            option: constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?,
            all: constant(c"kAXTrustedCheckTargetAllApplications")?,
        })
    }
    fn target(&self, id: Option<&str>, request: bool) -> Option<CFString> {
        match id {
            None if !request => Some(self.all.clone()),
            Some(id)
                if !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || c.is_control()) =>
            {
                let name = CFString::new(id);
                (name != self.all).then_some(name)
            }
            _ => None,
        }
    }
}

thread_local! {static SCOPE:Option<Scope>=Scope::load();}

fn probe(target: Option<&str>, request: bool) -> Option<bool> {
    if !scoped() && !request {
        return Some(unsafe { AXIsProcessTrusted() != 0 });
    }
    let mut options: Vec<(CFString, CFType)> = vec![];
    if scoped() {
        // Fail closed if either constant is unavailable. Never call the
        // unscoped prompt as a fallback for a targeted request.
        options.push(SCOPE.with(|scope| {
            let scope = scope.as_ref()?;
            Some((
                scope.option.clone(),
                scope.target(target, request)?.as_CFType(),
            ))
        })?);
    }
    if request {
        // This legacy symbol is present on every supported macOS version.
        let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
        options.push((key, CFBoolean::true_value().as_CFType()));
    }
    let dictionary = CFDictionary::from_CFType_pairs(&options);
    Some(unsafe { AXIsProcessTrustedWithOptions(dictionary.as_concrete_TypeRef()) != 0 })
}

pub(super) fn status(target: Option<&str>) -> Status {
    match probe(target, false) {
        Some(true) => Status::Allowed,
        Some(false) if scoped() && target.is_none() && unsafe { AXIsProcessTrusted() != 0 } => {
            Status::Scoped
        }
        _ => Status::Unavailable,
    }
}
pub(super) fn request(target: Option<&str>) {
    let _ = probe(target, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_prompt_never_falls_back_to_a_global_grant() {
        let scope = Scope {
            option: CFString::new("option"),
            all: CFString::new("all"),
        };
        assert_eq!(scope.target(None, false), Some(scope.all.clone()));
        assert_eq!(scope.target(None, true), None);
        for id in ["", "all", "\0", "not a bundle"] {
            assert_eq!(scope.target(Some(id), true), None);
            assert_eq!(scope.target(Some(id), false), None);
        }
        assert_eq!(
            scope.target(Some("org.example.app"), true),
            Some(CFString::new("org.example.app"))
        );
    }
    #[test]
    fn availability_matches_loaded_sdk_symbols_without_requesting_access() {
        assert_eq!(Scope::load().is_some(), scoped());
    }
}
