use super::View;
use crate::{
    commands::Navigation,
    gfx::{Graphics, TextStyle},
    metrics::{Dpi, Rect},
    strings::Key,
    table::{Modifiers, MouseEvent, PaintContext, Response},
};
use rtm_core::model::{ProcessKey, Snapshot};
use std::sync::Arc;
use windows_core::Result;

#[derive(Default)]
pub struct PerformanceView {
    bounds: Rect,
}

impl View for PerformanceView {
    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        gfx.text(
            context.language.get(Key::PerformancePlaceholder),
            self.bounds,
            TextStyle::Center,
            context.theme.secondary,
        )
    }

    fn mouse(&mut self, _event: MouseEvent) -> Response {
        Response::default()
    }
    fn key(&mut self, _key: Navigation, _modifiers: Modifiers) -> Response {
        Response::default()
    }
    fn on_snapshot(&mut self, _snapshot: Arc<Snapshot>) {}
    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
    }
}
