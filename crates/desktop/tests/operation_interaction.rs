//! Build andthen-worker first. No personal library, clipboard or device data.
fn main() {
    let worker = std::env::var_os("ANDTHEN_TEST_WORKER")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let executable = std::env::current_exe().ok()?;
            let profile = executable
                .ancestors()
                .find(|p| p.ends_with("release") || p.ends_with("debug"))?;
            Some(profile.join(format!("andthen-worker{}", std::env::consts::EXE_SUFFIX)))
        })
        .expect("Set ANDTHEN_TEST_WORKER to an absolute worker path");
    assert!(
        worker.is_absolute() && worker.is_file(),
        "Build andthen-worker or set ANDTHEN_TEST_WORKER to its absolute path"
    );
    andthen_desktop::exercise_operations(worker);
}
