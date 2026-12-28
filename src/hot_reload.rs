use gpui::App;
use std::{env, process::Command};

pub fn init() {
    // dx launches a new process for full builds. Patches reuse the running one.
    if env::var_os("ANDTHEN_PRUNE_DX").is_some()
        && let Some(session) = env::var_os("DIOXUS_SESSION_CACHE_DIR")
    {
        let python = if cfg!(windows) { "python" } else { "python3" };
        if let Err(err) = Command::new(python)
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/prune-dx.py"))
            .arg(session)
            .status()
        {
            eprintln!("Skipping dx cache cleanup: could not run {python}: {err}");
        }
    }

    #[cfg(target_os = "macos")]
    crate::platform::init_hot_reload();
}

// Resolve a concrete function on each invocation, before the callback is
// erased into dyn Fn. The closure's captured state stays with its owner.
pub fn callback<F: Fn(&mut App) + 'static>(run: F) -> impl Fn(&mut App) {
    #[inline(never)]
    fn invoke<F: Fn(&mut App)>(run: &F, cx: &mut App) {
        run(cx);
    }

    move |cx| subsecond::HotFn::current(invoke::<F>).call((&run, cx))
}
