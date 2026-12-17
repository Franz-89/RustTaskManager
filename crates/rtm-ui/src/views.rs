pub mod diagnosis;
pub mod performance;
pub mod processes;
pub mod services;
pub mod settings;
pub mod startup;

use crate::{
    commands::Navigation,
    gfx::Graphics,
    metrics::{Dpi, Point, Rect},
    table::{Modifiers, MouseEvent, PaintContext, Response},
    tooltip::HelpTarget,
};
use rtm_core::model::{ProcessKey, Snapshot};
use std::sync::Arc;
use windows_core::Result;

pub trait View {
    fn layout(&mut self, bounds: Rect, dpi: Dpi);
    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()>;
    fn mouse(&mut self, event: MouseEvent) -> Response;
    fn key(&mut self, key: Navigation, modifiers: Modifiers) -> Response;
    fn on_snapshot(&mut self, snapshot: Arc<Snapshot>);
    fn visible_process_keys(&self) -> Vec<ProcessKey>;
    /// The explanation for what is under `point`, if any (shown as a tooltip).
    fn help_at(&self, _point: Point) -> Option<HelpTarget> {
        None
    }
}
