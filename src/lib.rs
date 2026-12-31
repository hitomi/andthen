pub mod actions;
pub mod clipboard_history;
mod content;
pub use content::Content;
pub mod library;
pub mod ocr;

// Clipboard history stores absolute paths. Keep existing installations in place.
pub fn app_dir(base: std::path::PathBuf) -> std::path::PathBuf {
    let previous = base.join("AndThen Next");
    if previous.is_dir() {
        previous
    } else {
        base.join("AndThen")
    }
}
