//! The manager is a projection of registered windows, never a second list
//! indexed by document ID. A preview may arrive after its window is gone.
use super::Registry;
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub effect: u8,
    pub mode: u8,
    pub note: bool,
    pub video: bool,
    pub editable: bool,
    pub folded: bool,
    pub hidden: bool,
    pub pass: bool,
    pub custom_speed: Option<f32>,
    pub width: u32,
    pub height: u32,
    pub thumbnail: Option<Arc<[u8]>>,
}

#[derive(Default, Debug, PartialEq)]
#[repr(C)]
pub struct Action {
    pub(super) value: f64,
    pub(super) command: u8,
}

fn speed(value: f64) -> Option<f32> {
    ((0.25..=3.).contains(&value) && (value * 4.).fract() == 0.).then_some(value as f32)
}

impl Row {
    pub(super) fn change(&self, op: &str, value: &str) -> Option<Action> {
        let (command, value) = match op {
            "pass" => (1, flag(value, self.pass)?),
            "mode" => (
                2,
                match value {
                    "still" => 0.,
                    "bounce" => 1.,
                    "follow" => 2.,
                    "dodge" => 3.,
                    _ => return None,
                },
            ),
            "speed" if value.is_empty() => (3, 0.),
            "speed" => (3, f64::from(speed(value.parse().ok()?)?)),
            "edit" if self.editable => (4, 0.),
            "fold" => (5, flag(value, self.folded)?),
            "hide" => (6, flag(value, self.hidden)?),
            "close" => (7, 0.),
            _ => return None,
        };
        Some(Action { command, value })
    }
}

fn flag(value: &str, current: bool) -> Option<f64> {
    let desired = value.parse::<bool>().ok()?;
    (desired != current).then_some(f64::from(desired))
}

impl Registry {
    pub fn manager(&self) -> Vec<Row> {
        self.windows
            .iter()
            .filter_map(|w| self.views.get(&w.id).cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_flags_stale_speed_and_editing_non_images_are_ignored() {
        let row = Row {
            folded: true,
            ..Row::default()
        };
        assert!(row.change("fold", "true").is_none());
        assert_eq!(row.change("fold", "false").unwrap().command, 5);
        assert!(row.change("speed", "3.25").is_none() && row.change("speed", "1.2").is_none());
        assert_eq!(row.change("speed", "0.5").unwrap().value, 0.5);
        assert!(row.change("edit", "").is_none());
    }
}
