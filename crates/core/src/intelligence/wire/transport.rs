//! Policy shared by the application URL parser and HTTP client.
#[cfg(test)]
use std::ffi::c_char;

pub fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]" | "::1")
}

pub fn allows_server(scheme: &str, host: &str) -> bool {
    scheme.eq_ignore_ascii_case("https")
        || (scheme.eq_ignore_ascii_case("http") && loopback_host(host))
}

pub const IDLE_SECONDS: u32 = 90;

#[repr(C)]
#[cfg(test)]
pub struct Header {
    name: *const c_char,
    value: *const c_char,
}

#[repr(C)]
#[cfg(test)]
pub struct Plan {
    method: *const c_char,
    content: Header,
    accept: Header,
    authorization: Header,
    timeout: u32,
}

pub fn valid_key(key: &str) -> bool {
    !key.chars()
        .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
}

#[cfg(test)]
fn request(key: &str) -> Option<Plan> {
    if !valid_key(key) {
        return None;
    }
    Some(Plan {
        method: c"POST".as_ptr(),
        content: Header {
            name: c"Content-Type".as_ptr(),
            value: c"application/json".as_ptr(),
        },
        accept: Header {
            name: c"Accept".as_ptr(),
            value: c"text/event-stream, application/json".as_ptr(),
        },
        authorization: Header {
            name: c"Authorization".as_ptr(),
            value: if key.is_empty() {
                std::ptr::null()
            } else {
                c"Bearer ".as_ptr()
            },
        },
        timeout: IDLE_SECONDS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn outbound_plan_does_not_echo_credentials_and_rejects_header_injection() {
        for key in ["a\r\nb", "x\0", "\u{85}", "\u{2028}", "\u{2029}"] {
            assert!(request(key).is_none());
        }
        assert!(request("").unwrap().authorization.value.is_null());
        let plan = request("fixture").unwrap();
        assert_eq!(plan.timeout, 90);
        // SAFETY: all three nonempty header values point to static C literals.
        unsafe {
            assert_eq!(CStr::from_ptr(plan.authorization.value), c"Bearer ");
            assert_eq!(CStr::from_ptr(plan.content.value), c"application/json");
            assert_eq!(
                CStr::from_ptr(plan.accept.value),
                c"text/event-stream, application/json"
            );
        }
    }
}
