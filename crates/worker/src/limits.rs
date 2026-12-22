use std::{process, thread, time::Duration};

pub const CODE: usize = 128 * 1024;
pub const TEXT: usize = 4 * 1024 * 1024;
pub const WIRE: usize = 28 * 1024 * 1024;
pub const TIME: Duration = Duration::from_secs(3);
pub const HEAP: usize = 192 * 1024 * 1024;
pub const STACK: usize = 512 * 1024;
const PROCESS: usize = 256 * 1024 * 1024;

#[cfg(unix)]
fn peak_bytes() -> Option<usize> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage fills the supplied structure on success.
    let rss = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init().ru_maxrss as usize
    };
    Some(if cfg!(target_os = "macos") {
        rss
    } else {
        rss.saturating_mul(1024)
    })
}

#[cfg(windows)]
fn peak_bytes() -> Option<usize> {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle and the size
    // matches the writable structure that remains alive for this call.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some(counters.PeakWorkingSetSize)
}

/// Covers native allocations and time spent outside JS interrupt checks.
/// Lives exactly as long as the one-job worker; the parent can also cancel it.
pub fn monitor() {
    thread::spawn(|| {
        let start = std::time::Instant::now();
        loop {
            match peak_bytes() {
                Some(bytes) if bytes > PROCESS => process::exit(74),
                None => process::exit(1),
                _ => {}
            }
            if start.elapsed() >= TIME {
                process::exit(75);
            }
            thread::sleep(Duration::from_millis(25));
        }
    });
}
