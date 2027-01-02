#![deny(clippy::unwrap_used)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

pub mod analyzer;
pub mod cli;
pub mod config;
mod dirs;
pub mod executor;
pub mod format;
mod fuzzy;
mod glyphs;
mod logging;
pub mod model;
pub mod planner;
mod providers;
pub use providers::SystemCommandRunner;
pub use providers::aur::{AurHelper, HelperChoice};
pub use providers::flatpak::pin_command;
pub mod scanner;
pub mod skin;
mod tui;
pub use tui::live;
pub mod update_view;
