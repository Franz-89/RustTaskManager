//! Renders task and system data and handles user interaction.

mod actions_ui;
mod app;
mod background;
mod chrome;
pub mod commands;
mod details_model;
mod details_pane;
mod diagnosis_text;
mod etw_host;
mod export_ui;
pub mod format;
pub mod gfx;
mod grid;
pub mod history;
pub(crate) mod integration;
mod menus;
pub mod metrics;
mod palette;
mod requests;
mod rules_ui;
mod services_model;
pub mod settings;
mod startup_impact;
pub mod strings;
pub mod table;
pub mod theme;
mod tooltip;
pub(crate) mod uia;
mod users;
pub mod view_model;
pub mod views;
mod vt_ui;
mod vt_worker;
mod who;
mod window;

pub use window::run;
