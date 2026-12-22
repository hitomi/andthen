//! Keyboard movement shares the crop worker and annotation mapping with a drag.
use super::{
    Lease, Phase, Scene,
    freeze::{Camera, Crop, Intent},
    route::{Event, KEY},
};
use andthen_core::{
    Point,
    graphics::{
        desktop,
        keyboard::{self, Command, Key},
    },
};

impl Scene {
    pub(super) fn repeated_nudge(&self, input: &Event, editor: bool) -> Option<u8> {
        if editor
            || input.phase != KEY
            || self.phase != Phase::Selecting
            || self.surface.nudge.is_none()
        {
            return None;
        }
        keyboard::nudge(Key {
            code: input.code,
            primary: input.primary,
            shift: input.shift,
            other: input.control || input.option,
            ..Default::default()
        })
        .map(|action| action as u8)
    }
}

impl Lease {
    /// Consume arrow keys at display edges as well. During a key burst the
    /// next step starts at the latest preview, not at the last sampled image.
    pub fn nudge(&self, camera: &impl Camera, command: u8) -> bool {
        let step = match command {
            n if n == Command::NudgeLeft as u8 => Point::new(-1., 0.),
            n if n == Command::NudgeRight as u8 => Point::new(1., 0.),
            n if n == Command::NudgeUp as u8 => Point::new(0., 1.),
            n if n == Command::NudgeDown as u8 => Point::new(0., -1.),
            _ => return false,
        };
        let frame = {
            let mut scene = self.change();
            if scene.selection.width <= 0.
                || scene.selection.height <= 0.
                || scene.picking()
                || scene
                    .document
                    .as_ref()
                    .is_none_or(|doc| doc.art.editing_text())
            {
                return false;
            }
            let origin = scene.surface.nudge.unwrap_or(scene.selection);
            let Some(target) = desktop::nudge(scene.rasters(), origin, step) else {
                return true;
            };
            if let Some(pending) = &mut scene.surface.nudge {
                *pending = target;
                return true;
            }
            target
        };
        Crop::start(self, camera, frame, Intent::Nudge)
    }
}
