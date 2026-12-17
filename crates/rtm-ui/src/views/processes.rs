use super::View;
use crate::{
    commands::{Command, Navigation},
    details_pane::DetailsPane,
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Dpi, Point, Rect},
    table::{Modifiers, MouseEvent, PaintContext, Response, Table},
    tooltip::HelpTarget,
    view_model::{self, AUTO_NAME_WIDTH, Column, Mode, Row, ViewState},
};
use rtm_core::model::{ProcessKey, SamplingMode, Snapshot};
use std::sync::Arc;
use windows_core::Result;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDC_ARROW, IDC_SIZEWE, LoadCursorW, SetCursor};

pub struct ProcessView {
    pub state: ViewState,
    pub table: Table,
    snapshot: Option<Arc<Snapshot>>,
    bounds: Rect,
    segment_widths: [f32; 3],
    /// The details pane docked at the bottom (closed until asked for).
    pub(crate) pane: DetailsPane,
}

impl ProcessView {
    pub fn new(state: ViewState) -> Self {
        Self {
            state,
            table: Table::default(),
            snapshot: None,
            bounds: Rect::default(),
            segment_widths: [64.0; 3],
            pane: DetailsPane::new(0.0),
        }
    }

    /// Places the table again (after the details pane opened, closed or was resized).
    pub(crate) fn relayout(&mut self) {
        let bounds = self.bounds;
        self.layout(bounds, Dpi::new(0));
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
        self.pane.measure_controls(gfx, language)?;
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

    pub fn column_visible(&self, column: Column) -> bool {
        self.state
            .columns
            .iter()
            .any(|setting| setting.column == column && setting.is_visible(self.gpu_available()))
    }

    pub fn set_column_width(&mut self, column: Column, width: u16) {
        let name_width = self.table.column_width(Column::Name);
        for setting in &mut self.state.columns {
            if setting.column == column {
                setting.width = view_model::normalize_width(width);
            } else if setting.column == Column::Name
                && setting.width == AUTO_NAME_WIDTH
                && let Some(width) = name_width
            {
                // Keep the other columns in place when switching to explicit widths.
                setting.width = width;
            }
        }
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

    pub(crate) fn snapshot(&self) -> Option<&Arc<Snapshot>> {
        self.snapshot.as_ref()
    }

    pub(crate) fn action_rows(&self) -> impl Iterator<Item = &Row> {
        self.table.rows().iter().filter(|row| {
            row.key
                .is_some_and(|key| self.table.selected_keys().contains(&key))
        })
    }

    pub(crate) fn context_target(&mut self, point: Option<Point>) -> Option<Point> {
        match point {
            Some(point) => self.table.context_select(point).then_some(point),
            None => self.table.context_anchor(),
        }
    }

    pub(crate) fn mode_segments(&self) -> [(Mode, Rect); 3] {
        let mut iter = self.segments();
        [
            iter.next().unwrap_or((Mode::App, Rect::default())),
            iter.next().unwrap_or((Mode::Tree, Rect::default())),
            iter.next().unwrap_or((Mode::List, Rect::default())),
        ]
    }

    pub(crate) fn set_row_expanded(&mut self, key: ProcessKey, open: bool) -> bool {
        let Some(row) = self.table.rows().iter().find(|r| r.key == Some(key)) else {
            return false;
        };
        if !row.expandable || row.open == open {
            return false;
        }
        self.state.set_expanded(key, open);
        self.rebuild();
        true
    }

    fn finish_input(&mut self, response: Response) -> Response {
        if response.rebuild {
            self.rebuild();
        }
        response
    }
}

impl View for ProcessView {
    fn help_at(&self, point: Point) -> Option<HelpTarget> {
        let (column, anchor) = self.table.header_column_at(point)?;
        Some(HelpTarget {
            title: column.label(),
            body: column.help()?,
            anchor,
        })
    }

    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
        let top = bounds.top + m::MODE_HEIGHT + 2.0 * m::MODE_MARGIN;
        let bottom = self.pane.layout(bounds);
        self.table.layout(
            Rect::new(
                bounds.left,
                top,
                bounds.right,
                bottom.min(bounds.bottom).max(top),
            ),
            &self.state,
            self.gpu_available(),
        );
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        self.table
            .paint(gfx, context, self.snapshot.as_deref(), &self.state)?;
        gfx.restore_ambient(Rect {
            bottom: self.table.header_rect().top,
            ..self.bounds
        });
        let segments = self.mode_segments();
        let control = Rect {
            right: segments[2].1.right,
            ..segments[0].1
        };
        gfx.segmented(control.expand(crate::metrics::SEGMENT_PAD));
        for (mode, body) in segments {
            gfx.segment(body, mode == self.state.mode, false);
            gfx.text(
                context.language.get(mode.label()),
                body,
                TextStyle::Center,
                theme.text,
            )?;
        }
        self.pane.paint(gfx, context)
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        let height = self.pane.height();
        if let Some(mut response) = self.pane.mouse(event, self.bounds.height()) {
            if self.pane.height() != height {
                self.relayout();
            }
            let outside = matches!(event, MouseEvent::Move(point) if !self.pane.contains(point));
            if !outside {
                // The pointer is in the pane: the table must not keep a stale hover.
                if matches!(event, MouseEvent::Move(_)) {
                    response.changed |=
                        self.table.mouse(MouseEvent::Leave, &mut self.state).changed;
                }
                return response;
            }
            let table = self.mouse_below(event);
            response.changed |= table.changed;
            response.visible_changed |= table.visible_changed;
            response.command = response.command.or(table.command);
            return response;
        }
        self.mouse_below(event)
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

impl ProcessView {
    /// The mouse handling of the mode switch and the table.
    fn mouse_below(&mut self, event: MouseEvent) -> Response {
        if let MouseEvent::Down(point, _) = event
            && let Some((mode, _)) = self.segments().find(|&(_, rect)| rect.contains(point))
        {
            return Response {
                command: Some(Command::SetMode(mode)),
                ..Response::default()
            };
        }
        let point = match event {
            MouseEvent::Move(point) | MouseEvent::Down(point, _) | MouseEvent::Up(point) => {
                Some(point)
            }
            _ => None,
        };
        let was_resizing = point.is_some_and(|point| self.table.resize_cursor(point));
        let response = self.table.mouse(event, &mut self.state);
        if let Some(point) = point {
            let resizing = self.table.resize_cursor(point);
            if resizing || was_resizing {
                set_resize_cursor(resizing);
            }
        }
        self.finish_input(response)
    }
}

fn set_resize_cursor(resizing: bool) {
    let resource = if resizing { IDC_SIZEWE } else { IDC_ARROW };
    // SAFETY: Null selects a shared system cursor, and resource is a predefined cursor ID.
    unsafe {
        let cursor = LoadCursorW(std::ptr::null_mut(), resource);
        if !cursor.is_null() {
            SetCursor(cursor);
        }
    }
}
