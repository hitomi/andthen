#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    andthen_desktop::run_windows();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Windows target requires Windows.");
    std::process::exit(1);
}
