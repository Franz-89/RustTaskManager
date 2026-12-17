use crate::{
    commands::{Command, Navigation},
    format::{MIB, NumberFormat},
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Dpi, Point, Rect},
    strings::{Key, Language},
    theme::Theme,
    users::UserMap,
    view_model::{self, AUTO_NAME_WIDTH, Column, Row, RowKind, Rows, Section, ViewState},
};
use rtm_core::model::{ProcessKey, ProcessStats, Snapshot, SystemStats};
use std::{borrow::Cow, collections::HashSet, ops::Range, sync::Arc};
use windows_core::Result;

const WHEEL_DELTA: f32 = 120.0;
const MIN_THUMB: f32 = m::ROW;
const HEAT_CPU: f64 = 50.0;
const HEAT_MEMORY: f64 = 0.25;
const HEAT_IO: f64 = 50.0 * MIB;
const HEAT_GPU: f64 = 50.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MouseEvent {
    Move(Point),
    Leave,
    Down(Point, Modifiers),
    DoubleClick(Point),
    Up(Point),
    CaptureLost,
    Wheel {
        delta: i16,
        horizontal: bool,
        lines: Option<u32>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Capture {
    #[default]
    Keep,
    Start,
    Release,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Response {
    pub changed: bool,
    pub visible_changed: bool,
    pub rebuild: bool,
    pub capture: Capture,
    pub command: Option<Command>,
}

impl Response {
    pub fn changed() -> Self {
        Self {
            changed: true,
            ..Self::default()
        }
    }
    fn scrolled() -> Self {
        Self {
            visible_changed: true,
            ..Self::changed()
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PaintContext<'a> {
    pub theme: &'a Theme,
    pub language: Language,
    pub numbers: &'a NumberFormat,
    pub dpi: Dpi,
    /// Process CPU is shown as 100% = one logical core.
    pub cpu_per_core: bool,
}

#[derive(Default)]
struct Selection {
    keys: HashSet<ProcessKey>,
    anchor: Option<ProcessKey>,
    focus: Option<ProcessKey>,
}

impl Selection {
    fn retain_live(&mut self, snapshot: &Snapshot) {
        view_model::retain_live_keys(&mut self.keys, snapshot);
        let alive = |key: ProcessKey| snapshot.process(key.pid).is_some_and(|p| p.key == key);
        self.anchor = self.anchor.filter(|&key| alive(key));
        self.focus = self.focus.filter(|&key| alive(key));
    }

    fn select(&mut self, rows: &[Row], index: usize, modifiers: Modifiers, keyboard: bool) {
        let Some(key) = rows.get(index).and_then(|row| row.key) else {
            return;
        };
        let previous = self.focus;
        self.focus = Some(key);
        if modifiers.shift {
            let anchor = self.anchor.or(previous);
            let start = anchor.and_then(|key| row_index(rows, key)).unwrap_or(index);
            if !modifiers.ctrl {
                self.keys.clear();
            }
            self.keys.extend(
                rows[start.min(index)..=start.max(index)]
                    .iter()
                    .filter_map(|row| row.key),
            );
            self.anchor = rows[start].key;
        } else if modifiers.ctrl {
            if !keyboard {
                if !self.keys.remove(&key) {
                    self.keys.insert(key);
                }
                self.anchor = Some(key);
            }
        } else {
            self.keys.clear();
            self.keys.insert(key);
            self.anchor = Some(key);
        }
    }
}

fn row_index(rows: &[Row], key: ProcessKey) -> Option<usize> {
    rows.iter().position(|row| row.key == Some(key))
}

#[derive(Clone, Copy)]
struct Cell {
    column: Column,
    left: f32,
    right: f32,
}

#[derive(Clone, Copy)]
enum HeaderDrag {
    Resize {
        cell: Cell,
        start_x: f32,
    },
    Reorder {
        column: Column,
        start_x: f32,
        moving: bool,
    },
}

impl HeaderDrag {
    fn resize_width(cell: Cell, start_x: f32, pointer_x: f32) -> u16 {
        view_model::normalize_width((cell.right - cell.left + pointer_x - start_x).round() as u16)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy)]
struct Scrollbar {
    track: Rect,
    thumb: Rect,
    axis: Axis,
    max: f32,
}

impl Scrollbar {
    fn coord(self, point: Point) -> f32 {
        match self.axis {
            Axis::Vertical => point.y,
            Axis::Horizontal => point.x,
        }
    }

    fn start(self, rect: Rect) -> f32 {
        match self.axis {
            Axis::Vertical => rect.top,
            Axis::Horizontal => rect.left,
        }
    }

    fn length(self, rect: Rect) -> f32 {
        match self.axis {
            Axis::Vertical => rect.height(),
            Axis::Horizontal => rect.width(),
        }
    }

    fn position(self, point: Point, grab: f32) -> f32 {
        let travel = self.length(self.track) - self.length(self.thumb);
        if travel <= 0.0 {
            return 0.0;
        }
        ((self.coord(point) - self.start(self.track) - grab) / travel).clamp(0.0, 1.0) * self.max
    }
}

#[derive(Default)]
pub struct Table {
    bounds: Rect,
    body: Rect,
    cells: Vec<Cell>,
    row_model: Rows,
    selection: Selection,
    content_width: f32,
    machine_io_rate: f64,
    scroll_x: f32,
    scroll_y: f32,
    pointer: Option<Point>,
    drag: Option<(Axis, f32)>,
    header_drag: Option<HeaderDrag>,
    users: Arc<UserMap>,
    security: Arc<crate::view_model::SecurityMap>,
}

impl Table {
    /// The risky locations shown in the Security column.
    pub fn set_security(&mut self, security: Arc<crate::view_model::SecurityMap>) {
        self.security = security;
    }

    /// The owners shown in the User column.
    pub fn set_users(&mut self, users: Arc<UserMap>) {
        self.users = users;
    }

    pub fn layout(&mut self, bounds: Rect, state: &ViewState, gpu: bool) {
        self.bounds = bounds;
        let visible = || {
            state
                .columns
                .iter()
                .filter(|setting| setting.is_visible(gpu))
        };
        let other_width: f32 = visible()
            .filter(|setting| setting.column != Column::Name)
            .map(|setting| f32::from(setting.width))
            .sum();
        self.cells.clear();
        let mut left = bounds.left;
        for setting in visible() {
            let width = if setting.column == Column::Name && setting.width == AUTO_NAME_WIDTH {
                (bounds.width() - other_width).clamp(m::DEFAULT_MIN_NAME, f32::from(m::MAX_COLUMN))
            } else {
                f32::from(setting.width)
            };
            self.cells.push(Cell {
                column: setting.column,
                left,
                right: left + width,
            });
            left += width;
        }
        self.content_width = left - bounds.left;
        let top = bounds.top + m::HEADER;
        let bottom = if self.max_scroll(Axis::Horizontal) > 0.0 {
            bounds.bottom - m::SCROLL
        } else {
            bounds.bottom
        };
        self.body = Rect::new(bounds.left, top, bounds.right, bottom.max(top));
        self.clamp_scroll();
    }

    pub fn set_rows(&mut self, rows: Rows) {
        self.row_model = rows;
        self.clamp_scroll();
    }

    pub fn on_snapshot(&mut self, snapshot: &Snapshot) {
        self.selection.retain_live(snapshot);
        self.machine_io_rate = snapshot
            .processes
            .iter()
            .map(|process| {
                let io = process.io_rates;
                io.read_bytes_per_sec + io.write_bytes_per_sec + io.other_bytes_per_sec
            })
            .sum();
    }
    pub fn rows(&self) -> &[Row] {
        &self.row_model.items
    }
    pub fn selected_keys(&self) -> &HashSet<ProcessKey> {
        &self.selection.keys
    }
    pub(crate) fn focus_key(&self) -> Option<ProcessKey> {
        self.selection.focus
    }
    pub(crate) fn bounds(&self) -> Rect {
        self.bounds
    }
    pub(crate) fn body_rect(&self) -> Rect {
        self.body
    }
    pub(crate) fn header_rect(&self) -> Rect {
        self.header()
    }
    pub(crate) fn machine_io_rate(&self) -> f64 {
        self.machine_io_rate
    }
    pub(crate) fn column_headers(&self) -> impl Iterator<Item = (usize, Column, Rect)> + '_ {
        let header = self.header();
        self.cells
            .iter()
            .copied()
            .enumerate()
            .map(move |(index, cell)| (index, cell.column, self.cell_rect(cell, header)))
    }
    pub(crate) fn row_rect(&self, index: usize) -> Rect {
        let top = self.body.top + index as f32 * m::ROW - self.scroll_y;
        Rect::new(self.body.left, top, self.body.right, top + m::ROW)
    }
    pub(crate) fn cell_rect_for(&self, col_index: usize, row_rect: Rect) -> Option<Rect> {
        self.cells
            .get(col_index)
            .copied()
            .map(|cell| self.cell_rect(cell, row_rect))
    }
    pub(crate) fn add_to_selection(&mut self, key: ProcessKey) -> bool {
        if row_index(self.rows(), key).is_none() {
            return false;
        }
        let changed = self.selection.keys.insert(key);
        self.selection.focus = Some(key);
        self.selection.anchor = Some(key);
        changed
    }
    pub(crate) fn remove_from_selection(&mut self, key: ProcessKey) -> bool {
        self.selection.keys.remove(&key)
    }
    pub(crate) fn ensure_row_visible(&mut self, key: ProcessKey) -> bool {
        let Some(index) = row_index(self.rows(), key) else {
            return false;
        };
        let top = index as f32 * m::ROW;
        if top < self.scroll_y {
            self.set_scroll(Axis::Vertical, top)
        } else if top + m::ROW > self.scroll_y + self.body.height() {
            self.set_scroll(Axis::Vertical, top + m::ROW - self.body.height())
        } else {
            false
        }
    }
    pub(crate) fn ensure_section_visible(&mut self, section: Section) -> bool {
        let Some(index) = self
            .rows()
            .iter()
            .position(|row| row.kind == RowKind::Section(section))
        else {
            return false;
        };
        let top = index as f32 * m::ROW;
        if top < self.scroll_y {
            self.set_scroll(Axis::Vertical, top)
        } else if top + m::ROW > self.scroll_y + self.body.height() {
            self.set_scroll(Axis::Vertical, top + m::ROW - self.body.height())
        } else {
            false
        }
    }
    pub fn matched_processes(&self) -> usize {
        self.row_model.matched_processes
    }
    pub fn reset_scroll(&mut self) {
        self.scroll_y = 0.0;
    }

    pub fn visible_rows(&self) -> Range<usize> {
        let first = (self.scroll_y / m::ROW).floor() as usize;
        let end = ((self.scroll_y + self.body.height()) / m::ROW).ceil() as usize;
        first.min(self.rows().len())..end.min(self.rows().len())
    }

    pub fn visible_process_keys(&self) -> Vec<ProcessKey> {
        self.rows()[self.visible_rows()]
            .iter()
            .filter_map(|row| row.key)
            .collect()
    }

    pub fn header_contains(&self, point: Point) -> bool {
        self.header().contains(point)
    }

    /// The column whose header is under `point`, with the rectangle of its header cell.
    pub fn header_column_at(&self, point: Point) -> Option<(Column, Rect)> {
        let header = self.header();
        if !header.contains(point) {
            return None;
        }
        // No tooltip on a resize grip: the pointer is aiming for it.
        if self.resize_edge(point).is_some() {
            return None;
        }
        let cell = self.cell_at(point)?;
        Some((cell.column, self.cell_rect(cell, header)))
    }

    fn header(&self) -> Rect {
        Rect::new(
            self.bounds.left,
            self.bounds.top,
            self.bounds.right,
            self.body.top,
        )
    }

    pub fn column_width(&self, column: Column) -> Option<u16> {
        let cell = self.cells.iter().find(|cell| cell.column == column)?;
        Some((cell.right - cell.left).round() as u16)
    }

    pub fn resize_cursor(&self, point: Point) -> bool {
        match self.header_drag {
            Some(HeaderDrag::Resize { .. }) => true,
            Some(HeaderDrag::Reorder { .. }) => false,
            None => self.header_contains(point) && self.resize_edge(point).is_some(),
        }
    }

    fn resize_edge(&self, point: Point) -> Option<Cell> {
        let x = point.x + self.scroll_x;
        self.visible_cells().find(|cell| {
            cell.right - self.scroll_x <= self.bounds.right
                && (x - cell.right).abs() <= m::CELL_PAD / 2.0
        })
    }

    fn drop_slot(&self, column: Column, point: Point) -> Option<(Option<Column>, f32)> {
        let header = self.header();
        if point.y < header.top || point.y >= header.bottom {
            return None;
        }
        let x = point.x.clamp(header.left, header.right) + self.scroll_x;
        let slot = self
            .cells
            .partition_point(|cell| x >= (cell.left + cell.right) / 2.0);
        let from = self.cells.iter().position(|cell| cell.column == column)?;
        if slot == from || slot == from + 1 {
            return None;
        }
        Some(match self.cells.get(slot) {
            Some(cell) => (Some(cell.column), cell.left),
            None => (None, self.cells.last()?.right),
        })
    }

    fn header_marker(&self) -> Option<f32> {
        let point = self.pointer?;
        let content_x = match self.header_drag? {
            HeaderDrag::Resize { cell, start_x } => {
                cell.left + f32::from(HeaderDrag::resize_width(cell, start_x, point.x))
            }
            HeaderDrag::Reorder {
                column,
                moving: true,
                ..
            } => self.drop_slot(column, point)?.1,
            HeaderDrag::Reorder { .. } => return None,
        };
        Some(content_x - self.scroll_x)
    }

    fn end_header_drag(&mut self, point: Point, state: &ViewState) -> Option<Response> {
        let command = match self.header_drag.take()? {
            HeaderDrag::Resize { cell, start_x } => {
                let width = HeaderDrag::resize_width(cell, start_x, point.x);
                (self.column_width(cell.column) != Some(width))
                    .then_some(Command::SetColumnWidth(cell.column, width))
            }
            HeaderDrag::Reorder {
                column,
                start_x,
                moving,
            } => {
                if moving || (point.x - start_x).abs() >= m::CELL_PAD / 2.0 {
                    self.drop_slot(column, point).and_then(|(before, _)| {
                        let columns = &state.columns;
                        let from = columns
                            .iter()
                            .position(|setting| setting.column == column)?;
                        let to = before.map_or(columns.len(), |before| {
                            columns
                                .iter()
                                .position(|setting| setting.column == before)
                                .unwrap_or(columns.len())
                        });
                        Some(Command::MoveColumn(column, to - usize::from(from < to)))
                    })
                } else {
                    (self.header_contains(point)
                        && self
                            .cell_at(point)
                            .is_some_and(|cell| cell.column == column))
                    .then_some(Command::SortBy(column))
                }
            }
        };
        Some(Response {
            capture: Capture::Release,
            command,
            ..Response::changed()
        })
    }

    fn cell_at(&self, point: Point) -> Option<Cell> {
        let x = point.x + self.scroll_x;
        self.cells
            .iter()
            .copied()
            .find(|cell| x >= cell.left && x < cell.right)
    }

    fn row_at(&self, point: Point) -> Option<usize> {
        if !self.body.contains(point) {
            return None;
        }
        let index = ((point.y - self.body.top + self.scroll_y) / m::ROW).floor() as usize;
        (index < self.rows().len()).then_some(index)
    }

    fn chevron_at(&self, point: Point, row: &Row) -> bool {
        row.expandable
            && self
                .cells
                .iter()
                .find(|cell| cell.column == Column::Name)
                .is_some_and(|cell| {
                    let x = point.x + self.scroll_x - cell.left;
                    let start = chevron_offset(row.depth);
                    let end = icon_offset(row.depth).min(cell.right - cell.left);
                    (start..end).contains(&x) && start + m::CHEVRON <= end
                })
    }

    fn max_scroll(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Vertical => (self.rows().len() as f32 * m::ROW - self.body.height()).max(0.0),
            Axis::Horizontal => (self.content_width - self.bounds.width()).max(0.0),
        }
    }

    fn scroll(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Vertical => self.scroll_y,
            Axis::Horizontal => self.scroll_x,
        }
    }

    fn set_scroll(&mut self, axis: Axis, value: f32) -> bool {
        let value = value.clamp(0.0, self.max_scroll(axis));
        let slot = match axis {
            Axis::Vertical => &mut self.scroll_y,
            Axis::Horizontal => &mut self.scroll_x,
        };
        let changed = *slot != value;
        *slot = value;
        changed
    }

    fn clamp_scroll(&mut self) {
        self.set_scroll(Axis::Vertical, self.scroll_y);
        self.set_scroll(Axis::Horizontal, self.scroll_x);
    }

    fn scrollbar(&self, axis: Axis) -> Option<Scrollbar> {
        let max = self.max_scroll(axis);
        if max <= 0.0 {
            return None;
        }
        let track = match axis {
            Axis::Vertical => Rect::new(
                self.body.right - m::SCROLL_HOVER,
                self.body.top,
                self.body.right,
                self.body.bottom,
            ),
            Axis::Horizontal => Rect::new(
                self.body.left,
                self.body.bottom,
                self.body.right,
                self.bounds.bottom,
            ),
        };
        let bar = Scrollbar {
            track,
            thumb: track,
            axis,
            max,
        };
        let length = bar.length(track);
        if length == 0.0 {
            return None;
        }
        let shown = (length * length / (length + max)).clamp(MIN_THUMB.min(length), length);
        let position = (length - shown) * (self.scroll(axis) / max);
        let thumb = match axis {
            Axis::Vertical => Rect::new(
                track.left,
                track.top + position,
                track.right,
                track.top + position + shown,
            ),
            Axis::Horizontal => Rect::new(
                track.left + position,
                track.top,
                track.left + position + shown,
                track.bottom,
            ),
        };
        Some(Scrollbar { thumb, ..bar })
    }

    fn hovered_bar(&self, point: Point) -> Option<Scrollbar> {
        [Axis::Vertical, Axis::Horizontal]
            .into_iter()
            .filter_map(|axis| self.scrollbar(axis))
            .find(|bar| bar.track.contains(point))
    }

    pub fn mouse(&mut self, event: MouseEvent, state: &mut ViewState) -> Response {
        match event {
            MouseEvent::Move(point) => {
                if let Some(drag) = &mut self.header_drag {
                    if let HeaderDrag::Reorder {
                        start_x, moving, ..
                    } = drag
                    {
                        *moving |= (point.x - *start_x).abs() >= m::CELL_PAD / 2.0;
                    }
                    self.pointer = Some(point);
                    return Response::changed();
                }
                if let Some((axis, grab)) = self.drag
                    && let Some(bar) = self.scrollbar(axis)
                {
                    self.pointer = Some(point);
                    return if self.set_scroll(axis, bar.position(point, grab)) {
                        Response::scrolled()
                    } else {
                        Response::default()
                    };
                }
                let before = self.pointer.map(|point| self.hover_target(point));
                let after = Some(self.hover_target(point));
                self.pointer = Some(point);
                if before != after {
                    Response::changed()
                } else {
                    Response::default()
                }
            }
            MouseEvent::Leave => {
                if self.header_drag.is_some() {
                    return Response::default();
                }
                if self.pointer.take().is_some() {
                    Response::changed()
                } else {
                    Response::default()
                }
            }
            MouseEvent::Down(point, modifiers) => {
                if let Some(bar) = self.hovered_bar(point) {
                    let grab = if bar.thumb.contains(point) {
                        bar.coord(point) - bar.start(bar.thumb)
                    } else {
                        bar.length(bar.thumb) / 2.0
                    };
                    self.drag = Some((bar.axis, grab));
                    self.set_scroll(bar.axis, bar.position(point, grab));
                    return Response {
                        capture: Capture::Start,
                        ..Response::scrolled()
                    };
                }
                if self.header_contains(point) {
                    self.pointer = Some(point);
                    self.header_drag = if let Some(cell) = self.resize_edge(point) {
                        Some(HeaderDrag::Resize {
                            cell,
                            start_x: point.x,
                        })
                    } else {
                        self.cell_at(point).map(|cell| HeaderDrag::Reorder {
                            column: cell.column,
                            start_x: point.x,
                            moving: false,
                        })
                    };
                    return Response {
                        capture: if self.header_drag.is_some() {
                            Capture::Start
                        } else {
                            Capture::Keep
                        },
                        ..Response::default()
                    };
                }
                if let Some(index) = self.row_at(point) {
                    let toggle = self.chevron_at(point, &self.rows()[index]);
                    self.selection
                        .select(&self.row_model.items, index, modifiers, false);
                    if toggle {
                        return self.toggle_at(index, state);
                    }
                    return Response::changed();
                }
                Response::default()
            }
            MouseEvent::DoubleClick(point) => {
                if let Some(index) = self.row_at(point)
                    && matches!(self.rows()[index].kind, RowKind::Group { .. })
                    && !self.chevron_at(point, &self.rows()[index])
                    && self.hovered_bar(point).is_none()
                {
                    return self.toggle_at(index, state);
                }
                if let Some(index) = self.row_at(point)
                    && matches!(self.rows()[index].kind, RowKind::Process)
                {
                    // A double-click on a process opens its details.
                    return Response {
                        command: Some(Command::ShowDetails),
                        ..Response::default()
                    };
                }
                Response::default()
            }
            MouseEvent::Up(point) => {
                self.pointer = Some(point);
                if let Some(response) = self.end_header_drag(point, state) {
                    return response;
                }
                if self.drag.take().is_some() {
                    Response {
                        capture: Capture::Release,
                        ..Response::changed()
                    }
                } else {
                    Response::default()
                }
            }
            MouseEvent::CaptureLost => {
                let header_drag = self.header_drag.take();
                if self.drag.take().is_some() || header_drag.is_some() {
                    Response::changed()
                } else {
                    Response::default()
                }
            }
            MouseEvent::Wheel {
                delta,
                horizontal,
                lines,
            } => {
                if matches!(self.header_drag, Some(HeaderDrag::Resize { .. })) && horizontal {
                    return Response::default();
                }
                let axis = if horizontal {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                };
                let step = lines.map_or(self.body.height(), |lines| lines as f32 * m::ROW);
                if self.set_scroll(
                    axis,
                    self.scroll(axis) - f32::from(delta) / WHEEL_DELTA * step,
                ) {
                    Response::scrolled()
                } else {
                    Response::default()
                }
            }
        }
    }

    fn hover_target(&self, point: Point) -> (Option<usize>, bool, bool) {
        (
            self.row_at(point),
            self.hovered_bar(point).is_some(),
            self.header_contains(point),
        )
    }

    fn toggle_at(&self, index: usize, state: &mut ViewState) -> Response {
        let row = &self.rows()[index];
        if !row.expandable {
            return Response::default();
        }
        if let Some(key) = row.key {
            state.set_expanded(key, !row.open);
            return Response {
                rebuild: true,
                ..Response::scrolled()
            };
        }
        Response::default()
    }

    pub fn key(
        &mut self,
        key: Navigation,
        modifiers: Modifiers,
        state: &mut ViewState,
    ) -> Response {
        let rows = self.rows();
        let current = self.selection.focus.and_then(|key| row_index(rows, key));
        if matches!(
            key,
            Navigation::Left | Navigation::Right | Navigation::Toggle
        ) {
            let Some(index) = current else {
                return Response::default();
            };
            let row = &rows[index];
            if row.expandable
                && (key == Navigation::Toggle
                    || (key == Navigation::Left && row.open)
                    || (key == Navigation::Right && !row.open))
            {
                return self.toggle_at(index, state);
            }
            if key == Navigation::Toggle
                && let Some(key) = row.key
            {
                if !self.selection.keys.remove(&key) {
                    self.selection.keys.insert(key);
                }
                self.selection.anchor = Some(key);
                return Response::changed();
            }
            let parent = (key == Navigation::Left)
                .then_some(row.parent)
                .flatten()
                .and_then(|key| row_index(rows, key));
            return parent
                .map_or_else(Response::default, |index| self.move_focus(index, modifiers));
        }
        let page = ((self.body.height() / m::ROW).floor() as usize).max(1);
        let last = rows.len().saturating_sub(1);
        let target = match key {
            Navigation::Home => 0,
            Navigation::End => last,
            Navigation::Up => current.map_or(last, |i| i.saturating_sub(1)),
            Navigation::Down => current.map_or(0, |i| (i + 1).min(last)),
            Navigation::PageUp => current.map_or(0, |i| i.saturating_sub(page)),
            Navigation::PageDown => current.map_or(0, |i| (i + page).min(last)),
            _ => return Response::default(),
        };
        let forward = !matches!(key, Navigation::Up | Navigation::PageUp | Navigation::End);
        let before = || {
            (0..=target)
                .rev()
                .find(|&index| rows.get(index).is_some_and(|row| row.key.is_some()))
        };
        let after = || (target..rows.len()).find(|&index| rows[index].key.is_some());
        let index = if forward {
            after().or_else(before)
        } else {
            before().or_else(after)
        };
        index.map_or_else(Response::default, |index| self.move_focus(index, modifiers))
    }

    fn move_focus(&mut self, index: usize, modifiers: Modifiers) -> Response {
        self.selection
            .select(&self.row_model.items, index, modifiers, true);
        let top = index as f32 * m::ROW;
        let scrolled = if top < self.scroll_y {
            self.set_scroll(Axis::Vertical, top)
        } else if top + m::ROW > self.scroll_y + self.body.height() {
            self.set_scroll(Axis::Vertical, top + m::ROW - self.body.height())
        } else {
            false
        };
        Response {
            visible_changed: scrolled,
            ..Response::changed()
        }
    }

    pub fn context_select(&mut self, point: Point) -> bool {
        let Some(index) = self.row_at(point) else {
            return false;
        };
        let Some(key) = self.rows()[index].key else {
            return false;
        };
        if !self.selection.keys.contains(&key) {
            self.selection
                .select(&self.row_model.items, index, Modifiers::default(), false);
        } else {
            self.selection.focus = Some(key);
        }
        true
    }

    pub(crate) fn context_anchor(&self) -> Option<Point> {
        let visible = self.visible_rows();
        let index = self
            .selection
            .focus
            .and_then(|key| row_index(self.rows(), key))
            .filter(|index| {
                visible.contains(index)
                    && self.rows()[*index]
                        .key
                        .is_some_and(|key| self.selection.keys.contains(&key))
            })
            .or_else(|| {
                visible.clone().find(|&index| {
                    self.rows()[index]
                        .key
                        .is_some_and(|key| self.selection.keys.contains(&key))
                })
            });
        (!self.selection.keys.is_empty()).then(|| Point {
            x: self.body.left + m::CELL_PAD,
            y: index.map_or(self.body.top, |index| {
                (self.body.top + (index as f32 + 1.0) * m::ROW - self.scroll_y)
                    .clamp(self.body.top, self.body.bottom)
            }),
        })
    }

    pub(crate) fn select_process(&mut self, key: ProcessKey) -> Option<Response> {
        let index = row_index(self.rows(), key)?;
        let response = self.move_focus(index, Modifiers::default());
        if response.visible_changed {
            let center = (index as f32 + 0.5) * m::ROW;
            self.set_scroll(Axis::Vertical, center - self.body.height() / 2.0);
        }
        Some(response)
    }

    pub fn paint(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        snapshot: Option<&Snapshot>,
        state: &ViewState,
    ) -> Result<()> {
        let theme = context.theme;
        let header = self.header();
        if let Some(snapshot) = snapshot {
            let hovered = self
                .pointer
                .filter(|&pt| self.hovered_bar(pt).is_none())
                .and_then(|pt| self.row_at(pt));
            let viewport = gfx.scroll_layer(self.body, true);
            let visible = self.visible_rows();
            let first = visible
                .start
                .saturating_sub(((self.body.top - viewport.top) / m::ROW).ceil() as usize);
            let last = (visible.end
                + ((viewport.bottom - self.body.bottom) / m::ROW).ceil() as usize)
                .min(self.rows().len());
            gfx.clip(viewport, |gfx| {
                for index in first..last {
                    if !gfx.intersects(self.row_rect(index)) {
                        continue;
                    }
                    self.paint_row(gfx, context, snapshot, index, hovered == Some(index))?;
                }
                Ok(())
            })?;
        }
        gfx.glass(
            header.inset(m::PILL_INSET, 0.0),
            8.0,
            crate::gfx::Glass::Header,
        );
        gfx.clip(header, |gfx| {
            for cell in self.visible_cells() {
                let column = cell.column;
                let title = header_text(
                    column,
                    snapshot.map(|snapshot| &snapshot.system),
                    self.machine_io_rate,
                    context,
                );
                let rect = self.cell_rect(cell, header);
                let mut text_rect = padded(rect);
                if state.sort.column == column {
                    text_rect.right -= m::CHEVRON;
                    let indicator = if state.sort.descending {
                        Key::SortDescending
                    } else {
                        Key::SortAscending
                    };
                    gfx.text(
                        context.language.get(indicator),
                        Rect::new(text_rect.right, header.top, rect.right, header.bottom),
                        TextStyle::Center,
                        theme.accent_text,
                    )?;
                }
                gfx.text(
                    &title,
                    text_rect,
                    if column.numeric() {
                        TextStyle::NumericHeader
                    } else {
                        TextStyle::Header
                    },
                    theme.secondary,
                )?;
            }
            if let Some(marker) = self.header_marker() {
                let width = context
                    .dpi
                    .dips(m::SELECTION_BAR_PIXELS)
                    .min(header.width());
                let left = (marker - width / 2.0).clamp(header.left, header.right - width);
                gfx.fill(
                    Rect::new(left, header.top, left + width, header.bottom),
                    theme.accent,
                )?;
            }
            Ok(())
        })?;
        for axis in [Axis::Vertical, Axis::Horizontal] {
            if let Some(bar) = self.scrollbar(axis) {
                let active = self.pointer.is_some_and(|point| bar.track.contains(point))
                    || self.drag.is_some_and(|(drag, _)| drag == axis);
                let mut thumb = bar.thumb;
                if matches!(axis, Axis::Vertical) && !active {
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
        }
        Ok(())
    }

    fn visible_cells(&self) -> impl Iterator<Item = Cell> + '_ {
        self.cells.iter().copied().filter(|cell| {
            cell.right - self.scroll_x > self.bounds.left
                && cell.left - self.scroll_x < self.bounds.right
        })
    }

    fn cell_rect(&self, cell: Cell, row: Rect) -> Rect {
        Rect::new(
            cell.left - self.scroll_x,
            row.top,
            cell.right - self.scroll_x,
            row.bottom,
        )
    }

    fn paint_row(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        snapshot: &Snapshot,
        index: usize,
        hovered: bool,
    ) -> Result<()> {
        let row = &self.rows()[index];
        let top = self.body.top + index as f32 * m::ROW - self.scroll_y;
        let rect = Rect::new(self.body.left, top, self.body.right, top + m::ROW);
        let row_rect = rect;
        let theme = context.theme;
        if let RowKind::Section(section) = row.kind {
            let label = match section {
                Section::Background => Key::BackgroundProcesses,
                Section::Windows => Key::WindowsProcesses,
            };
            return gfx.text(
                context.language.get(label),
                padded(rect),
                TextStyle::Header,
                theme.secondary,
            );
        }
        let Some(process) = row.stats(snapshot) else {
            return Ok(());
        };
        let selected = row
            .key
            .is_some_and(|key| self.selection.keys.contains(&key));
        if selected || hovered {
            gfx.highlight(rect, selected, row.key == self.selection.focus);
        }
        for cell in self.visible_cells() {
            let rect = self.cell_rect(cell, rect);
            if cell.column == Column::Name {
                paint_name(gfx, context, rect, row, process)?;
            } else {
                let heat = match cell.column {
                    Column::Cpu => row.values.cpu_share / HEAT_CPU,
                    Column::Memory if snapshot.system.memory.physical_total > 0 => {
                        row.values.memory as f64
                            / (snapshot.system.memory.physical_total as f64 * HEAT_MEMORY)
                    }
                    Column::Io => row.values.io() / HEAT_IO,
                    Column::Gpu => row.values.gpu.unwrap_or(0.0) / HEAT_GPU,
                    Column::Network => row.values.net.unwrap_or(0.0) / HEAT_IO,
                    Column::Disk => row.values.disk / HEAT_IO,
                    _ => 0.0,
                }
                .clamp(0.0, 1.0) as f32;
                if heat > 0.0 {
                    // Stay inside the selection pill and its hairline.
                    let mut pill = rect.inset(3.0, 2.0);
                    pill.left = pill.left.max(row_rect.left + m::PILL_INSET + 1.0);
                    pill.right = pill.right.min(row_rect.right - m::PILL_INSET - 1.0);
                    gfx.round(pill, 5.0, theme.heat, heat * theme.heat_alpha);
                }
                let (text, warning) = if cell.column == Column::User {
                    let user = self.users.get(&process.key);
                    (Cow::Borrowed(user.map_or("", |user| &**user)), false)
                } else if cell.column == Column::Security {
                    let text = crate::details_model::security_text(
                        view_model::signature_of(process),
                        self.security.get(&process.key).copied(),
                        context.language,
                    );
                    (Cow::Owned(text), true)
                } else {
                    cell_text(cell.column, row, process, context)
                };
                let style = if cell.column.numeric() {
                    TextStyle::Numeric
                } else {
                    TextStyle::Body
                };
                gfx.text(
                    &text,
                    padded(rect),
                    style,
                    if warning { theme.warning } else { theme.text },
                )?;
            }
        }
        Ok(())
    }
}

fn padded(rect: Rect) -> Rect {
    Rect::new(
        rect.left + m::CELL_PAD,
        rect.top,
        rect.right - m::CELL_PAD,
        rect.bottom,
    )
}

fn chevron_offset(depth: u16) -> f32 {
    m::ICON_PAD + f32::from(depth) * m::INDENT
}

fn icon_offset(depth: u16) -> f32 {
    chevron_offset(depth) + m::CHEVRON + m::ICON_GAP
}

fn paint_name(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    rect: Rect,
    row: &Row,
    process: &ProcessStats,
) -> Result<()> {
    let theme = context.theme;
    let chevron_left = rect.left + chevron_offset(row.depth);
    if row.expandable && chevron_left + m::CHEVRON <= rect.right {
        let center = Point {
            x: chevron_left + m::CHEVRON / 2.0,
            y: rect.top + m::ROW / 2.0,
        };
        let offset = m::CHEVRON / 3.0;
        let (a, b, c) = if row.open {
            (
                Point {
                    x: center.x - offset,
                    y: center.y - offset / 2.0,
                },
                Point {
                    x: center.x,
                    y: center.y + offset / 2.0,
                },
                Point {
                    x: center.x + offset,
                    y: center.y - offset / 2.0,
                },
            )
        } else {
            (
                Point {
                    x: center.x - offset / 2.0,
                    y: center.y - offset,
                },
                Point {
                    x: center.x + offset / 2.0,
                    y: center.y,
                },
                Point {
                    x: center.x - offset / 2.0,
                    y: center.y + offset,
                },
            )
        };
        gfx.line(a, b, context.dpi.hairline(), theme.secondary)?;
        gfx.line(b, c, context.dpi.hairline(), theme.secondary)?;
    }
    let left = rect.left + icon_offset(row.depth);
    let icon_top = rect.top + (m::ROW - m::ICON) / 2.0;
    if left + m::ICON <= rect.right
        && let Some(icon) = process
            .details
            .as_ref()
            .and_then(|d| d.file_info.as_ref())
            .and_then(|f| f.icon.as_ref())
            .or_else(|| row.file_fallback.as_ref().and_then(|f| f.icon.as_ref()))
    {
        gfx.icon(
            icon,
            Rect::new(left, icon_top, left + m::ICON, icon_top + m::ICON),
        )?;
    }
    let left = left + m::ICON + m::ICON_GAP;
    let name = row_name_text(row, process, context.numbers);
    gfx.text(
        &name,
        Rect::new(left, rect.top, rect.right - m::CELL_PAD, rect.bottom),
        TextStyle::Body,
        if row.values.hung {
            theme.warning
        } else {
            theme.text
        },
    )
}

pub(crate) fn row_name_text<'a>(
    row: &Row,
    process: &'a ProcessStats,
    numbers: &NumberFormat,
) -> Cow<'a, str> {
    let name = Cow::Borrowed(row.name(process));
    if let RowKind::Group { members } = row.kind {
        Cow::Owned(format!("{} ({})", name, numbers.integer(members as u64)))
    } else {
        name
    }
}

pub(crate) fn cell_text<'a>(
    column: Column,
    row: &Row,
    process: &'a ProcessStats,
    context: &PaintContext<'_>,
) -> (Cow<'a, str>, bool) {
    let format = context.numbers;
    let lang = context.language;
    let values = row.values;
    let text = match column {
        Column::Status => {
            return if values.hung {
                (lang.get(Key::NotResponding).into(), true)
            } else if process.suspended {
                (lang.get(Key::Suspended).into(), true)
            } else {
                ("".into(), false)
            };
        }
        Column::Cpu => format.percent(values.cpu),
        Column::Memory => format.memory(values.memory),
        Column::Io => format.rate(values.io()),
        Column::Gpu => {
            return (
                values
                    .gpu
                    .map(|gpu| format.percent(gpu).into())
                    .unwrap_or_default(),
                false,
            );
        }
        Column::Network => {
            return (
                values.net.map_or_else(
                    || lang.get(Key::Unavailable).into(),
                    |net| format.rate(net).into(),
                ),
                false,
            );
        }
        Column::Disk => format.rate(values.disk),
        Column::Pid => process.key.pid.to_string(),
        Column::ParentPid if process.parent_pid == 0 => return ("".into(), false),
        Column::ParentPid => process.parent_pid.to_string(),
        Column::Session => process.session_id.to_string(),
        Column::Threads => format.integer(values.threads),
        Column::Handles => format.integer(values.handles),
        Column::WorkingSet => format.memory(values.working_set),
        Column::PeakWorkingSet => format.memory(values.peak_working_set),
        Column::IoRead => format.rate(values.io_read),
        Column::IoWrite => format.rate(values.io_write),
        Column::CpuTime => format.seconds(values.cpu_time.as_secs_f64()),
        Column::Signature => {
            let (text, warning) = view_model::signature_text(process, lang);
            return (text.into(), warning);
        }
        _ => {
            let own = column.text_value(process);
            if own.is_empty()
                && let Some(file) = &row.file_fallback
            {
                let borrowed = match column {
                    Column::Description => file.description.as_deref(),
                    Column::Publisher => file.company.as_deref(),
                    _ => None,
                };
                if let Some(text) = borrowed {
                    return (text.to_owned().into(), false);
                }
            }
            return (own.into(), false);
        }
    };
    (text.into(), false)
}

pub fn disk_percent(system: &SystemStats) -> f64 {
    system
        .disks
        .iter()
        .map(|disk| f64::from(disk.active_percent))
        .fold(0.0, f64::max)
}

pub fn gpu_percent(system: &SystemStats) -> Option<f64> {
    system
        .gpus
        .iter()
        .map(|gpu| f64::from(gpu.utilization_percent))
        .reduce(f64::max)
}

pub fn used_memory(system: &SystemStats) -> u64 {
    system
        .memory
        .physical_total
        .saturating_sub(system.memory.physical_available)
}

pub(crate) fn header_text(
    column: Column,
    system: Option<&SystemStats>,
    io_rate: f64,
    context: &PaintContext<'_>,
) -> Cow<'static, str> {
    let label = context.language.get(column.label());
    let Some(system) = system else {
        return label.into();
    };
    let total = match column {
        Column::Cpu => Some(f64::from(system.cpu.total_percent)),
        Column::Memory if system.memory.physical_total > 0 => {
            Some(100.0 * used_memory(system) as f64 / system.memory.physical_total as f64)
        }
        Column::Io => {
            return format!("{label} {}", context.numbers.rate(io_rate)).into();
        }
        Column::Gpu => gpu_percent(system),
        _ => None,
    };
    total.map_or_else(
        || label.into(),
        |total| format!("{label} {}", context.numbers.total_percent(total)).into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_model::{
        Mode,
        tests::{process, snapshot},
    };

    fn header_point(x: f32) -> Point {
        Point {
            x,
            y: m::HEADER / 2.0,
        }
    }

    #[test]
    fn header_click_sorts_and_edge_drag_clamps_width() {
        let mut state = ViewState::default();
        let mut table = Table::default();
        table.layout(Rect::new(0.0, 0.0, 1100.0, 700.0), &state, false);
        assert!(table.cells.iter().all(|cell| cell.column != Column::Gpu));
        let cpu = *table
            .cells
            .iter()
            .find(|cell| cell.column == Column::Cpu)
            .unwrap();
        let middle = header_point((cpu.left + cpu.right) / 2.0);
        let down = table.mouse(MouseEvent::Down(middle, Modifiers::default()), &mut state);
        assert_eq!(down.capture, Capture::Start);
        assert_eq!(down.command, None);
        let up = table.mouse(MouseEvent::Up(middle), &mut state);
        assert_eq!(up.capture, Capture::Release);
        assert_eq!(up.command, Some(Command::SortBy(Column::Cpu)));

        let edge = header_point(cpu.right);
        let narrow = header_point(cpu.left);
        assert!(table.resize_cursor(edge));
        table.mouse(MouseEvent::Down(edge, Modifiers::default()), &mut state);
        table.mouse(MouseEvent::Move(narrow), &mut state);
        assert_eq!(
            table.header_marker(),
            Some(cpu.left + f32::from(m::MIN_COLUMN))
        );
        let up = table.mouse(MouseEvent::Up(narrow), &mut state);
        assert_eq!(
            up.command,
            Some(Command::SetColumnWidth(Column::Cpu, m::MIN_COLUMN))
        );
    }

    #[test]
    fn header_column_at_maps_points_to_columns() {
        let state = ViewState::default();
        let mut table = Table::default();
        table.layout(Rect::new(0.0, 0.0, 1100.0, 700.0), &state, false);
        let cpu = *table
            .cells
            .iter()
            .find(|cell| cell.column == Column::Cpu)
            .unwrap();
        let (column, rect) = table
            .header_column_at(header_point((cpu.left + cpu.right) / 2.0))
            .unwrap();
        assert_eq!(column, Column::Cpu);
        assert_eq!((rect.left, rect.right), (cpu.left, cpu.right));
        assert_eq!(rect.top, table.header_rect().top);
        assert_eq!(rect.bottom, table.header_rect().bottom);
        let body = Point {
            x: cpu.left + 5.0,
            y: table.body_rect().top + 5.0,
        };
        assert_eq!(table.header_column_at(body), None);
        assert_eq!(table.header_column_at(Point { x: -5.0, y: 5.0 }), None);
        // The resize grip on the right edge of the cell shows no tooltip.
        assert_eq!(table.header_column_at(header_point(cpu.right)), None);
        // With the content scrolled sideways the rectangle follows the cell.
        table.scroll_x = 30.0;
        let (column, rect) = table
            .header_column_at(header_point((cpu.left + cpu.right) / 2.0 - 30.0))
            .unwrap();
        assert_eq!(column, Column::Cpu);
        assert_eq!((rect.left, rect.right), (cpu.left - 30.0, cpu.right - 30.0));
    }

    #[test]
    fn reorder_marks_the_insertion_slot_with_hidden_columns() {
        let mut state = ViewState::default();
        let mut table = Table::default();
        table.layout(Rect::new(0.0, 0.0, 1100.0, 700.0), &state, false);
        let status = table.cells[1];
        let start = header_point((status.left + status.right) / 2.0);
        let end = header_point(1090.0);
        table.mouse(MouseEvent::Down(start, Modifiers::default()), &mut state);
        table.mouse(MouseEvent::Move(end), &mut state);
        assert_eq!(table.header_marker(), Some(1100.0));
        let cancel = table.mouse(MouseEvent::CaptureLost, &mut state);
        assert!(cancel.changed);
        assert_eq!(table.header_marker(), None);
        assert_eq!(table.mouse(MouseEvent::Up(end), &mut state).command, None);

        table.mouse(MouseEvent::Down(start, Modifiers::default()), &mut state);
        table.mouse(MouseEvent::Move(end), &mut state);
        let up = table.mouse(MouseEvent::Up(end), &mut state);
        assert_eq!(
            up.command,
            Some(Command::MoveColumn(Column::Status, state.columns.len() - 1))
        );
    }

    #[test]
    fn chevron_gutter_aligns_names_and_matches_the_click_target() {
        let mut table = Table::default();
        let state = ViewState::default();
        table.layout(Rect::new(0.0, 0.0, 1100.0, 700.0), &state, false);
        let snap = snapshot(vec![process(1, "same depth")]);
        let rows = view_model::build_rows(
            &snap,
            &ViewState {
                mode: Mode::List,
                ..state
            },
        );
        let leaf = &rows.items[0];
        assert_eq!(icon_offset(0), m::ICON_PAD + m::CHEVRON + m::ICON_GAP);
        assert_eq!(icon_offset(2) - icon_offset(1), m::INDENT);
        let mut parent = leaf.clone();
        parent.expandable = true;
        let at_chevron = Point {
            x: chevron_offset(0) + m::CHEVRON / 2.0,
            y: table.body.top,
        };
        assert!(table.chevron_at(at_chevron, &parent));
        assert!(!table.chevron_at(at_chevron, leaf));
        assert!(!table.chevron_at(
            Point {
                x: icon_offset(0),
                ..at_chevron
            },
            &parent
        ));
    }

    #[test]
    fn double_click_toggles_groups_and_leaves_process_rows_alone() {
        let mut table = Table::default();
        let mut state = ViewState::default();
        table.layout(Rect::new(0.0, 0.0, 1100.0, 700.0), &state, false);
        let snap = snapshot(vec![process(1, "parent"), process(2, "child")]);
        let rows = view_model::build_rows(
            &snap,
            &ViewState {
                mode: Mode::List,
                ..ViewState::default()
            },
        );
        let mut row = rows.items[0].clone();
        row.expandable = true;
        let point = Point {
            x: 220.0,
            y: table.body.top + 1.0,
        };
        table.set_rows(Rows {
            items: vec![row.clone()],
            matched_processes: 1,
        });
        assert!(
            !table
                .mouse(MouseEvent::DoubleClick(point), &mut state)
                .rebuild
        );
        row.kind = RowKind::Group { members: 2 };
        table.set_rows(Rows {
            items: vec![row.clone()],
            matched_processes: 2,
        });
        assert!(
            table
                .mouse(MouseEvent::DoubleClick(point), &mut state)
                .rebuild
        );
        assert!(state.expanded.contains(&row.key.unwrap()));
    }

    #[test]
    fn selection_survives_sort_and_filter_but_drops_reused_pids() {
        let first = process(1, "alpha");
        let second = process(2, "beta");
        let third = process(3, "gamma");
        let original = snapshot(vec![first.clone(), second.clone(), third.clone()]);
        let mut state = ViewState {
            mode: Mode::List,
            ..ViewState::default()
        };
        let mut table = Table::default();
        table.set_rows(view_model::build_rows(&original, &state));
        table
            .selection
            .select(&table.row_model.items, 0, Modifiers::default(), false);
        table.selection.select(
            &table.row_model.items,
            2,
            Modifiers {
                ctrl: true,
                shift: false,
            },
            false,
        );
        let expected = HashSet::from([first.key, third.key]);
        assert_eq!(table.selected_keys(), &expected);

        state.sort = state.sort.by(Column::Name);
        state.filter = "gamma".to_owned();
        table.set_rows(view_model::build_rows(&original, &state));
        table.on_snapshot(&original);
        assert_eq!(table.selected_keys(), &expected);

        let mut reused = first;
        reused.key.create_time += 1;
        let refreshed = snapshot(vec![reused, second, third.clone()]);
        table.on_snapshot(&refreshed);
        assert_eq!(table.selected_keys(), &HashSet::from([third.key]));
    }
}
