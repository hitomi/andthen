//! C entry points for the lifetime of one ScreenCaptureKit writer and
//! synchronous samples borrowed from the AVFoundation decoder.
use super::{Destination, Lease};
use andthen_application::recording::register::take::{
    Edit, POSTER, Poster, Sample, Span, Track, track,
};
use std::ffi::c_void;

/// # Safety
/// Release the device callback reference once its final event has returned.
/// The owning recording session is retired separately by Application.
#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_recording_release(session: *mut Lease) {
    if !session.is_null() {
        drop(unsafe { Box::from_raw(session) });
    }
}

// The native delegate owns one clone. Neither it nor the video decoder
// supplies a file path, object identity or decision to archive a movie.
#[unsafe(no_mangle)]
extern "C" fn andthen_movie_unbind(_output: Box<Destination>) {}
#[unsafe(no_mangle)]
extern "C" fn andthen_movie_vacant(output: &Destination) -> bool {
    output.vacant()
}
#[unsafe(no_mangle)]
extern "C" fn andthen_movie_started(output: &Destination) {
    output.started()
}
#[unsafe(no_mangle)]
extern "C" fn andthen_movie_ended(output: &Destination) {
    output.ended()
}

#[repr(C)]
struct Probe {
    track: Track,
    poster: Poster,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_movie_track(
    timing: Span,
    enabled: bool,
    playable: bool,
    audio: bool,
    base: *const Edit,
    count: usize,
) -> Probe {
    let segments =
        if count == 0 || base.is_null() || count > isize::MAX as usize / size_of::<Edit>() {
            &[][..]
        } else {
            // SAFETY: AVFoundation lends a contiguous edit list until this call returns.
            unsafe { std::slice::from_raw_parts(base, count) }
        };
    let track = track(timing, enabled, playable, audio, segments);
    Probe {
        track,
        poster: POSTER,
    }
}

type Read = extern "C" fn(*const c_void, usize, usize, *mut u8) -> bool;
#[unsafe(no_mangle)]
extern "C" fn andthen_movie_boundary(
    sample: Sample,
    context: *const c_void,
    read: Option<Read>,
) -> bool {
    // A block buffer may be fragmented. Read only its small length prefixes,
    // with no second allocation of a large compressed frame.
    sample.valid(|offset, bytes| {
        read.is_some_and(|f| {
            !context.is_null() && f(context, offset, bytes.len(), bytes.as_mut_ptr())
        })
    })
}
