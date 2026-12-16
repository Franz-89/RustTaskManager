use crate::{
    commands::{Command, Navigation},
    format::{MIB, NumberFormat},
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Dpi, Point, Rect},
    strings::{Key, Language},
    theme::Theme,
    view_model::{self, Column, Row, RowKind, Rows, Section, ViewState},
};
use rtm_core::model::{ProcessKey, ProcessStats, Signature, Snapshot, SystemStats};
use std::{borrow::Cow, collections::HashSet, ops::Range};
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
}

impl Table {
    pub fn layout(&mut self, bounds: Rect, state: &ViewState, gpu: bool) {
        self.bounds = bounds;
        let visible = || {
            state
                .columns
                .iter()
                .filter(|setting| setting.visible && (setting.column != Column::Gpu || gpu))
        };
        let other_width: f32 = visible()
            .filter(|setting| setting.column != Column::Name)
            .map(|setting| f32::from(setting.width))
            .sum();
        let default_columns = visible().all(|setting| {
            let default = setting.column.defaults();
            default.visible && default.width == setting.width
        });
        self.cells.clear();
        let mut left = bounds.left;
        for setting in visible() {
            let width = if setting.column == Column::Name && default_columns {
                (bounds.width() - other_width).max(m::DEFAULT_MIN_NAME)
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
        Rect::new(
            self.bounds.left,
            self.bounds.top,
            self.bounds.right,
            self.body.top,
        )
        .contains(point)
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
                    let start = m::ICON_PAD + f32::from(row.depth) * m::INDENT;
                    (start..start + m::CHEVRON + m::ICON_GAP).contains(&x)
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
                    return Response {
                        command: self.cell_at(point).map(|cell| Command::SortBy(cell.column)),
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
                    && !self.chevron_at(point, &self.rows()[index])
                    && self.hovered_bar(point).is_none()
                {
                    return self.toggle_at(index, state);
                }
                Response::default()
            }
            MouseEvent::Up(point) => {
                self.pointer = Some(point);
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
                if self.drag.take().is_some() {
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

    pub fn paint(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        snapshot: Option<&Snapshot>,
        state: &ViewState,
    ) -> Result<()> {
        let theme = context.theme;
        let header = Rect::new(
            self.bounds.left,
            self.bounds.top,
            self.bounds.right,
            self.body.top,
        );
        gfx.fill(header, theme.surface)?;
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
                        theme.accent,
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
            Ok(())
        })?;
        gfx.fill(
            Rect::new(
                header.left,
                header.bottom - context.dpi.hairline(),
                header.right,
                header.bottom,
            ),
            theme.border,
        )?;
        if let Some(snapshot) = snapshot {
            gfx.clip(self.body, |gfx| {
                let hovered = self
                    .pointer
                    .filter(|&pt| self.hovered_bar(pt).is_none())
                    .and_then(|pt| self.row_at(pt));
                for index in self.visible_rows() {
                    self.paint_row(gfx, context, snapshot, index, hovered == Some(index))?;
                }
                Ok(())
            })?;
        }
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
            gfx.fill(
                rect,
                if selected {
                    theme.selected
                } else {
                    theme.hover
                },
            )?;
        }
        for cell in self.visible_cells() {
            let rect = self.cell_rect(cell, rect);
            if cell.column == Column::Name {
                paint_name(gfx, context, rect, row, process)?;
            } else {
                let heat = match cell.column {
                    Column::Cpu => row.values.cpu / HEAT_CPU,
                    Column::Memory if snapshot.system.memory.physical_total > 0 => {
                        row.values.memory as f64
                            / (snapshot.system.memory.physical_total as f64 * HEAT_MEMORY)
                    }
                    Column::Io => row.values.io() / HEAT_IO,
                    Column::Gpu => row.values.gpu.unwrap_or(0.0) / HEAT_GPU,
                    _ => 0.0,
                }
                .clamp(0.0, 1.0) as f32;
                if heat > 0.0 {
                    gfx.tint(rect, theme.heat, heat * theme.heat_alpha)?;
                }
                let (text, warning) = cell_text(cell.column, row, process, context);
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
        if selected {
            gfx.fill(
                Rect::new(
                    rect.left,
                    rect.top,
                    rect.left + context.dpi.dips(m::SELECTION_BAR_PIXELS),
                    rect.bottom,
                ),
                theme.accent,
            )?;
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

fn paint_name(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    rect: Rect,
    row: &Row,
    process: &ProcessStats,
) -> Result<()> {
    let theme = context.theme;
    let mut left = rect.left + m::ICON_PAD + f32::from(row.depth) * m::INDENT;
    if matches!(row.kind, RowKind::Group { .. }) || row.parent.is_some() {
        if row.expandable {
            let center = Point {
                x: left + m::CHEVRON / 2.0,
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
        left += m::CHEVRON + m::ICON_GAP;
    }
    let icon_top = rect.top + (m::ROW - m::ICON) / 2.0;
    if let Some(icon) = process
        .details
        .as_ref()
        .and_then(|d| d.file_info.as_ref())
        .and_then(|f| f.icon.as_ref())
    {
        gfx.icon(
            icon,
            Rect::new(left, icon_top, left + m::ICON, icon_top + m::ICON),
        )?;
    }
    left += m::ICON + m::ICON_GAP;
    let mut name = Cow::Borrowed(row.name(process));
    if let RowKind::Group { members } = row.kind {
        name = Cow::Owned(format!(
            "{} ({})",
            name,
            context.numbers.integer(members as u64)
        ));
    }
    gfx.text(
        &name,
        Rect::new(left, rect.top, rect.right - m::CELL_PAD, rect.bottom),
        TextStyle::Body,
        theme.text,
    )
}

fn cell_text<'a>(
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
            } else {
                ("".into(), false)
            };
        }
        Column::Cpu => format.percent(values.cpu),
        Column::Memory => format.memory(values.memory),
        Column::Io => format.rate(values.io()),
        Column::Gpu => values
            .gpu
            .map_or_else(String::new, |gpu| format.percent(gpu)),
        Column::Pid => process.key.pid.to_string(),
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
            let (text, warning) = match view_model::signature(process) {
                None => ("", false),
                Some(Signature::Pending) => (lang.get(Key::Pending), false),
                Some(Signature::Signed { signer }) => (
                    if signer.is_empty() {
                        lang.get(Key::Signed)
                    } else {
                        signer
                    },
                    false,
                ),
                Some(Signature::Unsigned) => (lang.get(Key::Unsigned), true),
                Some(Signature::Invalid) => (lang.get(Key::InvalidSignature), true),
                Some(Signature::Unknown) => (lang.get(Key::Unknown), false),
            };
            return (text.into(), warning);
        }
        _ => return (column.text_value(process).into(), false),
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

fn header_text(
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
