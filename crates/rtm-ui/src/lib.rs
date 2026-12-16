//! Renders task and system data and handles user interaction.

mod actions_ui;
mod app;
mod chrome;
pub mod commands;
pub mod format;
pub mod gfx;
pub mod history;
pub(crate) mod integration;
mod menus;
pub mod metrics;
mod palette;
pub mod settings;
pub mod strings;
pub mod table;
pub mod theme;
pub(crate) mod uia;
pub mod view_model;
pub mod views;
mod window;

pub use window::run;
