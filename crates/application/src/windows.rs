//! Window requests from the OS are intents, not presentation decisions.
//! Keep the last committed library section even when its window is closed.
//! The desktop owns GPUI handles and returns platform work to the main thread.
pub use andthen_core::browse::navigation::Section;

#[derive(Default)]
pub struct Windows {
    current: Section,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenLibrary {
    pub section: Section,
    pub target: Option<[u8; 16]>,
    pub refresh: bool,
}
impl Windows {
    pub fn committed(&mut self, name: &str) {
        if let Some(section) = Section::parse(name) {
            self.current = section;
        }
    }
    pub fn open(&mut self, section: Option<Section>, target: Option<[u8; 16]>) -> OpenLibrary {
        let refresh = section.is_none();
        self.current = section.unwrap_or(self.current);
        OpenLibrary {
            section: self.current,
            target: target.filter(|_| !refresh),
            refresh,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopen_preserves_section_not_a_stale_jump() {
        let mut router = Windows::default();
        let id = [7; 16];
        assert_eq!(router.open(Some(Section::Notes), Some(id)).target, Some(id));
        router.committed("followUps");
        router.committed("tab.general");
        assert_eq!(
            router.open(None, Some(id)),
            OpenLibrary {
                section: Section::FollowUps,
                target: None,
                refresh: true
            }
        );
        assert_eq!(router.open(None, None).section, Section::FollowUps);
    }
}
