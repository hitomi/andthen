//! One freeze owns the exclusion list, previous-region intent, and the
//! generation of the desktop. Accepted pixels belong to the Rust workspace.
pub mod bitmap;
pub mod window;
use super::{Lease, Phase, Session, aim, keyboard};
use crate::capture::{delivery::Destination, region::Region};
use andthen_core::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Select,
    Previous,
    LayoutChanged,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Native,
    PinsChanged,
    InvalidDisplay,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    NoRegion,
    RegionFailed,
    DisplayFailed,
    CropFailed,
    SelectionPreserved,
    ScreenUnavailable,
    LayoutChanged,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Desktop,
    WithPins,
    Selection,
}

pub trait Camera {
    fn install(&self, frame: Frame) -> bool;
    type Pixels;
    fn crop(&self, job: Crop);
    fn refresh(&self);
    fn apply(&self, pixels: Self::Pixels);
    fn present(&self);
    fn cancel(&self);
    fn notice(&self, scene: &Lease, notice: Notice);
}

pub struct Freeze {
    scene: Lease,
    mode: Mode,
    ticket: u64,
    include_pins: bool,
    windows: Vec<u32>,
}

fn normalize(mut windows: Vec<u32>) -> Vec<u32> {
    windows.sort_unstable();
    windows.dedup();
    windows
}

impl Freeze {
    pub fn begin(
        scene: Lease,
        mode: Mode,
        origin: Option<String>,
        option: bool,
        windows: Vec<u32>,
    ) -> Option<Self> {
        let (ticket, include_pins) = {
            let mut live = scene.change();
            if !live.ready() || live.active.is_some() {
                return None;
            }
            // Attribution and pin visibility belong to this acquisition.
            live.origin = origin;
            live.aim.begin(option);
            live.surface.pins = keyboard::include_pins();
            live.active = Some(Session::desktop());
            live.review = None;
            live.next(Phase::Freezing);
            (live.ticket, live.pins())
        };
        Some(Self {
            scene,
            mode,
            ticket,
            include_pins,
            windows: normalize(windows),
        })
    }
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
    pub fn previous(&self) -> bool {
        self.mode == Mode::Previous
    }
    pub fn pins(&self) -> (&[u32], bool) {
        (&self.windows, self.include_pins)
    }
    /// Check the originating acquisition before publishing its device frames.
    /// A newer acquisition can have the same screens and workspace.
    pub fn pending(&self) -> bool {
        let live = self.scene.read();
        live.ticket == self.ticket && live.phase == Phase::Freezing
    }
    fn settle(&self) -> bool {
        if !self.pending() {
            return false;
        }
        self.scene.change().phase = Phase::Ready;
        true
    }
    fn fail(self, camera: &impl Camera, problem: Failure) -> Result<(), Failure> {
        if !self.settle() {
            return Ok(());
        }
        camera.cancel();
        Err(problem)
    }
    /// The device may call back while installing or accepting pixels. Never
    /// hold a scene borrow across a callback or continue on a replaced canvas.
    pub fn receive(
        self,
        camera: &impl Camera,
        windows: Option<Vec<u32>>,
        pointer: Point,
        option: bool,
        previous: Option<&Region>,
    ) -> Result<(), Failure> {
        if !self.pending() {
            return Ok(());
        }
        let Some(windows) = windows else {
            return self.fail(camera, Failure::Native);
        };
        if self.windows != normalize(windows) {
            return self.fail(camera, Failure::PinsChanged);
        }
        if !camera.install(if self.include_pins {
            Frame::WithPins
        } else {
            Frame::Desktop
        }) {
            return self.fail(camera, Failure::InvalidDisplay);
        }
        if !self.settle() {
            return Ok(());
        }
        self.scene.change().aim(aim::Navigation {
            event: aim::INSTALL,
            point: pointer,
            option,
            ..Default::default()
        });
        // A missing previous area needs a mounted desktop for its notice.
        // A successful global repeat must never flash the desktop first.
        let notice = if self.previous() {
            match restore(&self.scene, camera, previous, true) {
                Ok(true) => return Ok(()),
                Err(notice) => Some(notice),
                _ => None,
            }
        } else {
            (self.mode == Mode::LayoutChanged).then_some(Notice::LayoutChanged)
        };
        let current = {
            let live = self.scene.read();
            matches!(live.active, Some(Session::Desktop)) && live.ready()
        };
        if current {
            camera.present();
            if let Some(notice) = notice
                && self.scene.read().ticket == self.ticket
            {
                camera.notice(&self.scene, notice)
            }
        }
        Ok(())
    }
}

/// The in-canvas shortcut only restores geometry. Global repeat additionally
/// submits the exact newly mounted selection through the normal commit path.
pub fn select_previous(scene: &Lease, camera: &impl Camera, previous: Option<&Region>) -> bool {
    restore(scene, camera, previous, false).unwrap_or_else(|notice| {
        camera.notice(scene, notice);
        false
    })
}

fn restore(
    scene: &Lease,
    camera: &impl Camera,
    previous: Option<&Region>,
    repeat: bool,
) -> Result<bool, Notice> {
    let region = {
        let live = scene.read();
        if !matches!(live.active, Some(Session::Desktop))
            || !live.can_edit()
            || live.historical()
            || live.selection.width > 0.
            || live.live()
        {
            return Ok(false);
        }
        previous.and_then(|r| r.resolve(&live.displays))
    };
    let rect = region.ok_or(Notice::NoRegion)?;

    Ok(Crop::start(
        scene,
        camera,
        rect,
        Intent::Previous { repeat },
    ))
}

impl Lease {
    pub fn confirm_display(&self, camera: &impl Camera, frame: Rect) {
        {
            let scene = self.read();
            if !scene.display_mode()
                || scene.picking()
                || scene.focus(scene.rasters(), false).target != frame
                || scene
                    .displays
                    .get(scene.active_monitor())
                    .is_none_or(|display| {
                        display.frame != [frame.x, frame.y, frame.width, frame.height]
                    })
            {
                return;
            }
        }
        Crop::start(self, camera, frame, Intent::Display);
    }

    pub fn select_pixels(&self, camera: &impl Camera, frame: Rect, release: Point, snapped: bool) {
        Crop::start(self, camera, frame, Intent::Pointer { release, snapped });
    }
    pub fn recompose_pixels(&self, camera: &impl Camera) {
        let selection = self.read().selection;
        Crop::start(self, camera, selection, Intent::Pins);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Intent {
    Pointer { release: Point, snapped: bool },
    Previous { repeat: bool },
    Display,
    Nudge,
    Pins,
}

/// Only the raster request may cross the worker boundary. The lease and
/// delivery intent stay on the event loop until this exact crop returns.
pub struct Crop {
    scene: Lease,
    ticket: u64,
    revision: u64,
    previous: Rect,
    intent: Intent,
    pub frame: Rect,
    pub pins: bool,
}
impl Crop {
    pub(super) fn start(scene: &Lease, camera: &impl Camera, frame: Rect, intent: Intent) -> bool {
        let job = {
            let mut live = scene.change();
            let recompose = matches!(intent, Intent::Pins);
            let expected = if recompose {
                Phase::Recomposing
            } else {
                Phase::Ready
            };
            if live.phase != expected
                || !matches!(live.active, Some(Session::Desktop))
                || live.suspended
                || live.historical()
                || live.gesture_active()
            {
                return false;
            }
            live.next(if recompose {
                Phase::Recomposing
            } else {
                Phase::Selecting
            });
            live.surface.nudge = matches!(intent, Intent::Nudge).then_some(frame);
            Self {
                scene: scene.clone(),
                ticket: live.ticket,
                revision: live.revision(),
                previous: live.selection,
                intent,
                frame,
                pins: live.pins(),
            }
        };
        camera.crop(job);
        true
    }
    pub fn complete<C: Camera>(self, camera: &C, pixels: Option<(C::Pixels, Point)>) {
        let scene = &self.scene;
        let is_pins = matches!(self.intent, Intent::Pins);
        let phase = if is_pins {
            Phase::Recomposing
        } else {
            Phase::Selecting
        };
        let (valid, target) = {
            let mut live = scene.change();
            if live.ticket != self.ticket || live.phase != phase {
                return;
            }
            let valid = live.selection == self.previous
                && live.revision() == self.revision
                && live.pins() == self.pins
                && !live.suspended
                && !live.historical()
                && matches!(live.active, Some(Session::Desktop));
            (valid, live.surface.nudge.take())
        };
        // Keep one worker request in flight. A burst moves the preview on
        // every key, but only the final accepted rectangle remaps the marks.
        if valid && let Some(frame) = target.filter(|r| *r != self.frame) {
            drop(pixels);
            if frame == self.previous {
                scene.change().phase = Phase::Ready;
                camera.refresh();
            } else {
                scene.change().surface.nudge = Some(frame);
                camera.crop(Self { frame, ..self });
            }
            return;
        }
        let editor = scene.editor();
        let pixels = pixels.filter(|(_, size)| {
            valid
                && self.frame.width > 0.
                && self.frame.height > 0.
                && (self.previous.width > 0.) == editor.is_some()
                && editor
                    .as_ref()
                    .is_none_or(|e| is_pins || e.art.remap_region(scene, self.frame, *size))
        });
        if is_pins {
            scene.finish_switch(pixels.is_some());
        } else {
            scene.change().phase = Phase::Ready;
        }
        let Some((pixels, _)) = pixels else {
            if matches!(self.intent, Intent::Previous { repeat: true }) {
                camera.present()
            } else {
                camera.refresh()
            }
            let issue = match self.intent {
                Intent::Previous { .. } => Notice::RegionFailed,
                Intent::Display => Notice::DisplayFailed,
                _ => Notice::CropFailed,
            };
            camera.notice(scene, issue);
            return;
        };
        match self.intent {
            Intent::Pointer { release, snapped } => {
                scene
                    .change()
                    .commit_region(self.frame, Some(release), snapped)
            }
            Intent::Previous { .. } | Intent::Display | Intent::Nudge => {
                scene.change().commit_region(self.frame, None, false)
            }
            Intent::Pins => {}
        }
        camera.apply(pixels);
        {
            let live = scene.read();
            if live.ticket != self.ticket
                || !live.ready()
                || !matches!(live.active, Some(Session::Desktop))
                || live.selection != self.frame
            {
                return;
            }
        }
        if matches!(
            self.intent,
            Intent::Previous { repeat: true } | Intent::Display
        ) {
            if !scene.submit(Destination::Confirm) {
                camera.present()
            }
        } else {
            camera.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{edit::ReadIntent, region::Display, scene::EditorPort};
    use std::{cell::Cell, rc::Rc};

    const MONITOR: Display = Display {
        frame: [-800., 40., 800., 1200.],
        scale: 2.,
        rotation: 90.,
        identity: [1; 16],
    };

    #[derive(Default)]
    struct Device {
        scene: Lease,
        notices: Cell<Option<Notice>>,
        shows: Cell<u8>,
        copies: Cell<u8>,
        fail: Cell<bool>,
        close: Cell<bool>,
        applied: Cell<u8>,
        defer: Cell<bool>,
        pending: Cell<Option<Crop>>,
        replace_on_install: Cell<bool>,
    }
    impl Camera for Device {
        fn install(&self, _: Frame) -> bool {
            if self.replace_on_install.take() {
                self.cancel();
                Freeze::begin(
                    self.scene.clone(),
                    Mode::Previous,
                    Some("new".into()),
                    false,
                    vec![],
                )
                .unwrap();
                return !self.fail.get();
            }
            self.scene.change().install_displays(
                [(MONITOR, Point::new(1600., 2400.), None)],
                false,
                false,
                false,
            )
        }
        type Pixels = Rect;
        fn refresh(&self) {}
        fn crop(&self, job: Crop) {
            let rect = job.frame;
            if self.defer.get() {
                self.pending.replace(Some(job));
                return;
            }
            if self.close.get() {
                self.cancel()
            }
            job.complete(
                self,
                (!self.fail.get()).then_some((rect, Point::new(rect.width * 2., rect.height * 2.))),
            );
        }
        fn apply(&self, rect: Rect) {
            assert_eq!(self.scene.read().selection, rect);
            self.applied.set(self.applied.get() + 1);
        }
        fn present(&self) {
            self.shows.set(self.shows.get() + 1);
        }
        fn cancel(&self) {
            assert!(self.scene.retire());
        }
        fn notice(&self, scene: &Lease, notice: Notice) {
            assert!(scene.same(&self.scene));
            assert_eq!(self.shows.get(), 1, "notice must follow presentation");
            self.notices.set(Some(notice));
        }
    }
    impl EditorPort for Device {
        fn visible(&self) -> bool {
            false
        }
        fn deliver(self: Rc<Self>, command: Destination) -> bool {
            assert!(matches!(command, Destination::Confirm));
            assert_eq!(self.scene.read().phase, Phase::Delivering);
            self.copies.set(self.copies.get() + 1);
            true
        }
        fn dismiss(&self) {}
        fn open(self: Rc<Self>, _: Rect, _: bool, _: ReadIntent) -> bool {
            unreachable!()
        }
    }

    #[test]
    fn display_confirmation_only_submits_the_current_display_and_can_retry() {
        let camera = Rc::new(Device::default());
        let scene = &camera.scene;
        scene.bind_editor(camera.clone());
        let point = Point::new(-590., 80.);
        Freeze::begin(scene.clone(), Mode::Select, None, false, vec![])
            .unwrap()
            .receive(camera.as_ref(), Some(vec![]), point, false, None)
            .unwrap();
        let frame = Rect::new(-800., 40., 800., 1200.);
        scene.confirm_display(camera.as_ref(), frame);
        scene.change().toggle_display();
        assert_eq!(scene.change().point_at(point, false), frame);
        scene.confirm_display(camera.as_ref(), Rect::new(-600., 70., 120., 100.));
        assert_eq!(camera.copies.get(), 0);
        camera.fail.set(true);
        scene.confirm_display(camera.as_ref(), frame);
        assert_eq!(camera.notices.take(), Some(Notice::DisplayFailed));
        assert_eq!(scene.read().selection, Rect::default());
        camera.fail.set(false);
        scene.confirm_display(camera.as_ref(), frame);
        scene.confirm_display(camera.as_ref(), frame);
        assert_eq!(scene.read().selection, frame);
        assert!(!scene.read().has_target());
        assert_eq!(camera.copies.get(), 1);
        scene.unbind_editor();
    }

    #[test]
    fn nudge_coalesces_pending_keys_and_only_commits_the_final_sample() {
        use crate::capture::scene::route::{Event, KEY};
        use andthen_core::graphics::keyboard::{Command, RIGHT};
        let camera = Device::default();
        let scene = &camera.scene;
        let area = Rect::new(-600., 70., 120., 100.);
        let point = Point::new(-590., 80.);
        Freeze::begin(scene.clone(), Mode::Select, None, false, vec![])
            .unwrap()
            .receive(&camera, Some(vec![]), point, false, None)
            .unwrap();
        scene
            .change()
            .frozen_windows([(1, 100, area, "App".to_owned(), false)]);
        assert_eq!(scene.change().point_at(point, false), area);
        scene.select_pixels(&camera, area, point, true);
        assert!(scene.read().has_target());
        let size = Point::new(240., 200.);
        let art =
            crate::markup::Artwork::restore(size, None, |_, _, _, _| Rect::default()).unwrap();
        scene.install_document(art, std::sync::Arc::new(image::RgbaImage::new(240, 200)));
        camera.defer.set(true);
        assert!(scene.nudge(&camera, Command::NudgeRight as u8));
        let initial = camera.pending.take().unwrap();
        let key = Event {
            phase: KEY,
            code: RIGHT,
            repeat: true,
            ..Default::default()
        };
        let modified = Event { shift: true, ..key };
        assert!(!scene.change().route(modified, None, false).native.consume);
        let repeat = scene.change().route(key, None, false).native;
        assert!(repeat.consume && scene.nudge(&camera, repeat.command));
        assert!(scene.nudge(&camera, Command::NudgeUp as u8));
        assert!(camera.pending.take().is_none());
        let expected = Rect::new(-599., 70.5, 120., 100.);
        assert_eq!(scene.read().focus(&[], false).target, expected);
        let rect = initial.frame;
        initial.complete(&camera, Some((rect, size)));
        assert_eq!(camera.applied.get(), 1);
        assert_eq!(scene.read().selection, area);
        assert!(scene.read().has_target());
        let final_job = camera.pending.take().unwrap();
        assert_eq!(final_job.frame, expected);
        final_job.complete(&camera, Some((expected, size)));
        assert_eq!(camera.applied.get(), 2);
        assert_eq!(scene.read().selection, expected);
        assert!(!scene.read().has_target());
        // Reversing the move before sampling finishes needs no new pixels.
        assert!(scene.nudge(&camera, Command::NudgeLeft as u8));
        let cancelled = camera.pending.take().unwrap();
        assert!(scene.nudge(&camera, Command::NudgeRight as u8));
        cancelled.complete(&camera, None);
        assert!(camera.pending.take().is_none());
        assert!(camera.notices.get().is_none());
        assert_eq!(scene.read().selection, expected);
        assert!(!scene.read().work().busy);
        camera.defer.set(false);
        camera.fail.set(true);
        assert!(scene.nudge(&camera, Command::NudgeDown as u8));
        assert_eq!(camera.notices.get(), Some(Notice::CropFailed));
        assert_eq!(scene.read().focus(&[], false).target, expected);
        assert!(!scene.read().work().busy);
    }

    #[test]
    fn pointer_crop_failure_recovers_and_closing_during_acquisition_discards_the_raster() {
        let camera = Device::default();
        let scene = &camera.scene;
        let area = Rect::new(-600., 70., 120., 100.);
        let start = || {
            Freeze::begin(scene.clone(), Mode::Select, None, false, vec![])
                .unwrap()
                .receive(&camera, Some(vec![]), area.origin(), false, None)
                .unwrap()
        };
        start();
        camera.fail.set(true);
        scene.select_pixels(&camera, area, area.origin(), false);
        assert_eq!(camera.notices.take(), Some(Notice::CropFailed));
        assert_eq!(scene.read().selection, Rect::default());
        camera.fail.set(false);
        scene.select_pixels(&camera, area, area.origin(), false);
        assert_eq!(scene.read().selection, area);
        camera.cancel();
        start();
        camera.close.set(true);
        scene.select_pixels(&camera, area, area.origin(), false);
        assert_eq!(camera.applied.get(), 1);
        assert!(camera.notices.get().is_none());
        assert!(scene.read().active.is_none());
    }

    #[test]
    fn old_display_frame_cannot_be_installed_during_the_next_acquisition() {
        let scene = Lease::default();
        let start = || Freeze::begin(scene.clone(), Mode::Select, None, false, vec![]).unwrap();
        let stale = start();
        assert!(stale.pending());
        assert!(scene.retire());
        let next = start();
        assert!(!stale.pending());
        assert!(next.pending());
        assert!(scene.retire());
    }

    #[test]
    fn a_late_freeze_cannot_replace_a_newer_request() {
        for fail in [false, true] {
            let camera = Device::default();
            let scene = &camera.scene;
            let begin = || Freeze::begin(scene.clone(), Mode::Select, None, false, vec![]);
            let prior = begin().unwrap();
            assert!(begin().is_none());
            let ticket = prior.ticket();
            camera.replace_on_install.set(true);
            camera.fail.set(fail);
            prior
                .receive(&camera, Some(vec![]), Point::default(), false, None)
                .unwrap();
            assert_ne!(scene.read().ticket, ticket);
            assert_eq!(scene.read().phase, Phase::Freezing);
            assert_eq!(scene.read().origin.as_deref(), Some("new"));
            assert_eq!(camera.shows.get(), 0);
            assert!(scene.retire());
        }
    }

    #[test]
    fn pending_crop_cannot_mutate_or_submit_a_replacement_freeze() {
        let camera = Device::default();
        let scene = &camera.scene;
        let area = Rect::new(-600., 70., 120., 100.);
        let start = || {
            Freeze::begin(scene.clone(), Mode::Select, None, false, vec![])
                .unwrap()
                .receive(&camera, Some(vec![]), area.origin(), false, None)
                .unwrap()
        };
        start();
        camera.defer.set(true);
        scene.select_pixels(&camera, area, area.origin(), false);
        let job = camera.pending.take().unwrap();
        assert!(scene.read().work().busy);
        assert!(scene.retire());
        start();
        job.complete(&camera, Some((area, Point::new(240., 200.))));
        assert_eq!(scene.read().selection, Rect::default());
        assert_eq!(camera.applied.get(), 0);
        assert_eq!(camera.copies.get(), 0);
        assert!(scene.can_change());
    }

    #[test]
    fn previous_command_in_the_canvas_only_selects_but_global_repeat_submits_once() {
        let area = Rect::new(-642., 86., 200., 155.);
        let region = Region::capture(area, &[MONITOR]).unwrap();
        for mode in [Mode::Select, Mode::Previous] {
            let camera = Rc::new(Device::default());
            let reader: Rc<dyn EditorPort> = camera.clone();
            camera.scene.bind_editor(reader);
            let job = Freeze::begin(
                camera.scene.clone(),
                mode,
                Some("Sample".into()),
                true,
                vec![3, 4],
            )
            .unwrap();
            job.receive(
                camera.as_ref(),
                Some(vec![4, 3, 3]),
                Point::default(),
                true,
                Some(&region),
            )
            .unwrap();
            if mode == Mode::Select {
                assert_eq!(camera.shows.get(), 1);
                assert!(select_previous(
                    &camera.scene,
                    camera.as_ref(),
                    Some(&region)
                ));
                assert!(!select_previous(
                    &camera.scene,
                    camera.as_ref(),
                    Some(&region)
                ));
                assert_eq!(camera.copies.get(), 0);
            } else {
                assert_eq!(camera.shows.get(), 0);
                assert_eq!(camera.copies.get(), 1);
            }
            assert_eq!(camera.scene.read().selection, area);
            assert_eq!(camera.scene.read().origin.as_deref(), Some("Sample"));
            camera.scene.unbind_editor();
        }
    }

    #[test]
    fn stale_or_changed_exclusions_do_not_install_pixels_and_missing_region_can_retry() {
        let camera = Device::default();
        let begin = || {
            Freeze::begin(
                camera.scene.clone(),
                Mode::Previous,
                None,
                false,
                vec![4, 5],
            )
            .unwrap()
        };
        let old = begin();
        camera.cancel();
        let job = begin();
        old.receive(&camera, Some(vec![4, 5]), Point::default(), false, None)
            .unwrap();
        assert!(camera.scene.read().displays.is_empty());
        assert_eq!(
            job.receive(&camera, Some(vec![4]), Point::default(), false, None),
            Err(Failure::PinsChanged)
        );
        assert!(camera.scene.read().active.is_none());
        begin()
            .receive(&camera, Some(vec![4, 5]), Point::default(), false, None)
            .unwrap();
        assert_eq!(camera.shows.get(), 1);
        assert_eq!(camera.notices.get(), Some(Notice::NoRegion));
        assert_eq!(camera.copies.get(), 0);
    }
}
