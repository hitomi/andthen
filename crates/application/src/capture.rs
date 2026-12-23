//! Capture scenes keep the selection and editor. Delivery consumes one
//! rendered picture and reports only window changes back to the host.
pub mod delivery;
pub mod edit;
pub(crate) mod first;
pub mod recognition;
pub mod region;
pub mod scene;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Prepare,
    Suspend,
    Release,
    RetainFocus,
    Close,
    PinClose,
    Recover,
    #[cfg(test)]
    Report,
    #[cfg(test)]
    Copy,
    #[cfg(test)]
    Save,
    #[cfg(test)]
    Notice,
}
