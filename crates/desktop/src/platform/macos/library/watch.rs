//! The subscription lifetime follows the GPUI library window. No native
//! window object, document, or selection is retained by a notification.
use super::{super::schedule, Work};
use block2::RcBlock;
use objc2::{
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSApplicationDidBecomeActiveNotification, NSWorkspace, NSWorkspaceDidMountNotification,
    NSWorkspaceDidUnmountNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue, NSString};
use std::{cell::RefCell, ptr::NonNull};

struct Token {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}
impl Token {
    fn new(center: Retained<NSNotificationCenter>, name: &NSString, call: fn()) -> Self {
        let block = RcBlock::new(move |_: NonNull<NSNotification>| call());
        // SAFETY: the callback captures no borrowed state, runs on the main
        // queue, and the registration is removed from this center on drop.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        Self { center, token }
    }
}
impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: this token came from this center and is used exactly once.
        unsafe { self.center.removeObserver((*self.token).as_ref()) }
    }
}
thread_local! {static EVENTS:RefCell<Vec<Token>>=const{RefCell::new(Vec::new())};}
pub(super) fn start() {
    let volumes = NSWorkspace::sharedWorkspace().notificationCenter();
    let mount = || {
        schedule(Work::Reload);
        schedule(Work::RefreshStorage(true));
    };
    // SAFETY: AppKit exports these notification names on all supported systems.
    EVENTS.replace(unsafe {
        vec![
            Token::new(volumes.clone(), NSWorkspaceDidMountNotification, mount),
            Token::new(volumes, NSWorkspaceDidUnmountNotification, mount),
            Token::new(
                NSNotificationCenter::defaultCenter(),
                NSApplicationDidBecomeActiveNotification,
                || schedule(Work::Project),
            ),
        ]
    });
}
pub(super) fn stop() {
    EVENTS.take();
}
pub(in crate::platform::macos) fn labels(reference: f64) -> (String, String) {
    use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle};
    thread_local! {
        static FORMAT:(Retained<NSDateFormatter>,Retained<NSDateFormatter>)={
            let day=NSDateFormatter::new();
            day.setDoesRelativeDateFormatting(true);
            day.setDateStyle(NSDateFormatterStyle::MediumStyle);
            let time=NSDateFormatter::new();
            time.setTimeStyle(NSDateFormatterStyle::ShortStyle);
            (day,time)
        };
    }
    objc2::rc::autoreleasepool(|_| {
        FORMAT.with(|(day, time)| {
            let date = NSDate::dateWithTimeIntervalSince1970(reference + 978307200.);
            (
                day.stringFromDate(&date).to_string(),
                time.stringFromDate(&date).to_string(),
            )
        })
    })
}
