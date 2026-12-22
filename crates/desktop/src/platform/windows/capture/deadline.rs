//! A single acquisition budget includes dispatch, display enumeration, both
//! worker queues, and GDI setup. Converting already captured pixels has no
//! deadline. A later topology change is not a replay of the original shortcut.
use std::time::Instant;

#[derive(Clone, Copy)]
pub(crate) enum Deadline {
    Triggered(Instant),
    LayoutChanged,
}

impl Deadline {
    pub(crate) fn valid_at(self, now: Instant) -> bool {
        match self {
            Self::Triggered(pressed) => now
                .checked_duration_since(pressed)
                .is_some_and(andthen_application::workspace::timely),
            Self::LayoutChanged => true,
        }
    }

    /// Invoke the device read only if the original request is still current.
    pub(crate) fn read_at<T>(self, now: Instant, read: impl FnOnce() -> T) -> Option<T> {
        self.valid_at(now).then(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn queue_admission_does_not_authorize_a_late_device_read() {
        let pressed = Instant::now();
        let deadline = Deadline::Triggered(pressed);
        assert!(deadline.valid_at(pressed + Duration::from_millis(12)));
        let late = pressed + Duration::from_micros(320_001);
        assert_eq!(
            deadline.read_at(late, || -> bool { panic!("late desktop read") }),
            None
        );
    }

    #[test]
    fn all_monitors_and_pin_patches_share_one_trigger() {
        let pressed = Instant::now();
        let deadline = Deadline::Triggered(pressed);
        let limit = pressed + Duration::from_millis(320);
        assert_eq!(deadline.read_at(limit, || 1), Some(1));
        let later = limit + Duration::from_millis(1);
        assert_eq!(deadline.read_at(later, || 2), None);
        assert_eq!(Deadline::LayoutChanged.read_at(later, || 3), Some(3));
    }
}
