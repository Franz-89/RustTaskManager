//! The Settings page: shown as the hidden `Tab::Settings`, outside the tab capsule.
//!
//! For now it only holds the way back; the settings themselves are added by later tasks.

use super::View;
use crate::{
    commands::{Command, Navigation},
    gfx::{Graphics, TextStyle},
    metrics::{Dpi, Rect},
    strings::Key,
    table::{Modifiers, MouseEvent, PaintContext, Response},
};
use rtm_core::model::{ProcessKey, Snapshot};
use std::sync::Arc;
use windows_core::Result;

const EDGE: f32 = 12.0;
const BACK_WIDTH: f32 = 112.0;
const BACK_HEIGHT: f32 = 32.0;
const TITLE_GAP: f32 = 16.0;

#[derive(Default)]
pub struct SettingsView {
    bounds: Rect,
    back: Rect,
    hover_back: bool,
}

impl SettingsView {
    fn title_rect(&self) -> Rect {
        Rect::new(
            self.back.right + TITLE_GAP,
            self.back.top,
            self.bounds.right - EDGE,
            self.back.bottom,
        )
    }
}

impl View for SettingsView {
    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
        let top = bounds.top + EDGE;
        let left = bounds.left + EDGE;
        self.back = Rect::new(left, top, left + BACK_WIDTH, top + BACK_HEIGHT);
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        gfx.card(self.back);
        if self.hover_back {
            gfx.highlight(self.back, false, false);
        }
        let label = format!("← {}", context.language.get(Key::Back));
        gfx.text(&label, self.back, TextStyle::Center, theme.text)?;
        gfx.text(
            context.language.get(Key::SettingsTitle),
            self.title_rect(),
            TextStyle::Large,
            theme.text,
        )
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        match event {
            MouseEvent::Down(point, _) if self.back.contains(point) => Response {
                command: Some(Command::CloseSettings),
                ..Response::default()
            },
            MouseEvent::Move(point) => self.set_hover(self.back.contains(point)),
            MouseEvent::Leave => self.set_hover(false),
            _ => Response::default(),
        }
    }

    fn key(&mut self, _key: Navigation, _modifiers: Modifiers) -> Response {
        Response::default()
    }

    fn on_snapshot(&mut self, _snapshot: Arc<Snapshot>) {}

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
    }
}

impl SettingsView {
    fn set_hover(&mut self, hover: bool) -> Response {
        if hover == self.hover_back {
            return Response::default();
        }
        self.hover_back = hover;
        Response::changed()
    }
}
