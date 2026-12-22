//! User operations shared by the GPUI desktop and system event adapters.
//! This layer must remain independent of any particular UI or window system.
pub mod ai;
pub mod capture;
mod commands;
pub mod content;
pub mod delivery;
pub mod editor;
pub mod filters;
pub mod follow_up;
pub mod images;
pub mod input;
pub mod inspector;
pub mod library;
pub mod local;
pub mod management;
pub mod markup;
pub mod notes;
pub mod operations;
pub mod pages;
pub mod permissions;
pub mod pins;
pub mod platform;
pub mod preferences;
pub mod qr;
pub mod recording;
pub mod removal;
pub mod script;
pub mod startup;
pub mod windows;
pub mod workspace;

pub use commands::{Action, BatchRecord, Command, Destination, Services, Surface, dispatch};
pub use commands::{BrowserBatch, BrowserCommand, BrowserContext, BrowserEffect, LibraryPanels};
