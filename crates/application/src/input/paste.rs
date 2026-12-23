//! A paste of one entry has no queue. An explicit sequence retains its
//! order and cursor while each confirmed step uses the same delivery path.
pub mod native;
mod session;
use andthen_core::input::clipboard::{control::Entry, history::Cursor};
pub(crate) use session::Session;
pub use session::{Caption, Progress};
