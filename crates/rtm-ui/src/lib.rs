//! Renders task and system data and handles user interaction.

mod app;
mod chrome;
pub mod commands;
pub mod format;
pub mod gfx;
mod menus;
pub mod metrics;
pub mod settings;
pub mod strings;
pub mod table;
pub mod theme;
pub mod view_model;
pub mod views;
mod window;

pub use window::run;
