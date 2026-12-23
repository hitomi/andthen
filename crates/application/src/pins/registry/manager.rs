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

impl Registry {
    pub fn manager(&self) -> Vec<Row> {
        self.instances()
            .map(|(id, pin)| pin.row(self, id))
            .collect()
    }
}
