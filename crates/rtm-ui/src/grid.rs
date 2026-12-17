//! A plain list grid for the tabs that are not the process table: a header with
//! click-to-sort and drag-to-resize, rows of the standard height, one selected row, a
//! vertical scrollbar and the keyboard moves. It looks and behaves like
//! [`crate::table::Table`] (same metrics, colors and input rules) but knows nothing about
//! processes: the owner supplies the row count, the titles and a closure that paints the
//! cells of one row.
//!
//! The last column takes the room that the others leave. When the columns are wider than the
//! grid, the grid scrolls horizontally (Shift+wheel, horizontal wheel, Left/Right keys).

use crate::{
    commands::Navigation,
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Point, Rect},
    table::{Capture, MouseEvent, PaintContext, Response},
    view_model::normalize_width,
};
use std::ops::Range;
use windows_core::Result;

const WHEEL_DELTA: f32 = 120.0;
const MIN_THUMB: f32 = m::ROW;

/// What a pointer interaction asks the owner to do, besides repainting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridEvent {
    #[default]
    None,
    /// The header of this column was clicked.
    Sort(usize),
    /// The edge of this column was dragged to this width.
    Resize(usize, u16),
    /// The selection moved (pointer or keyboard).
    Select,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GridOutput {
    pub response: Response,
    pub event: GridEvent,
}

#[derive(Clone, Copy, Debug)]
enum HeaderDrag {
    Resize {
        column: usize,
        left: f32,
        start_x: f32,
        start_width: f32,
    },
    Click {
        column: usize,
        start_x: f32,
    },
}

#[derive(Default)]
pub struct Grid {
    bounds: Rect,
    body: Rect,
    edges: Vec<(f32, f32)>,
    len: usize,
    scroll: f32,
    /// Horizontal scroll offset, in DIPs, when the columns are wider than the bounds.
    hscroll: f32,
    /// Total width of all columns before the horizontal offset.
    content_width: f32,
    selected: Option<usize>,
    pointer: Option<Point>,
    /// Offset of the pointer inside the scrollbar thumb while the thumb is dragged.
    thumb_grab: Option<f32>,
    header_drag: Option<HeaderDrag>,
}

impl Grid {
    /// Places the grid. `widths` are the preferred widths in DIPs; the last column is
    /// stretched to the right edge when there is room.
    pub fn layout(&mut self, bounds: Rect, widths: &[u16]) {
        self.bounds = bounds;
        self.edges.clear();
        let mut left = bounds.left;
        for (index, width) in widths.iter().enumerate() {
            let mut width = f32::from(*width);
            if index + 1 == widths.len() {
                width = width.max(bounds.right - left);
            }
            self.edges.push((left, left + width));
            left += width;
        }
        self.content_width = left - bounds.left;
        self.hscroll = self.hscroll.clamp(0.0, self.max_hscroll());
        if self.hscroll > 0.0 {
            for edge in &mut self.edges {
                edge.0 -= self.hscroll;
                edge.1 -= self.hscroll;
            }
        }
        let top = bounds.top + m::HEADER;
        self.body = Rect::new(bounds.left, top, bounds.right, bounds.bottom.max(top));
        self.clamp_scroll();
    }

    fn max_hscroll(&self) -> f32 {
        (self.content_width - self.bounds.width()).max(0.0)
    }

    /// Scrolls sideways by `delta` DIPs; shifts the cached column edges too, so the change
    /// is visible before the next layout. Returns whether the offset moved.
    fn scroll_by_horizontally(&mut self, delta: f32) -> bool {
        let value = (self.hscroll + delta).clamp(0.0, self.max_hscroll());
        let moved = value - self.hscroll;
        if moved.abs() <= f32::EPSILON {
            return false;
        }
        self.hscroll = value;
        for edge in &mut self.edges {
            edge.0 -= moved;
            edge.1 -= moved;
        }
        true
    }

    pub fn set_len(&mut self, len: usize) {
        self.len = len;
        if self.selected.is_some_and(|index| index >= len) {
            self.selected = None;
        }
        self.clamp_scroll();
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn select(&mut self, index: Option<usize>) {
        self.selected = index.filter(|&index| index < self.len);
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn body(&self) -> Rect {
        self.body
    }

    pub fn header_rect(&self) -> Rect {
        Rect::new(
            self.bounds.left,
            self.bounds.top,
            self.bounds.right,
            self.body.top,
        )
    }

    pub fn header_contains(&self, point: Point) -> bool {
        self.header_rect().contains(point)
    }

    /// The column whose header is under `point`, with the rectangle of its header cell.
    pub fn header_column_at(&self, point: Point) -> Option<(usize, Rect)> {
        let header = self.header_rect();
        if !header.contains(point) {
            return None;
        }
        // No tooltip on a resize grip: the pointer is aiming for it.
        if self.resize_edge(point).is_some() {
            return None;
        }
        let column = self.column_at(point)?;
        let (left, right) = self.edges[column];
        Some((column, Rect::new(left, header.top, right, header.bottom)))
    }

    #[cfg(test)]
    pub fn column_edges(&self) -> &[(f32, f32)] {
        &self.edges
    }

    pub fn column_width(&self, column: usize) -> Option<u16> {
        self.edges
            .get(column)
            .map(|(left, right)| (right - left).round() as u16)
    }

    pub fn visible_rows(&self) -> Range<usize> {
        let first = (self.scroll / m::ROW).floor() as usize;
        let last = ((self.scroll + self.body.height()) / m::ROW).ceil() as usize;
        first.min(self.len)..last.min(self.len)
    }

    pub fn row_rect(&self, index: usize) -> Rect {
        let top = self.body.top + index as f32 * m::ROW - self.scroll;
        Rect::new(self.body.left, top, self.body.right, top + m::ROW)
    }

    pub fn row_at(&self, point: Point) -> Option<usize> {
        if !self.body.contains(point) {
            return None;
        }
        let index = ((point.y - self.body.top + self.scroll) / m::ROW).floor() as usize;
        (index < self.len).then_some(index)
    }

    fn column_at(&self, point: Point) -> Option<usize> {
        self.edges
            .iter()
            .position(|&(left, right)| point.x >= left && point.x < right)
    }

    fn resize_edge(&self, point: Point) -> Option<usize> {
        self.edges.iter().position(|&(_, right)| {
            right <= self.bounds.right + m::CELL_PAD && (point.x - right).abs() <= m::CELL_PAD / 2.0
        })
    }

    /// Whether the pointer is on a column edge or dragging one (for the resize cursor).
    pub fn resize_cursor(&self, point: Point) -> bool {
        match self.header_drag {
            Some(HeaderDrag::Resize { .. }) => true,
            Some(HeaderDrag::Click { .. }) => false,
            None => self.header_contains(point) && self.resize_edge(point).is_some(),
        }
    }

    fn max_scroll(&self) -> f32 {
        (self.len as f32 * m::ROW - self.body.height()).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn set_scroll(&mut self, value: f32) -> bool {
        let value = value.clamp(0.0, self.max_scroll());
        let changed = (value - self.scroll).abs() > f32::EPSILON;
        self.scroll = value;
        changed
    }

    pub fn reset_scroll(&mut self) {
        self.scroll = 0.0;
    }

    /// Scrolls the row into view.
    pub fn ensure_visible(&mut self, index: usize) -> bool {
        let top = index as f32 * m::ROW;
        if top < self.scroll {
            self.set_scroll(top)
        } else if top + m::ROW > self.scroll + self.body.height() {
            self.set_scroll(top + m::ROW - self.body.height())
        } else {
            false
        }
    }

    fn track(&self) -> Option<(Rect, Rect)> {
        let max = self.max_scroll();
        if max <= 0.0 || self.body.height() <= 0.0 {
            return None;
        }
        let track = Rect::new(
            self.body.right - m::SCROLL_HOVER,
            self.body.top,
            self.body.right,
            self.body.bottom,
        );
        let length = track.height();
        let shown = (length * length / (length + max)).clamp(MIN_THUMB.min(length), length);
        let position = (length - shown) * (self.scroll / max);
        let thumb = Rect::new(
            track.left,
            track.top + position,
            track.right,
            track.top + position + shown,
        );
        Some((track, thumb))
    }

    fn scroll_for_pointer(&self, point: Point, grab: f32) -> f32 {
        let Some((track, thumb)) = self.track() else {
            return 0.0;
        };
        let travel = track.height() - thumb.height();
        if travel <= 0.0 {
            return 0.0;
        }
        ((point.y - track.top - grab) / travel).clamp(0.0, 1.0) * self.max_scroll()
    }

    pub fn mouse(&mut self, event: MouseEvent) -> GridOutput {
        let mut output = GridOutput::default();
        match event {
            MouseEvent::Move(point) => {
                if self.header_drag.is_some() {
                    self.pointer = Some(point);
                    output.response = Response::changed();
                } else if let Some(grab) = self.thumb_grab {
                    self.pointer = Some(point);
                    if self.set_scroll(self.scroll_for_pointer(point, grab)) {
                        output.response = Response::changed();
                        output.response.visible_changed = true;
                    }
                } else {
                    let before = self
                        .pointer
                        .map(|p| (self.row_at(p), self.header_contains(p)));
                    self.pointer = Some(point);
                    if before != Some((self.row_at(point), self.header_contains(point))) {
                        output.response = Response::changed();
                    }
                }
            }
            MouseEvent::Leave => {
                if self.header_drag.is_none() && self.pointer.take().is_some() {
                    output.response = Response::changed();
                }
            }
            MouseEvent::Down(point, _) => self.press(point, &mut output),
            MouseEvent::DoubleClick(_) => {}
            MouseEvent::Up(point) => {
                self.pointer = Some(point);
                if let Some(drag) = self.header_drag.take() {
                    output.event = match drag {
                        HeaderDrag::Resize {
                            column,
                            start_x,
                            start_width,
                            ..
                        } => {
                            let width = resized_width(start_width, start_x, point.x);
                            if self.column_width(column) == Some(width) {
                                GridEvent::None
                            } else {
                                GridEvent::Resize(column, width)
                            }
                        }
                        HeaderDrag::Click { column, start_x } => {
                            if (point.x - start_x).abs() < m::CELL_PAD / 2.0
                                && self.header_contains(point)
                                && self.column_at(point) == Some(column)
                            {
                                GridEvent::Sort(column)
                            } else {
                                GridEvent::None
                            }
                        }
                    };
                    output.response = Response {
                        capture: Capture::Release,
                        ..Response::changed()
                    };
                } else if self.thumb_grab.take().is_some() {
                    output.response = Response {
                        capture: Capture::Release,
                        ..Response::changed()
                    };
                }
            }
            MouseEvent::CaptureLost => {
                if self.header_drag.take().is_some() || self.thumb_grab.take().is_some() {
                    output.response = Response::changed();
                }
            }
            MouseEvent::Wheel {
                delta,
                horizontal,
                lines,
            } => {
                if horizontal {
                    let step = lines.map_or(self.bounds.width(), |lines| lines as f32 * m::ROW);
                    if self.scroll_by_horizontally(-f32::from(delta) / WHEEL_DELTA * step) {
                        output.response = Response::changed();
                    }
                } else {
                    let step = lines.map_or(self.body.height(), |lines| lines as f32 * m::ROW);
                    if self.set_scroll(self.scroll - f32::from(delta) / WHEEL_DELTA * step) {
                        output.response = Response::changed();
                        output.response.visible_changed = true;
                    }
                }
            }
        }
        output
    }

    fn press(&mut self, point: Point, output: &mut GridOutput) {
        if let Some((track, thumb)) = self.track()
            && track.contains(point)
        {
            let grab = if thumb.contains(point) {
                point.y - thumb.top
            } else {
                thumb.height() / 2.0
            };
            self.thumb_grab = Some(grab);
            self.set_scroll(self.scroll_for_pointer(point, grab));
            output.response = Response {
                capture: Capture::Start,
                visible_changed: true,
                ..Response::changed()
            };
            return;
        }
        if self.header_contains(point) {
            self.pointer = Some(point);
            self.header_drag = if let Some(column) = self.resize_edge(point) {
                let (left, right) = self.edges[column];
                Some(HeaderDrag::Resize {
                    column,
                    left,
                    start_x: point.x,
                    start_width: right - left,
                })
            } else {
                self.column_at(point).map(|column| HeaderDrag::Click {
                    column,
                    start_x: point.x,
                })
            };
            if self.header_drag.is_some() {
                output.response.capture = Capture::Start;
            }
            return;
        }
        if let Some(index) = self.row_at(point) {
            output.response = Response::changed();
            if self.selected != Some(index) {
                self.selected = Some(index);
                output.event = GridEvent::Select;
            }
        }
    }

    pub fn key(&mut self, key: Navigation) -> GridOutput {
        let last = self.len.saturating_sub(1);
        if self.len == 0 {
            return GridOutput::default();
        }
        let page = ((self.body.height() / m::ROW).floor() as usize).max(1);
        let target = match key {
            Navigation::Home => 0,
            Navigation::End => last,
            Navigation::Up => self.selected.map_or(last, |index| index.saturating_sub(1)),
            Navigation::Down => self.selected.map_or(0, |index| (index + 1).min(last)),
            Navigation::PageUp => self.selected.map_or(0, |index| index.saturating_sub(page)),
            Navigation::PageDown => self.selected.map_or(0, |index| (index + page).min(last)),
            Navigation::Left | Navigation::Right => {
                let step = if key == Navigation::Left { -1.0 } else { 1.0 } * 3.0 * m::ROW;
                return GridOutput {
                    response: if self.scroll_by_horizontally(step) {
                        Response::changed()
                    } else {
                        Response::default()
                    },
                    event: GridEvent::None,
                };
            }
            _ => return GridOutput::default(),
        };
        let scrolled = self.ensure_visible(target);
        let moved = self.selected != Some(target);
        self.selected = Some(target);
        let mut response = if moved || scrolled {
            Response::changed()
        } else {
            Response::default()
        };
        response.visible_changed = scrolled;
        GridOutput {
            response,
            event: if moved {
                GridEvent::Select
            } else {
                GridEvent::None
            },
        }
    }

    /// Selects the row under the pointer for a context menu; false when there is none.
    pub fn context_select(&mut self, point: Point) -> bool {
        let Some(index) = self.row_at(point) else {
            return false;
        };
        self.selected = Some(index);
        true
    }

    /// Where a keyboard-opened context menu appears: under the selected row.
    pub fn context_anchor(&self) -> Option<Point> {
        let index = self.selected?;
        Some(Point {
            x: self.body.left + m::CELL_PAD,
            y: (self.body.top + (index as f32 + 1.0) * m::ROW - self.scroll)
                .clamp(self.body.top, self.body.bottom),
        })
    }

    /// Paints the header and the visible rows. `paint_row` draws the cells of one row; it
    /// gets the row rectangle and the `(left, right)` edge of every column.
    pub fn paint(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        titles: &[&str],
        numeric: &[bool],
        sort: Option<(usize, bool)>,
        mut paint_row: impl FnMut(&mut Graphics, usize, Rect, &[(f32, f32)]) -> Result<()>,
    ) -> Result<()> {
        use crate::strings::Key;
        let theme = context.theme;
        let header = self.header_rect();
        let hovered = self
            .pointer
            .filter(|&point| !self.track().is_some_and(|(track, _)| track.contains(point)))
            .and_then(|point| self.row_at(point));
        let viewport = gfx.scroll_layer(self.body, true);
        let visible = self.visible_rows();
        let first = visible
            .start
            .saturating_sub(((self.body.top - viewport.top) / m::ROW).ceil() as usize);
        let last = (visible.end + ((viewport.bottom - self.body.bottom) / m::ROW).ceil() as usize)
            .min(self.len);
        gfx.clip(viewport, |gfx| {
            for index in first..last {
                let rect = self.row_rect(index);
                let selected = self.selected == Some(index);
                if selected || hovered == Some(index) {
                    gfx.highlight(rect, selected, selected);
                }
                paint_row(gfx, index, rect, &self.edges)?;
            }
            Ok(())
        })?;
        gfx.glass(
            header.inset(m::PILL_INSET, 0.0),
            8.0,
            crate::gfx::Glass::Header,
        );
        gfx.clip(header, |gfx| {
            for (index, &(left, right)) in self.edges.iter().enumerate() {
                let rect = Rect::new(left, header.top, right, header.bottom);
                let mut text = padded(rect);
                if let Some((column, descending)) = sort
                    && column == index
                {
                    text.right -= m::CHEVRON;
                    let key = if descending {
                        Key::SortDescending
                    } else {
                        Key::SortAscending
                    };
                    gfx.text(
                        context.language.get(key),
                        Rect::new(text.right, header.top, rect.right, header.bottom),
                        TextStyle::Center,
                        theme.accent_text,
                    )?;
                }
                let right_aligned = numeric.get(index).copied().unwrap_or(false);
                gfx.text(
                    titles.get(index).copied().unwrap_or(""),
                    text,
                    if right_aligned {
                        TextStyle::NumericHeader
                    } else {
                        TextStyle::Header
                    },
                    theme.secondary,
                )?;
            }
            if let (
                Some(HeaderDrag::Resize {
                    left,
                    start_x,
                    start_width,
                    ..
                }),
                Some(pointer),
            ) = (self.header_drag, self.pointer)
            {
                let x = left + f32::from(resized_width(start_width, start_x, pointer.x));
                let width = context.dpi.dips(m::SELECTION_BAR_PIXELS);
                gfx.fill(
                    Rect::new(x - width / 2.0, header.top, x + width / 2.0, header.bottom),
                    theme.accent,
                )?;
            }
            Ok(())
        })?;
        if let Some((track, thumb)) = self.track() {
            let active = self.thumb_grab.is_some()
                || self.pointer.is_some_and(|point| track.contains(point));
            let mut thumb = thumb;
            if !active {
                thumb.left = thumb.right - m::SCROLL;
            }
            gfx.fill(
                thumb,
                if active {
                    theme.secondary
                } else {
                    theme.border
                },
            )?;
        }
        Ok(())
    }
}

/// The width a dragged column edge gives: the start width moved by the pointer, clamped.
pub fn resized_width(start_width: f32, start_x: f32, pointer_x: f32) -> u16 {
    normalize_width((start_width + pointer_x - start_x).round() as u16)
}

/// The cell's text rectangle: padded on both sides.
pub fn padded(rect: Rect) -> Rect {
    Rect::new(
        rect.left + m::CELL_PAD,
        rect.top,
        (rect.right - m::CELL_PAD).max(rect.left + m::CELL_PAD),
        rect.bottom,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::Modifiers;

    fn grid(len: usize) -> Grid {
        let mut grid = Grid::default();
        grid.layout(Rect::new(0.0, 0.0, 600.0, 28.0 + 240.0), &[100, 100, 100]);
        grid.set_len(len);
        grid
    }

    fn at(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    #[test]
    fn the_last_column_takes_the_remaining_width() {
        let grid = grid(0);
        assert_eq!(
            grid.column_edges(),
            &[(0.0, 100.0), (100.0, 200.0), (200.0, 600.0)]
        );
        let mut narrow = Grid::default();
        narrow.layout(Rect::new(0.0, 0.0, 250.0, 100.0), &[100, 100, 100]);
        assert_eq!(narrow.column_edges()[2], (200.0, 300.0));
    }

    #[test]
    fn header_click_sorts_and_edge_drag_resizes() {
        let mut grid = grid(3);
        let y = 14.0;
        grid.mouse(MouseEvent::Down(at(50.0, y), Modifiers::default()));
        let up = grid.mouse(MouseEvent::Up(at(52.0, y)));
        assert_eq!(up.event, GridEvent::Sort(0));
        assert_eq!(up.response.capture, Capture::Release);

        // Pressing on the edge between the first two columns starts a resize.
        let down = grid.mouse(MouseEvent::Down(at(100.0, y), Modifiers::default()));
        assert_eq!(down.response.capture, Capture::Start);
        grid.mouse(MouseEvent::Move(at(140.0, y)));
        let up = grid.mouse(MouseEvent::Up(at(140.0, y)));
        assert_eq!(up.event, GridEvent::Resize(0, 140));
    }

    #[test]
    fn header_column_at_maps_points_to_columns() {
        let grid = grid(3);
        let (column, rect) = grid.header_column_at(at(150.0, 14.0)).unwrap();
        assert_eq!(column, 1);
        assert_eq!((rect.left, rect.right), (100.0, 200.0));
        assert_eq!(rect.top, grid.header_rect().top);
        assert_eq!(rect.bottom, grid.header_rect().bottom);
        assert_eq!(grid.header_column_at(at(150.0, 28.0 + 5.0)), None);
        assert_eq!(grid.header_column_at(at(-5.0, 14.0)), None);
        // The resize grip between two columns shows no tooltip.
        assert_eq!(grid.header_column_at(at(100.0, 14.0)), None);
    }

    #[test]
    fn a_drag_that_moves_the_pointer_is_not_a_sort() {
        let mut grid = grid(3);
        grid.mouse(MouseEvent::Down(at(150.0, 14.0), Modifiers::default()));
        let up = grid.mouse(MouseEvent::Up(at(180.0, 14.0)));
        assert_eq!(up.event, GridEvent::None);
    }

    #[test]
    fn resize_is_clamped_to_the_column_limits() {
        assert_eq!(resized_width(100.0, 100.0, -500.0), m::MIN_COLUMN);
        assert_eq!(resized_width(100.0, 100.0, 9_000.0), m::MAX_COLUMN);
    }

    #[test]
    fn clicking_and_the_keyboard_move_the_selection() {
        let mut grid = grid(50);
        let click = grid.mouse(MouseEvent::Down(
            at(10.0, 28.0 + 24.0 * 2.0 + 5.0),
            Modifiers::default(),
        ));
        assert_eq!(click.event, GridEvent::Select);
        assert_eq!(grid.selected(), Some(2));
        grid.key(Navigation::Down);
        assert_eq!(grid.selected(), Some(3));
        grid.key(Navigation::End);
        assert_eq!(grid.selected(), Some(49));
        let last = grid.key(Navigation::End);
        assert_eq!(last.event, GridEvent::None);
        grid.key(Navigation::Home);
        assert_eq!(grid.selected(), Some(0));
        grid.key(Navigation::PageDown);
        assert_eq!(grid.selected(), Some(10));
        // Ten rows fit; row 10 is one past them, so the view scrolls by one row.
        assert_eq!(grid.visible_rows(), 1..11);
    }

    #[test]
    fn up_with_no_selection_starts_from_the_end_and_down_from_the_start() {
        let mut grid = grid(5);
        grid.key(Navigation::Up);
        assert_eq!(grid.selected(), Some(4));
        let mut grid = self::grid(5);
        grid.key(Navigation::Down);
        assert_eq!(grid.selected(), Some(0));
        assert_eq!(self::grid(0).key(Navigation::Down).event, GridEvent::None);
    }

    #[test]
    fn shrinking_the_list_drops_a_selection_past_the_end() {
        let mut grid = grid(10);
        grid.select(Some(8));
        grid.set_len(5);
        assert_eq!(grid.selected(), None);
        grid.select(Some(9));
        assert_eq!(grid.selected(), None);
    }

    #[test]
    fn the_wheel_scrolls_and_stays_in_range() {
        let mut grid = grid(100);
        let down = grid.mouse(MouseEvent::Wheel {
            delta: -120,
            horizontal: false,
            lines: Some(3),
        });
        assert!(down.response.visible_changed);
        assert_eq!(grid.visible_rows().start, 3);
        grid.mouse(MouseEvent::Wheel {
            delta: 120,
            horizontal: false,
            lines: Some(30),
        });
        assert_eq!(grid.visible_rows().start, 0);
    }

    #[test]
    fn wide_columns_scroll_sideways_and_stay_in_range() {
        let mut grid = Grid::default();
        grid.layout(Rect::new(0.0, 0.0, 250.0, 268.0), &[100, 100, 100, 100]);
        grid.set_len(1);
        // 400 DIPs of columns in 250: 150 can scroll.
        let wheel = |grid: &mut Grid, delta| {
            grid.mouse(MouseEvent::Wheel {
                delta,
                horizontal: true,
                lines: Some(3),
            })
        };
        assert!(wheel(&mut grid, -120).response.changed);
        assert_eq!(grid.column_edges()[0].0, -3.0 * m::ROW);
        wheel(&mut grid, -120 * 20);
        assert_eq!(grid.column_edges()[3], (150.0, 250.0));
        // A new layout keeps the offset and the last column still ends at the edge.
        grid.layout(Rect::new(0.0, 0.0, 250.0, 268.0), &[100, 100, 100, 100]);
        assert_eq!(grid.column_edges()[3], (150.0, 250.0));
        grid.key(Navigation::Left);
        assert!(grid.column_edges()[0].0 > -150.0);
        // Widening the grid until everything fits resets the offset.
        grid.layout(Rect::new(0.0, 0.0, 500.0, 268.0), &[100, 100, 100, 100]);
        assert_eq!(grid.column_edges()[0].0, 0.0);
    }

    #[test]
    fn context_menu_selects_the_row_and_anchors_under_it() {
        let mut grid = grid(10);
        assert!(!grid.context_select(at(10.0, 5.0)));
        assert!(grid.context_select(at(10.0, 28.0 + 30.0)));
        assert_eq!(grid.selected(), Some(1));
        let anchor = grid.context_anchor().expect("anchor");
        assert_eq!(anchor.y, 28.0 + 48.0);
    }
}
