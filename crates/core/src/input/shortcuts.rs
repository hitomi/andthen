//! Shortcut assignment policy. The platform adapter supplies a normalized
//! printable key (or FUNCTION), modifier bits and existing registrations.
pub mod workspace;

const FUNCTION: u8 = 128;
const PRIMARY: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const CONTROL: u8 = 8;

pub fn andthen_shortcut_valid(key: u8, modifiers: u8) -> bool {
    if key == 0
        || key > FUNCTION
        || modifiers & !(PRIMARY | SHIFT | ALT | CONTROL) != 0
        || modifiers & (PRIMARY | ALT | CONTROL) == 0
    {
        return false;
    }
    let reserved = match modifiers {
        PRIMARY => b" CVAFZXBIUQW,HMS".contains(&key),
        m if m == PRIMARY | SHIFT => matches!(key, b'V' | b'Z'),
        m if m == PRIMARY | SHIFT | ALT => key == b'V',
        m if m == CONTROL || m == CONTROL | SHIFT => key == b'Z',
        _ => false,
    };
    !reserved
}

#[repr(i32)]
pub enum Binding {
    Invalid,
    Reuse,
    Conflict,
    Acquire,
    Probe,
}

// Registration is transactional. Keep the previous registration alive while
// acquiring its replacement, and release a scoped probe immediately.
pub fn andthen_shortcut_binding(
    valid: bool,
    same: bool,
    conflict: bool,
    scoped: bool,
    active: bool,
) -> Binding {
    if !valid {
        Binding::Invalid
    } else if same {
        Binding::Reuse
    } else if conflict {
        Binding::Conflict
    } else if scoped && !active {
        Binding::Probe
    } else {
        Binding::Acquire
    }
}

pub fn andthen_input_allowed(
    enabled: bool,
    allowlist: bool,
    known: bool,
    blocked: bool,
    allowed: bool,
) -> bool {
    enabled
        && if allowlist {
            known && allowed
        } else {
            !blocked
        }
}
