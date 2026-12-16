use super::View;
use crate::{
    commands::{Command, Navigation},
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Dpi, Point, Rect},
    table::{Modifiers, MouseEvent, PaintContext, Response, Table},
    view_model::{self, Mode, ViewState},
};
use rtm_core::model::{ProcessKey, SamplingMode, Snapshot};
use std::sync::Arc;
use windows_core::Result;

pub struct ProcessView {
    pub state: ViewState,
    pub table: Table,
    snapshot: Option<Arc<Snapshot>>,
    bounds: Rect,
    segment_widths: [f32; 3],
}

impl ProcessView {
    pub fn new(state: ViewState) -> Self {
        Self {
            state,
            table: Table::default(),
            snapshot: None,
            bounds: Rect::default(),
            segment_widths: [64.0; 3],
        }
    }

    pub fn measure_controls(
        &mut self,
        gfx: &mut Graphics,
        language: crate::strings::Language,
    ) -> Result<()> {
        for (i, mode) in Mode::ALL.into_iter().enumerate() {
            self.segment_widths[i] =
                gfx.measure(language.get(mode.label()), TextStyle::Body)? + 2.0 * m::TAB_PAD;
        }
        Ok(())
    }

    fn segments(&self) -> impl Iterator<Item = (Mode, Rect)> + '_ {
        let top = self.bounds.top + m::MODE_MARGIN;
        Mode::ALL.into_iter().zip(self.segment_widths).scan(
            self.bounds.left + m::TOP_PAD,
            move |left, (mode, width)| {
                let rect = Rect::new(*left, top, *left + width, top + m::MODE_HEIGHT);
                *left += width;
                Some((mode, rect))
            },
        )
    }

    pub fn gpu_available(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.system.gpus.is_empty())
    }

    pub fn set_filter(&mut self, filter: String) -> bool {
        if filter == self.state.filter {
            return false;
        }
        self.state.filter = filter;
        self.state.filter_collapsed.clear();
        self.table.reset_scroll();
        self.rebuild();
        true
    }

    pub fn rebuild(&mut self) {
        if let Some(snapshot) = &self.snapshot {
            self.table
                .set_rows(view_model::build_rows(snapshot, &self.state));
        }
    }

    pub fn header_contains(&self, point: Point) -> bool {
        self.table.header_contains(point)
    }

    fn finish_input(&mut self, response: Response) -> Response {
        if response.rebuild {
            self.rebuild();
        }
        response
    }
}

impl View for ProcessView {
    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
        let top = bounds.top + m::MODE_HEIGHT + 2.0 * m::MODE_MARGIN;
        self.table.layout(
            Rect::new(bounds.left, top, bounds.right, bounds.bottom.max(top)),
            &self.state,
            self.gpu_available(),
        );
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        for (mode, rect) in self.segments() {
            let active = mode == self.state.mode;
            gfx.fill(rect, theme.border)?;
            let pixel = context.dpi.hairline();
            let body = Rect::new(
                rect.left + pixel,
                rect.top + pixel,
                rect.right - pixel,
                rect.bottom - pixel,
            );
            gfx.fill(
                body,
                if active {
                    theme.selected
                } else {
                    theme.background
                },
            )?;
            gfx.text(
                context.language.get(mode.label()),
                body,
                TextStyle::Center,
                theme.text,
            )?;
        }
        self.table
            .paint(gfx, context, self.snapshot.as_deref(), &self.state)
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        if let MouseEvent::Down(point, _) = event
            && let Some((mode, _)) = self.segments().find(|&(_, rect)| rect.contains(point))
        {
            return Response {
                command: Some(Command::SetMode(mode)),
                ..Response::default()
            };
        }
        let response = self.table.mouse(event, &mut self.state);
        self.finish_input(response)
    }

    fn key(&mut self, key: Navigation, modifiers: Modifiers) -> Response {
        let response = self.table.key(key, modifiers, &mut self.state);
        self.finish_input(response)
    }

    fn on_snapshot(&mut self, snapshot: Arc<Snapshot>) {
        if snapshot.mode != SamplingMode::Full {
            return;
        }
        self.table.on_snapshot(&snapshot);
        view_model::retain_live_keys(&mut self.state.expanded, &snapshot);
        view_model::retain_live_keys(&mut self.state.filter_collapsed, &snapshot);
        self.snapshot = Some(snapshot);
        self.rebuild();
    }

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        self.table.visible_process_keys()
    }
}
