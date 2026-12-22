//! Exactly one active workbench or the editor owning the event's window.
//! Resolve again per event, never retain the borrowed OS handle across a task.
use super::screens;
use crate::capture::{canvas, host};
use andthen_application::{
    capture::scene::{Lease, route::Event},
    markup::{Artwork, PointerLayout, viewport},
};
use andthen_core::{Point, graphics::keyboard::Command};
use std::ffi::c_void;

pub(super) struct Target {
    pub id: u64,
    pub palette: u64,
    pub scene: Lease,
    art: Option<Artwork>,
    raw: *mut c_void,
}
impl Target {
    pub(super) fn resolve(raw: *mut c_void) -> Option<Self> {
        let (id, palette, scene, art) = if let Some((id, s)) = screens::active() {
            let art = canvas::current(&s).map(|c| c.art.clone());
            (id, super::screens::picker(id).map_or(0, |p| p.0), s, art)
        } else if let Some((palette, s, a)) = host::editor_target(raw) {
            (0, palette, s, Some(a))
        } else {
            return None;
        };

        Some(Self {
            id,
            palette,
            scene,
            art,
            raw,
        })
    }
    fn pixels(&self) -> Point {
        self.art
            .as_ref()
            .map(|a| PointerLayout::new(a.clone(), self.scene.clone()).pixels())
            .unwrap_or_default()
    }
    pub(super) fn wheel(&self, p: Point, delta: i64, timestamp: f64) -> bool {
        let (scene, id, palette, pixels) = (&self.scene, self.id, self.palette, self.pixels());
        if id != 0 && !screens::contains(id, self.raw) || viewport::cropping(palette) {
            return false;
        }
        let Some(art) = self.art.as_ref() else {
            return false;
        };
        let (area, scale) = {
            let s = scene.read();
            let area = s.selection();
            if s.gesture_active() || s.picking() || !area.contains(p) || s.toolbar().0 {
                return false;
            }
            if id == 0 {
                (area, pixels.x / area.width)
            } else {
                andthen_core::graphics::desktop::canvas_at(s.rasters(), area, pixels, p)
            }
        };
        let local = Point::new(
            (p.x - area.x) * pixels.x / area.width,
            (p.y - area.y) * pixels.y / area.height,
        );
        let Some(size) = art.wheel(local, scale, delta, timestamp) else {
            return false;
        };
        host::redraw(palette);
        host::wheel(palette, p, &format!("{size:.1}"));
        true
    }

    pub(super) fn route(&self, mut event: Event) -> bool {
        let (scene, id, palette) = (&self.scene, self.id, self.palette);
        event.pixels = self.pixels();
        let result = screens::dispatch(scene, self.art.as_ref(), id, palette, self.raw, event);
        if result.failed {
            screens::close(scene);
            return true;
        }
        if result.command == Command::Close as u8 {
            host::escape(palette, true);
            return true;
        }
        if result.art != 0
            && let Some(canvas) = canvas::current(scene)
        {
            canvas.sync(false)
        }
        if result.repaint || result.art != 0 {
            if id == 0 {
                host::redraw(palette)
            } else {
                screens::repaint(scene)
            }
        }
        #[cfg(target_os = "macos")]
        if id != 0
            && (result.sync
                || event.phase == andthen_application::capture::scene::route::HOVER
                    && result.consume)
        {
            #[cfg(target_os = "macos")]
            super::input::cursor(scene.read().live())
        }
        result.consume
    }
}
