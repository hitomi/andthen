//! The shipping executable owns the event loop. Swift supplies a table of
//! AppKit operations and has no main function in this build.
#[cfg(target_os = "macos")]
fn main() {
    use andthen_application::startup::Entry;
    use std::os::unix::process::CommandExt;
    unsafe extern "C" {
        fn andthen_install_macos(host: *mut andthen_desktop::MacHost);
        fn kill(pid: i32, signal: i32) -> i32;
    }
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let entry = Entry::parse(
        &args
            .iter()
            .map(|arg| arg.to_str().unwrap_or_default())
            .collect::<Vec<_>>(),
    );
    match entry {
        Entry::ScriptWorker => {
            let Some(helper) = std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.parent()?.join("Helpers/andthen-worker")))
            else {
                std::process::exit(1)
            };
            let _ = std::process::Command::new(helper)
                .arg("--andthen-script-worker")
                .exec();
            std::process::exit(1)
        }
        Entry::Desktop {
            wait_for: Some(pid),
            ..
        } => {
            // Signal zero checks for a previous process without signalling it.
            let running = || unsafe { kill(pid, 0) == 0 };
            for _ in 0..150 {
                if !running() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100))
            }
            if running() {
                std::process::exit(1)
            }
        }
        _ => (),
    }
    let english = andthen_desktop::prepare_language();
    let mut host = std::mem::MaybeUninit::uninit();
    // SAFETY: the adapter initializes every callback on the main thread and
    // retains all native objects until process termination.
    let host = unsafe {
        andthen_install_macos(host.as_mut_ptr());
        host.assume_init()
    };
    andthen_desktop::run_mac(host, english, entry);
}
#[cfg(not(target_os = "macos"))]
fn main() {
    compile_error!("The mac-adapter feature requires macOS.");
}
