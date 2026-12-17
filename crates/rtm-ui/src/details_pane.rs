//! The details pane docked at the bottom of the Processes tab: the sub-tabs, the splitter,
//! the fields of the General tab and the Network and Modules lists. It only draws what the
//! application gives it (`set_*`) and reports what the user did through [`Response`]; the
//! workers that fetch the data live in `app/phase5a`.

use crate::{
    commands::Command,
    details_model::{
        ModColumn, ModRow, ModSort, NetColumn, NetRow, mod_cell, net_cell, visible_modules,
    },
    gfx::{Graphics, TextStyle},
    grid::{Grid, GridEvent, padded},
    metrics::{self as m, Point, Rect},
    strings::{Key, Language},
    table::{Capture, MouseEvent, PaintContext, Response},
    tooltip::{Badges, HelpTarget},
    uia::{UiaPane, UiaPaneItem, UiaPaneList, UiaPaneTab, clip_rect},
};
use rtm_core::model::ProcessKey;
use windows_core::Result;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDC_ARROW, IDC_SIZENS, LoadCursorW, SetCursor};

pub(crate) const DEFAULT_HEIGHT: f32 = 240.0;
const MIN_HEIGHT: f32 = 120.0;
/// The process table always keeps at least this much room.
const MIN_TABLE: f32 = 144.0;
/// The draggable edge at the top of the pane.
const SPLITTER: f32 = 6.0;
const STRIP: f32 = 40.0;
/// The strip card is inset this far from the pane edges.
const CARD_INSET: f32 = 5.0;
/// The ring of card left visible around the sub-tab track.
const TRACK_INSET: f32 = 4.0;
const FIELD_ROW: f32 = 22.0;
const LABEL_WIDTH: f32 = 150.0;
const CLOSE: f32 = 24.0;
const FILTER_WIDTH: f32 = 240.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SubTab {
    #[default]
    General,
    Network,
    Modules,
}

impl SubTab {
    pub const ALL: [Self; 3] = [Self::General, Self::Network, Self::Modules];

    pub fn label(self) -> Key {
        match self {
            Self::General => Key::PaneGeneral,
            Self::Network => Key::PaneNetwork,
            Self::Modules => Key::PaneModules,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FieldStyle {
    Normal,
    Dim,
    Warning,
    /// Clicking the value runs this command.
    Link(Command),
}

/// One line of the General tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Field {
    pub label: Key,
    pub value: String,
    pub style: FieldStyle,
}

impl Field {
    #[cfg(test)]
    pub fn new(label: Key, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            style: FieldStyle::Normal,
        }
    }

    pub fn styled(label: Key, value: impl Into<String>, style: FieldStyle) -> Self {
        Self {
            label,
            value: value.into(),
            style,
        }
    }
}

/// What the Network tab has to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum NetState {
    #[default]
    Loading,
    Failed(String),
    Rows,
}

/// What the Modules tab has to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModState {
    #[default]
    Loading,
    /// The process cannot be opened with the rights we have.
    Denied,
    Failed(String),
    Ready,
}

#[derive(Clone, Copy)]
enum Hover {
    Tab(SubTab),
    Close,
    Link(usize),
    Splitter,
}

#[derive(Default)]
pub(crate) struct DetailsPane {
    open: bool,
    pub(crate) reveal: f32,
    /// Requested height in DIPs (what the user dragged to, persisted).
    height: f32,
    tab: SubTab,
    bounds: Rect,
    strip: Rect,
    body: Rect,
    segment_widths: [f32; 3],
    split_drag: Option<(f32, f32)>,
    pointer: Option<Point>,
    target: Option<ProcessKey>,
    title: String,
    fields: Vec<Field>,
    field_scroll: f32,
    net_state: NetState,
    net_rows: Vec<NetRow>,
    net_grid: Grid,
    net_widths: Vec<u16>,
    traffic_needs_admin: bool,
    mod_state: ModState,
    mods: Vec<ModRow>,
    mod_visible: Vec<usize>,
    mod_filter: String,
    mod_sort: ModSort,
    mod_grid: Grid,
    mod_widths: Vec<u16>,
    badges: Badges,
}

/// The explanation of a General field, when its label is a technical term.
fn field_help(label: Key) -> Option<Key> {
    Some(match label {
        Key::FieldImage => Key::HelpFieldImage,
        Key::FieldCommandLine => Key::HelpCommandLine,
        Key::FieldWorkingDirectory => Key::HelpFieldWorkingDirectory,
        Key::FieldSignature => Key::HelpSignature,
        Key::FieldSha256 => Key::HelpFieldSha256,
        Key::FieldParent => Key::HelpParentPid,
        Key::FieldVirusTotal => Key::HelpFieldVirusTotal,
        _ => return None,
    })
}

fn clamp_height(height: f32, available: f32) -> f32 {
    let max = (available - MIN_TABLE).max(MIN_HEIGHT);
    height.clamp(MIN_HEIGHT, max)
}

impl DetailsPane {
    pub fn new(height: f32) -> Self {
        Self {
            height: if height >= MIN_HEIGHT {
                height
            } else {
                DEFAULT_HEIGHT
            },
            net_widths: NetColumn::ALL.map(NetColumn::width).to_vec(),
            mod_widths: ModColumn::ALL.map(ModColumn::width).to_vec(),
            ..Self::default()
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn tab(&self) -> SubTab {
        self.tab
    }

    /// The height to save.
    pub fn height(&self) -> f32 {
        self.height
    }

    pub fn target(&self) -> Option<ProcessKey> {
        self.target
    }

    /// Whether the point is on the open pane (the splitter included).
    pub fn contains(&self, point: Point) -> bool {
        self.open && self.bounds.contains(point)
    }

    /// The explanation for what is under `point`: the info badge of a General field.
    pub fn help_at(&self, point: Point) -> Option<HelpTarget> {
        if let Some(target) = self.badges.target_at(point) {
            return Some(target);
        }
        if self.target.is_none() {
            return None;
        }
        match self.tab {
            SubTab::General => None,
            SubTab::Network => {
                let (index, anchor) = self.net_grid.header_column_at(point)?;
                let column = *NetColumn::ALL.get(index)?;
                Some(HelpTarget {
                    title: column.title(),
                    body: column.help()?,
                    anchor,
                })
            }
            SubTab::Modules => {
                let (index, anchor) = self.mod_grid.header_column_at(point)?;
                let column = *ModColumn::ALL.get(index)?;
                Some(HelpTarget {
                    title: column.title(),
                    body: column.help()?,
                    anchor,
                })
            }
        }
    }

    /// Restores the saved height (DIPs); 0 or too small means the default.
    pub fn set_height(&mut self, height: f32) {
        self.height = if height >= MIN_HEIGHT {
            height
        } else {
            DEFAULT_HEIGHT
        };
    }

    pub fn open(&mut self) {
        self.open = true;
        self.reveal = 1.0;
    }

    /// Closes the pane and frees everything it held.
    pub fn close(&mut self) {
        *self = Self {
            height: self.height,
            tab: self.tab,
            segment_widths: self.segment_widths,
            net_widths: std::mem::take(&mut self.net_widths),
            mod_widths: std::mem::take(&mut self.mod_widths),
            mod_sort: self.mod_sort,
            ..Self::default()
        };
    }

    pub fn set_tab(&mut self, tab: SubTab) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        true
    }

    /// Follows another process: everything of the old one is dropped.
    pub fn set_target(&mut self, target: Option<ProcessKey>, title: String) -> bool {
        let changed = self.target != target;
        self.title = title;
        if changed {
            self.target = target;
            self.fields.clear();
            self.field_scroll = 0.0;
            self.net_state = NetState::Loading;
            self.net_rows = Vec::new();
            self.mod_state = ModState::Loading;
            self.mods = Vec::new();
            self.mod_visible = Vec::new();
            self.net_grid.select(None);
            self.net_grid.set_len(0);
            self.mod_grid.select(None);
            self.mod_grid.set_len(0);
            self.net_grid.reset_scroll();
            self.mod_grid.reset_scroll();
        }
        changed
    }

    pub fn set_fields(&mut self, fields: Vec<Field>) {
        if self.fields != fields {
            self.fields = fields;
        }
        self.clamp_field_scroll();
    }

    pub fn set_network(&mut self, state: NetState, rows: Vec<NetRow>, traffic_needs_admin: bool) {
        self.net_state = state;
        self.net_rows = rows;
        self.traffic_needs_admin = traffic_needs_admin;
        self.net_grid.set_len(self.net_rows.len());
    }

    pub fn set_modules(&mut self, state: ModState, rows: Vec<ModRow>) {
        self.mod_state = state;
        self.mods = rows;
        self.refilter();
    }

    pub fn set_module_filter(&mut self, filter: &str) -> bool {
        if filter == self.mod_filter {
            return false;
        }
        self.mod_filter = filter.to_owned();
        self.mod_grid.reset_scroll();
        self.refilter();
        true
    }

    fn refilter(&mut self) {
        self.mod_visible = visible_modules(&self.mods, &self.mod_filter, self.mod_sort);
        self.mod_grid.set_len(self.mod_visible.len());
    }

    /// Whether the Modules filter edit is on screen.
    pub fn filter_visible(&self) -> bool {
        self.open && self.tab == SubTab::Modules
    }

    /// Where the Modules filter edit goes.
    pub fn filter_rect(&self) -> Rect {
        let right = self.close_rect().left - m::CELL_PAD;
        let inset = (STRIP - m::MODE_HEIGHT) / 2.0;
        Rect::new(
            (right - FILTER_WIDTH).max(self.strip.left),
            self.strip.top + inset,
            right,
            self.strip.bottom - inset,
        )
    }

    pub fn measure_controls(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        for (width, tab) in self.segment_widths.iter_mut().zip(SubTab::ALL) {
            *width = gfx.measure(language.get(tab.label()), TextStyle::Body)? + 2.0 * m::TAB_PAD;
        }
        Ok(())
    }

    /// Places the pane at the bottom of `view` and returns the bottom edge the table may use.
    pub fn layout(&mut self, view: Rect) -> f32 {
        if !self.open {
            self.bounds = Rect::new(view.left, view.bottom, view.right, view.bottom);
            return view.bottom;
        }
        let height = clamp_height(self.height, view.height()) * self.reveal;
        let top = view.bottom - height;
        self.bounds = Rect::new(view.left, top, view.right, view.bottom);
        self.strip = Rect::new(
            view.left,
            top + SPLITTER,
            view.right,
            top + SPLITTER + STRIP,
        );
        self.body = Rect::new(view.left, self.strip.bottom, view.right, view.bottom);
        self.net_grid.layout(self.body, &self.net_widths);
        self.mod_grid.layout(self.body, &self.mod_widths);
        self.clamp_field_scroll();
        top
    }

    fn segments(&self) -> impl Iterator<Item = (SubTab, Rect)> + '_ {
        let top = self.strip.top + TRACK_INSET + m::SEGMENT_PAD;
        let bottom = self.strip.bottom - TRACK_INSET - m::SEGMENT_PAD;
        SubTab::ALL.into_iter().zip(self.segment_widths).scan(
            self.strip.left + CARD_INSET + TRACK_INSET + m::SEGMENT_PAD,
            move |left, (tab, width)| {
                let rect = Rect::new(*left, top, *left + width, bottom);
                *left += width;
                Some((tab, rect))
            },
        )
    }

    fn close_rect(&self) -> Rect {
        Rect::new(
            self.strip.right - CARD_INSET - TRACK_INSET - CLOSE,
            self.strip.top + (STRIP - CLOSE) / 2.0,
            self.strip.right - CARD_INSET - TRACK_INSET,
            self.strip.top + (STRIP + CLOSE) / 2.0,
        )
    }

    fn field_viewport(&self) -> Rect {
        Rect::new(
            self.body.left,
            self.body.top + 2.0,
            self.body.right,
            self.body.bottom,
        )
    }

    fn max_field_scroll(&self) -> f32 {
        (self.fields.len() as f32 * FIELD_ROW - self.field_viewport().height()).max(0.0)
    }

    fn clamp_field_scroll(&mut self) {
        self.field_scroll = self.field_scroll.clamp(0.0, self.max_field_scroll());
    }

    fn field_rect(&self, index: usize) -> Rect {
        let view = self.field_viewport();
        let top = view.top + index as f32 * FIELD_ROW - self.field_scroll;
        Rect::new(view.left, top, view.right, top + FIELD_ROW)
    }

    fn value_rect(&self, index: usize) -> Rect {
        let row = self.field_rect(index);
        Rect::new(
            row.left + m::TOP_PAD + LABEL_WIDTH,
            row.top,
            row.right - m::TOP_PAD,
            row.bottom,
        )
    }

    fn hover_at(&self, point: Point) -> Option<Hover> {
        if !self.open || !self.bounds.contains(point) {
            return None;
        }
        if point.y < self.strip.top {
            return Some(Hover::Splitter);
        }
        if self.close_rect().contains(point) {
            return Some(Hover::Close);
        }
        if let Some((tab, _)) = self.segments().find(|(_, rect)| rect.contains(point)) {
            return Some(Hover::Tab(tab));
        }
        if self.tab == SubTab::General && self.field_viewport().contains(point) {
            return self
                .fields
                .iter()
                .enumerate()
                .find(|(index, field)| {
                    matches!(field.style, FieldStyle::Link(_))
                        && self.value_rect(*index).contains(point)
                })
                .map(|(index, _)| Hover::Link(index));
        }
        None
    }

    /// Handles a mouse event. `None` means the event is not for the pane (the caller
    /// forwards it to the table).
    pub fn mouse(&mut self, event: MouseEvent, available: f32) -> Option<Response> {
        if !self.open {
            return None;
        }
        let point = match event {
            MouseEvent::Move(point) | MouseEvent::Down(point, _) | MouseEvent::Up(point) => {
                Some(point)
            }
            MouseEvent::DoubleClick(point) => Some(point),
            _ => None,
        };
        // A splitter drag owns the pointer until it is released.
        if let Some((start_y, start_height)) = self.split_drag {
            return Some(match event {
                MouseEvent::Move(point) => {
                    self.pointer = Some(point);
                    self.height = clamp_height(start_height + start_y - point.y, available);
                    Response {
                        changed: true,
                        visible_changed: true,
                        ..Response::default()
                    }
                }
                MouseEvent::Up(_) | MouseEvent::CaptureLost => {
                    self.split_drag = None;
                    Response {
                        capture: Capture::Release,
                        ..Response::changed()
                    }
                }
                _ => Response::default(),
            });
        }
        let inside = point.is_some_and(|point| self.bounds.contains(point));
        match event {
            MouseEvent::Leave => {
                self.pointer = None;
                self.badges.track(None);
                return None;
            }
            MouseEvent::Move(point) => {
                let was = self.pointer;
                self.pointer = inside.then_some(point);
                let badge = self.badges.track(self.pointer);
                if !inside {
                    // Let the table see the move; repaint if the hover left the pane.
                    return (was.is_some() || badge).then(Response::changed);
                }
            }
            MouseEvent::Wheel { .. } => {
                if !self
                    .pointer
                    .is_some_and(|point| self.bounds.contains(point))
                {
                    return None;
                }
            }
            _ => {
                if !inside {
                    return None;
                }
            }
        }
        let mut response = Response::changed();
        match event {
            MouseEvent::Move(point) => {
                let sizing = matches!(self.hover_at(point), Some(Hover::Splitter));
                set_split_cursor(sizing);
                let outcome = self.grid_mouse(event);
                if let Some(outcome) = outcome {
                    return Some(outcome);
                }
            }
            MouseEvent::Down(point, _) => match self.hover_at(point) {
                Some(Hover::Splitter) => {
                    self.split_drag = Some((point.y, clamp_height(self.height, available)));
                    response.capture = Capture::Start;
                }
                Some(Hover::Close) => response.command = Some(Command::CloseDetails),
                Some(Hover::Tab(tab)) => response.command = Some(Command::DetailsSubTab(tab)),
                Some(Hover::Link(index)) => {
                    if let FieldStyle::Link(command) = self.fields[index].style {
                        response.command = Some(command);
                    }
                }
                None => {
                    if self
                        .denied_link_rect()
                        .is_some_and(|rect| rect.contains(point))
                    {
                        response.command = Some(Command::RestartAsAdministrator);
                    } else if let Some(outcome) = self.grid_mouse(event) {
                        return Some(outcome);
                    }
                }
            },
            MouseEvent::Up(_) => {
                if let Some(outcome) = self.grid_mouse(event) {
                    return Some(outcome);
                }
            }
            MouseEvent::Wheel {
                delta,
                horizontal,
                lines,
            } => {
                if self.tab == SubTab::General && !horizontal {
                    let step = lines.map_or(self.field_viewport().height(), |lines| {
                        lines as f32 * FIELD_ROW
                    });
                    let before = self.field_scroll;
                    self.field_scroll -= f32::from(delta) / 120.0 * step;
                    self.clamp_field_scroll();
                    return Some(if before == self.field_scroll {
                        Response::default()
                    } else {
                        Response::changed()
                    });
                }
                if let Some(outcome) = self.grid_mouse(event) {
                    return Some(outcome);
                }
            }
            _ => {}
        }
        Some(response)
    }

    /// Passes an event to the grid of the visible list tab.
    fn grid_mouse(&mut self, event: MouseEvent) -> Option<Response> {
        match self.tab {
            SubTab::General => None,
            SubTab::Network => {
                let output = self.net_grid.mouse(event);
                if let GridEvent::Resize(column, width) = output.event
                    && let Some(slot) = self.net_widths.get_mut(column)
                {
                    *slot = width;
                    self.net_grid.layout(self.body, &self.net_widths);
                }
                Some(Response {
                    changed: true,
                    ..output.response
                })
            }
            SubTab::Modules => {
                let output = self.mod_grid.mouse(event);
                match output.event {
                    GridEvent::Resize(column, width) => {
                        if let Some(slot) = self.mod_widths.get_mut(column) {
                            *slot = width;
                            self.mod_grid.layout(self.body, &self.mod_widths);
                        }
                    }
                    GridEvent::Sort(column) => {
                        if let Some(&column) = ModColumn::ALL.get(column) {
                            self.mod_sort = ModSort {
                                column,
                                descending: self.mod_sort.column == column
                                    && !self.mod_sort.descending,
                            };
                            self.refilter();
                        }
                    }
                    _ => {}
                }
                Some(Response {
                    changed: true,
                    ..output.response
                })
            }
        }
    }

    pub fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        if !self.open || self.bounds.height() <= 0.0 {
            return Ok(());
        }
        let theme = context.theme;
        self.badges.begin();
        gfx.restore_ambient(self.bounds);
        gfx.card(self.strip.inset(CARD_INSET, 0.0));
        let segments: Vec<_> = self.segments().collect();
        if let (Some((_, first)), Some((_, last))) = (segments.first(), segments.last()) {
            gfx.segmented(Rect::new(
                first.left - m::SEGMENT_PAD,
                first.top - m::SEGMENT_PAD,
                last.right + m::SEGMENT_PAD,
                first.bottom + m::SEGMENT_PAD,
            ));
        }
        for (tab, body) in self.segments() {
            gfx.segment(body, tab == self.tab, false);
            gfx.text(
                context.language.get(tab.label()),
                body,
                TextStyle::Center,
                theme.text,
            )?;
        }
        let used = self
            .segments()
            .last()
            .map_or(self.strip.left, |(_, rect)| rect.right);
        let close = self.close_rect();
        let note_right = if self.tab == SubTab::Modules {
            self.filter_rect().left - m::CELL_PAD
        } else {
            close.left - m::CELL_PAD
        };
        let (header_text, header_color) = if self.tab == SubTab::Network && self.traffic_needs_admin
        {
            (
                context.language.get(Key::NetTrafficNeedsAdmin).to_owned(),
                theme.secondary,
            )
        } else {
            (self.title.clone(), theme.secondary)
        };
        gfx.text(
            &header_text,
            Rect::new(
                used + m::TOP_PAD,
                self.strip.top,
                note_right,
                self.strip.bottom,
            ),
            TextStyle::Body,
            header_color,
        )?;
        if matches!(
            self.pointer.and_then(|point| self.hover_at(point)),
            Some(Hover::Close)
        ) {
            gfx.round(close, 8.0, theme.hover, 1.0);
        }
        gfx.text("\u{2715}", close, TextStyle::Center, theme.secondary)?;
        if self.tab == SubTab::Modules {
            gfx.button(self.filter_rect(), false);
        }
        gfx.clip(self.body, |gfx| match self.tab {
            _ if self.target.is_none() => self.paint_fields(gfx, context),
            SubTab::General => self.paint_fields(gfx, context),
            SubTab::Network => self.paint_network(gfx, context),
            SubTab::Modules => self.paint_modules(gfx, context),
        })
    }

    fn paint_fields(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        if self.target.is_none() {
            return gfx.text(
                context.language.get(Key::PaneNothingSelected),
                padded(Rect::new(
                    self.body.left,
                    self.body.top,
                    self.body.right,
                    self.body.top + m::ROW,
                )),
                TextStyle::Body,
                theme.secondary,
            );
        }
        let hovered = match self.pointer.and_then(|point| self.hover_at(point)) {
            Some(Hover::Link(index)) => Some(index),
            _ => None,
        };
        for (index, field) in self.fields.iter().enumerate() {
            let row = self.field_rect(index);
            if !self.fits(row) {
                continue;
            }
            let label = Rect::new(
                row.left + m::TOP_PAD,
                row.top,
                row.left + m::TOP_PAD + LABEL_WIDTH - m::CELL_PAD,
                row.bottom,
            );
            gfx.text(
                context.language.get(field.label),
                label,
                TextStyle::Body,
                theme.secondary,
            )?;
            if let Some(body) = field_help(field.label) {
                self.badges.paint(
                    gfx,
                    context,
                    label,
                    context.language.get(field.label),
                    TextStyle::Body,
                    (field.label, body),
                )?;
            }
            let color = match field.style {
                FieldStyle::Normal => theme.text,
                FieldStyle::Dim => theme.secondary,
                FieldStyle::Warning => theme.warning,
                FieldStyle::Link(_) => {
                    if hovered == Some(index) {
                        theme.text
                    } else {
                        theme.accent
                    }
                }
            };
            gfx.text(&field.value, self.value_rect(index), TextStyle::Body, color)?;
        }
        Ok(())
    }

    fn message(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        text: &str,
        warn: bool,
    ) -> Result<()> {
        let theme = context.theme;
        gfx.text(
            text,
            padded(Rect::new(
                self.body.left,
                self.grid_body_top(),
                self.body.right,
                self.grid_body_top() + m::ROW,
            )),
            TextStyle::Body,
            if warn { theme.warning } else { theme.secondary },
        )
    }

    /// Whether a row lies entirely inside the body. Text is drawn only for such rows: a row
    /// cut by the pane edge would otherwise spill over the status bar below.
    fn fits(&self, row: Rect) -> bool {
        row.top >= self.body.top - 0.5 && row.bottom <= self.body.bottom + 0.5
    }

    fn grid_body_top(&self) -> f32 {
        self.body.top + m::HEADER
    }

    fn paint_network(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        let language = context.language;
        let titles: Vec<&str> = NetColumn::ALL
            .iter()
            .map(|column| language.get(column.title()))
            .collect();
        let numeric: Vec<bool> = NetColumn::ALL.iter().map(|c| c.numeric()).collect();
        self.net_grid.paint(
            gfx,
            context,
            &titles,
            &numeric,
            None,
            |gfx, index, rect, edges| {
                let Some(row) = self.net_rows.get(index).filter(|_| self.fits(rect)) else {
                    return Ok(());
                };
                for (column, &(left, right)) in NetColumn::ALL.iter().zip(edges) {
                    if right <= rect.left || left >= rect.right {
                        continue;
                    }
                    let text = net_cell(row, *column, language, context.numbers);
                    gfx.text(
                        &text,
                        padded(Rect::new(left, rect.top, right, rect.bottom)),
                        if column.numeric() {
                            TextStyle::Numeric
                        } else {
                            TextStyle::Body
                        },
                        theme.text,
                    )?;
                }
                Ok(())
            },
        )?;
        match &self.net_state {
            NetState::Loading => self.message(gfx, context, language.get(Key::NetLoading), false),
            NetState::Failed(error) => self.message(
                gfx,
                context,
                &language.get(Key::NetFailed).replace("{error}", error),
                true,
            ),
            NetState::Rows if self.net_rows.is_empty() => {
                self.message(gfx, context, language.get(Key::NetNone), false)
            }
            NetState::Rows => Ok(()),
        }
    }

    fn paint_modules(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        let language = context.language;
        let titles: Vec<&str> = ModColumn::ALL
            .iter()
            .map(|column| language.get(column.title()))
            .collect();
        let numeric: Vec<bool> = ModColumn::ALL.iter().map(|c| c.numeric()).collect();
        let sort = (self.mod_sort.column.index(), self.mod_sort.descending);
        self.mod_grid.paint(
            gfx,
            context,
            &titles,
            &numeric,
            Some(sort),
            |gfx, index, rect, edges| {
                let Some(row) = self
                    .mod_visible
                    .get(index)
                    .and_then(|&position| self.mods.get(position))
                    .filter(|_| self.fits(rect))
                else {
                    return Ok(());
                };
                for (column, &(left, right)) in ModColumn::ALL.iter().zip(edges) {
                    if right <= rect.left || left >= rect.right {
                        continue;
                    }
                    let text = mod_cell(row, *column, context.numbers);
                    gfx.text(
                        &text,
                        padded(Rect::new(left, rect.top, right, rect.bottom)),
                        if column.numeric() {
                            TextStyle::Numeric
                        } else {
                            TextStyle::Body
                        },
                        theme.text,
                    )?;
                }
                Ok(())
            },
        )?;
        match &self.mod_state {
            ModState::Loading => self.message(gfx, context, language.get(Key::ModLoading), false),
            ModState::Failed(error) => self.message(
                gfx,
                context,
                &language.get(Key::ModFailed).replace("{error}", error),
                true,
            ),
            ModState::Denied => {
                self.message(gfx, context, language.get(Key::ModDenied), true)?;
                if let Some(link) = self.denied_link_rect() {
                    gfx.text(
                        language.get(Key::ModDeniedAdmin),
                        padded(link),
                        TextStyle::Body,
                        theme.accent,
                    )?;
                }
                Ok(())
            }
            ModState::Ready if self.mods.is_empty() => {
                self.message(gfx, context, language.get(Key::ModNone), false)
            }
            ModState::Ready if self.mod_visible.is_empty() => {
                self.message(gfx, context, language.get(Key::ModNoMatch), false)
            }
            ModState::Ready => Ok(()),
        }
    }

    /// What UI Automation exposes of the open pane: the sub-tabs, the General fields as
    /// "label: value" text, and the rows that the Network or Modules grid shows.
    pub(crate) fn uia(&self, context: &PaintContext<'_>) -> Option<UiaPane> {
        if !self.open || self.bounds.height() <= 0.0 {
            return None;
        }
        let language = context.language;
        let tabs = self
            .segments()
            .map(|(tab, rect)| UiaPaneTab {
                tab,
                name: language.get(tab.label()).to_owned(),
                rect,
                selected: tab == self.tab,
            })
            .collect();
        let mut fields = Vec::new();
        let mut list = None;
        if self.target.is_some() {
            match self.tab {
                SubTab::General => {
                    for (index, field) in self.fields.iter().enumerate() {
                        let rect = self.field_rect(index);
                        fields.push(UiaPaneItem {
                            name: format!("{}: {}", language.get(field.label), field.value),
                            rect: clip_rect(rect, self.body),
                            offscreen: !self.fits(rect),
                            selected: false,
                            help: field_help(field.label).map(|body| language.get(body).to_owned()),
                        });
                    }
                }
                SubTab::Network => {
                    let titles = NetColumn::ALL.map(|column| language.get(column.title()));
                    let rows = self
                        .net_grid
                        .visible_rows()
                        .filter_map(|index| {
                            let row = self.net_rows.get(index)?;
                            let cells = NetColumn::ALL
                                .map(|column| net_cell(row, column, language, context.numbers));
                            Some(self.uia_grid_row(&self.net_grid, index, &titles, &cells))
                        })
                        .collect();
                    list = Some(UiaPaneList {
                        name: language.get(SubTab::Network.label()).to_owned(),
                        rows,
                    });
                }
                SubTab::Modules => {
                    let titles = ModColumn::ALL.map(|column| language.get(column.title()));
                    let rows = self
                        .mod_grid
                        .visible_rows()
                        .filter_map(|index| {
                            let row = self.mods.get(*self.mod_visible.get(index)?)?;
                            let cells =
                                ModColumn::ALL.map(|column| mod_cell(row, column, context.numbers));
                            Some(self.uia_grid_row(&self.mod_grid, index, &titles, &cells))
                        })
                        .collect();
                    list = Some(UiaPaneList {
                        name: language.get(SubTab::Modules.label()).to_owned(),
                        rows,
                    });
                }
            }
        }
        Some(UiaPane {
            name: if self.title.is_empty() {
                language.get(Key::PaneGeneral).to_owned()
            } else {
                self.title.clone()
            },
            rect: self.bounds,
            tabs,
            fields,
            list,
            list_rect: self.body,
        })
    }

    fn uia_grid_row(
        &self,
        grid: &Grid,
        index: usize,
        titles: &[&str],
        cells: &[String],
    ) -> UiaPaneItem {
        let rect = grid.row_rect(index);
        let name = titles
            .iter()
            .zip(cells)
            .map(|(title, cell)| format!("{title}: {cell}"))
            .collect::<Vec<_>>()
            .join("; ");
        UiaPaneItem {
            name,
            rect: clip_rect(rect, self.body),
            offscreen: !self.fits(rect),
            selected: grid.selected() == Some(index),
            help: None,
        }
    }

    /// The text rows for tests: label and value of each field.
    #[cfg(test)]
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    #[cfg(test)]
    pub fn module_rows_shown(&self) -> usize {
        self.mod_visible.len()
    }

    /// The "restart as administrator" link drawn under a denied Modules list.
    fn denied_link_rect(&self) -> Option<Rect> {
        (self.tab == SubTab::Modules && self.mod_state == ModState::Denied).then(|| {
            Rect::new(
                self.body.left,
                self.grid_body_top() + m::ROW,
                self.body.right,
                self.grid_body_top() + 2.0 * m::ROW,
            )
        })
    }
}

fn set_split_cursor(sizing: bool) {
    let resource = if sizing { IDC_SIZENS } else { IDC_ARROW };
    // SAFETY: Null selects a shared system cursor, and resource is a predefined cursor ID.
    unsafe {
        let cursor = LoadCursorW(std::ptr::null_mut(), resource);
        if !cursor.is_null() {
            SetCursor(cursor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::Dpi;

    fn pane() -> DetailsPane {
        let mut pane = DetailsPane::new(200.0);
        pane.segment_widths = [80.0; 3];
        pane.open();
        pane.layout(Rect::new(0.0, 0.0, 800.0, 600.0));
        pane
    }

    fn at(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    #[test]
    fn a_closed_pane_takes_no_room() {
        let mut pane = DetailsPane::new(200.0);
        assert_eq!(pane.layout(Rect::new(0.0, 0.0, 800.0, 600.0)), 600.0);
        assert!(
            pane.mouse(MouseEvent::Move(at(10.0, 590.0)), 600.0)
                .is_none()
        );
    }

    #[test]
    fn the_open_pane_sits_at_the_bottom_and_the_table_keeps_room() {
        let mut pane = pane();
        assert_eq!(pane.layout(Rect::new(0.0, 0.0, 800.0, 600.0)), 400.0);
        // A tall request is limited by the room the table needs.
        pane.height = 10_000.0;
        assert_eq!(pane.layout(Rect::new(0.0, 0.0, 800.0, 600.0)), MIN_TABLE);
        pane.height = 5.0;
        assert_eq!(
            pane.layout(Rect::new(0.0, 0.0, 800.0, 600.0)),
            600.0 - MIN_HEIGHT
        );
    }

    #[test]
    fn clicking_a_tab_or_the_close_button_asks_for_a_command() {
        let mut pane = pane();
        let segments: Vec<_> = pane.segments().collect();
        let (tab, rect) = segments[1];
        let point = at(
            (rect.left + rect.right) / 2.0,
            (rect.top + rect.bottom) / 2.0,
        );
        let response = pane
            .mouse(MouseEvent::Down(point, Default::default()), 600.0)
            .expect("inside the pane");
        assert_eq!(response.command, Some(Command::DetailsSubTab(tab)));
        let close = pane.close_rect();
        let point = at(
            (close.left + close.right) / 2.0,
            (close.top + close.bottom) / 2.0,
        );
        let response = pane
            .mouse(MouseEvent::Down(point, Default::default()), 600.0)
            .expect("inside the pane");
        assert_eq!(response.command, Some(Command::CloseDetails));
    }

    #[test]
    fn dragging_the_splitter_resizes_the_pane() {
        let mut pane = pane();
        let top = pane.bounds.top;
        let response = pane
            .mouse(
                MouseEvent::Down(at(100.0, top + 2.0), Default::default()),
                600.0,
            )
            .expect("inside the pane");
        assert_eq!(response.capture, Capture::Start);
        pane.mouse(MouseEvent::Move(at(100.0, top - 50.0)), 600.0);
        assert_eq!(pane.height(), 252.0);
        let response = pane
            .mouse(MouseEvent::Up(at(100.0, top - 50.0)), 600.0)
            .expect("drag owns the pointer");
        assert_eq!(response.capture, Capture::Release);
        // Moves outside the pane no longer resize.
        pane.mouse(MouseEvent::Move(at(100.0, 10.0)), 600.0);
        assert!(
            pane.mouse(MouseEvent::Move(at(100.0, 12.0)), 600.0)
                .is_none()
        );
        assert_eq!(pane.height(), 252.0);
    }

    #[test]
    fn closing_frees_the_data_but_keeps_the_height_and_tab() {
        let mut pane = pane();
        pane.set_target(
            Some(ProcessKey {
                pid: 4,
                create_time: 1,
            }),
            "x".into(),
        );
        pane.set_fields(vec![Field::new(Key::FieldImage, "C:\\x.exe")]);
        pane.set_tab(SubTab::Modules);
        pane.height = 300.0;
        pane.close();
        assert!(!pane.is_open());
        assert!(pane.fields().is_empty());
        assert_eq!(pane.target(), None);
        assert_eq!(pane.height(), 300.0);
        assert_eq!(pane.tab(), SubTab::Modules);
    }

    #[test]
    fn changing_the_target_drops_the_old_lists() {
        let mut pane = pane();
        let key = |pid| ProcessKey {
            pid,
            create_time: 1,
        };
        assert!(pane.set_target(Some(key(1)), "a".into()));
        pane.set_modules(ModState::Ready, Vec::new());
        assert!(!pane.set_target(Some(key(1)), "a".into()));
        assert!(pane.set_target(Some(key(2)), "b".into()));
        assert_eq!(pane.module_rows_shown(), 0);
    }

    #[test]
    fn technical_field_labels_have_info_badges() {
        assert_eq!(field_help(Key::FieldSha256), Some(Key::HelpFieldSha256));
        assert_eq!(field_help(Key::FieldParent), Some(Key::HelpParentPid));
        assert_eq!(field_help(Key::FieldUser), None);
        let pane = pane();
        let label = Rect::new(10.0, 300.0, 150.0, 322.0);
        let badge = pane
            .badges
            .add(
                label,
                60.0,
                Dpi::new(96),
                Key::FieldSha256,
                Key::HelpFieldSha256,
            )
            .expect("room");
        let target = pane
            .help_at(at(badge.left + 7.0, badge.top + 7.0))
            .expect("the badge explains itself");
        assert_eq!(target.body, Key::HelpFieldSha256);
    }

    #[test]
    fn network_and_module_headers_explain_technical_columns() {
        let mut pane = pane();
        pane.set_target(
            Some(ProcessKey {
                pid: 1,
                create_time: 1,
            }),
            "x".into(),
        );
        let header = |pane: &DetailsPane, index: usize| {
            let grid = if pane.tab == SubTab::Network {
                &pane.net_grid
            } else {
                &pane.mod_grid
            };
            let rect = grid.header_rect();
            let mut x = rect.left + 2.0;
            let mut found = None;
            while x < rect.right {
                let point = at(x, (rect.top + rect.bottom) / 2.0);
                if let Some((i, _)) = grid.header_column_at(point)
                    && i == index
                {
                    found = Some(point);
                    break;
                }
                x += 5.0;
            }
            found
        };
        pane.set_tab(SubTab::Network);
        pane.layout(Rect::new(0.0, 0.0, 1400.0, 600.0));
        let point = header(&pane, 0).expect("protocol header");
        assert_eq!(
            pane.help_at(point).map(|t| t.body),
            Some(Key::HelpNetProtocol)
        );
        let point = header(&pane, 1).expect("address header");
        assert_eq!(pane.help_at(point), None);
        pane.set_tab(SubTab::Modules);
        pane.layout(Rect::new(0.0, 0.0, 1400.0, 600.0));
        let point = header(&pane, 2).expect("base header");
        assert_eq!(pane.help_at(point).map(|t| t.body), Some(Key::HelpModBase));
    }
}
