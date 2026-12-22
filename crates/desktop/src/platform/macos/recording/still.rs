use super::*;
use crate::recorder::driver::still::{acquired, complete};
use andthen_application::recording::snapshot::Input;
use std::ffi::c_char;
impl Driver {
    pub(crate) fn acquire_still(&self, plan: Plan, ticket: u64) {
        let Some(source) = self.source(plan) else {
            return complete(ticket, Input::Cancelled, "");
        };
        let mut request = Request::capture(Op::Frame, self.display_id(), source);
        request.ticket = ticket;
        self.issue(request)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_recorder_still(
    ticket: u64,
    image: *const std::ffi::c_void,
    error: *const c_char,
) {
    if image.is_null() {
        return complete(
            ticket,
            if error.is_null() {
                Input::Cancelled
            } else {
                Input::Error
            },
            unsafe { bridge::text(error) },
        );
    }
    // SAFETY: the CGImage is only lent for the synchronous callback.
    let image = unsafe { frame::Frame::retain(image) };
    acquired(ticket, move || image?.encode());
}
