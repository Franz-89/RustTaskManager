//! The Services tab: a toolbar (Start, Stop, Restart, Startup type, Go to process, Open
//! Services, and the "Non-Microsoft only" toggle), the table of services and, below it,
//! the description and dependencies of the selected one.
//!
//! The view owns the data ([`ServicesModel`]) and the table geometry. Everything that
//! touches the Service Control Manager runs on workers started by the application.

use super::View;
use crate::{
    background::Listing,
    commands::{Command, Navigation},
    gfx::{Graphics, TextStyle},
    grid::{Grid, GridEvent, padded},
    metrics::{self as m, Dpi, Point, Rect},
    services_model::{self, ServiceColumn, ServicesModel},
    strings::{Key, Language},
    table::{Capture, Modifiers, MouseEvent, PaintContext, Response},
    theme::Color,
    tooltip::HelpTarget,
    uia::{UiaListButton, UiaListRow},
};
use rtm_core::{
    model::{ProcessKey, Snapshot},
    services::{ServiceInfo, ServiceState, StartType},
};
use std::{collections::HashMap, sync::Arc};
use windows_core::Result;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDC_ARROW, IDC_SIZEWE, LoadCursorW, SetCursor};

/// Height of the description area under the table.
const DETAILS_HEIGHT: f32 = 48.0;
const BUTTON_PAD: f32 = 12.0;
/// The smallest horizontal padding the buttons shrink to before the last one is cut.
const BUTTON_PAD_MIN: f32 = 6.0;
/// Space kept between the last button and the check box.
const TOGGLE_CLEARANCE: f32 = 8.0;
/// A cut-off last button narrower than this is not laid out at all.
const BUTTON_MIN_WIDTH: f32 = 40.0;
/// Label inset of a cut-off button, so the label ellipsizes inside the visible part.
const CUT_LABEL_INSET: f32 = 6.0;
/// Cards sit 12 DIP from the window edge, like the chrome capsules; the buttons sit 6 DIP
/// inside the toolbar card.
const CARD_EDGE: f32 = 12.0;
const TOOLBAR_PAD: f32 = CARD_EDGE + 6.0;
const BUTTON_GAP: f32 = 4.0;
const CHECK_SIZE: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolButton {
    Start,
    Stop,
    Restart,
    StartType,
    GoToProcess,
    Console,
}

impl ToolButton {
    pub const ALL: [Self; 6] = [
        Self::Start,
        Self::Stop,
        Self::Restart,
        Self::StartType,
        Self::GoToProcess,
        Self::Console,
    ];

    fn label(self) -> Key {
        match self {
            Self::Start => Key::SvcStart,
            Self::Stop => Key::SvcStop,
            Self::Restart => Key::SvcRestart,
            Self::StartType => Key::SvcStartupTypeMenu,
            Self::GoToProcess => Key::SvcGoToProcess,
            Self::Console => Key::SvcOpenConsole,
        }
    }

    fn command(self) -> Command {
        match self {
            Self::Start => Command::ServiceStart,
            Self::Stop => Command::ServiceStop,
            Self::Restart => Command::ServiceRestart,
            Self::StartType => Command::ServiceStartTypeMenu,
            Self::GoToProcess => Command::ServiceGoToProcess,
            Self::Console => Command::ServiceOpenConsole,
        }
    }
}

/// Which actions the selected service allows.
pub(crate) fn can(button: ToolButton, service: Option<&ServiceInfo>, busy: bool) -> bool {
    if button == ToolButton::Console {
        return true;
    }
    let Some(service) = service else {
        return false;
    };
    match button {
        ToolButton::Start => {
            !busy
                && service.state == ServiceState::Stopped
                && service.start_type != StartType::Disabled
        }
        ToolButton::Stop | ToolButton::Restart => {
            !busy && matches!(service.state, ServiceState::Running | ServiceState::Paused)
        }
        ToolButton::StartType => !busy,
        ToolButton::GoToProcess => service.pid.is_some(),
        ToolButton::Console => true,
    }
}

pub(crate) struct ServicesView {
    pub model: ServicesModel,
    grid: Grid,
    widths: Vec<u16>,
    bounds: Rect,
    toolbar: Rect,
    details: Rect,
    label_widths: [f32; 6],
    toggle_width: f32,
    hover: Option<Hover>,
    language: Language,
    /// Why the last listing failed, shown instead of the table.
    pub error: Option<String>,
    descriptions: HashMap<String, Option<Arc<str>>>,
    requested: Option<String>,
}

/// Where a toolbar button and its label sit. An empty rect means the button is not laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ButtonSlot {
    rect: Rect,
    label: Rect,
}

/// Lays the buttons out from `left`, keeping them left of `limit`. Past the limit the
/// padding shrinks uniformly (12 down to 6 DIP); then the last button is cut at the limit
/// with its label inset so it ellipsizes; below 40 DIP it is dropped (empty rects).
fn fit_buttons(labels: &[f32; 6], left: f32, limit: f32, top: f32, bottom: f32) -> [ButtonSlot; 6] {
    let count = labels.len() as f32;
    let fixed = labels.iter().sum::<f32>() + (count - 1.0) * BUTTON_GAP;
    let pad = if left + fixed + 2.0 * count * BUTTON_PAD <= limit {
        BUTTON_PAD
    } else {
        ((limit - left - fixed) / (2.0 * count)).clamp(BUTTON_PAD_MIN, BUTTON_PAD)
    };
    let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut slots = [ButtonSlot {
        rect: empty,
        label: empty,
    }; 6];
    let mut x = left;
    for (index, label) in labels.iter().enumerate() {
        let right = x + label + 2.0 * pad;
        let last = index == labels.len() - 1;
        let (right, inset) = if last && right > limit {
            (limit, CUT_LABEL_INSET)
        } else {
            (right, 0.0)
        };
        if right - x >= BUTTON_MIN_WIDTH || (!last && right > x) {
            let rect = Rect::new(x, top, right, bottom);
            slots[index] = ButtonSlot {
                rect,
                label: Rect::new(rect.left + inset, top, rect.right - inset, bottom),
            };
        }
        x = right + BUTTON_GAP;
    }
    slots
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hover {
    Button(ToolButton),
    Toggle,
}

impl ServicesView {
    pub fn new(language: Language) -> Self {
        Self {
            model: ServicesModel::new(language),
            grid: Grid::default(),
            widths: ServiceColumn::default_widths(),
            bounds: Rect::default(),
            toolbar: Rect::default(),
            details: Rect::default(),
            label_widths: [36.0; 6],
            toggle_width: 150.0,
            hover: None,
            language,
            error: None,
            descriptions: HashMap::new(),
            requested: None,
        }
    }

    pub fn measure_controls(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        self.language = language;
        self.model.set_language(language);
        for (width, button) in self.label_widths.iter_mut().zip(ToolButton::ALL) {
            // The drop-down button is painted with its arrow: measure what is painted.
            let label = if button == ToolButton::StartType {
                format!("{} ▾", language.get(button.label()))
            } else {
                language.get(button.label()).to_owned()
            };
            *width = gfx.measure(&label, TextStyle::Body)?;
        }
        self.toggle_width =
            gfx.measure(language.get(Key::SvcNonMicrosoft), TextStyle::Body)? + CHECK_SIZE + 12.0;
        Ok(())
    }

    // --- data ----------------------------------------------------------------------

    pub fn set_listing(&mut self, listing: Listing) {
        self.error = None;
        self.model.set_services(listing.services, listing.hosts);
        self.sync_grid();
    }

    pub fn set_filter(&mut self, filter: &str) -> bool {
        let changed = self.model.set_filter(filter);
        if changed {
            self.grid.reset_scroll();
            self.sync_grid();
        }
        changed
    }

    pub fn set_non_microsoft(&mut self, on: bool) {
        if self.model.set_non_microsoft(on) {
            self.grid.reset_scroll();
            self.sync_grid();
        }
    }

    pub fn toggle_non_microsoft(&mut self) {
        self.set_non_microsoft(!self.model.non_microsoft());
    }

    /// Redraws the rows after a busy mark changed.
    pub fn refresh_rows(&mut self) {
        self.sync_grid();
    }

    /// Keeps the table in step with the model: row count, selected row, visibility.
    fn sync_grid(&mut self) {
        self.grid.set_len(self.model.len());
        let selected = self.model.selected_row();
        self.grid.select(selected);
        if let Some(row) = selected {
            self.grid.ensure_visible(row);
        }
    }

    pub fn select_name(&mut self, name: &str) -> bool {
        let found = self.model.select_name(name);
        if found {
            self.sync_grid();
        }
        found
    }

    pub fn set_description(&mut self, name: &str, text: Option<Arc<str>>) {
        let key = name.to_lowercase();
        if self.requested.as_deref() == Some(&key) {
            self.requested = None;
        }
        self.descriptions.insert(key, text);
    }

    /// The service whose description should be fetched (once, in the background).
    pub fn description_request(&mut self) -> Option<Arc<str>> {
        let service = self.model.selected()?;
        let key = service.name.to_lowercase();
        if self.descriptions.contains_key(&key) || self.requested.as_deref() == Some(&key) {
            return None;
        }
        self.requested = Some(key);
        Some(Arc::clone(&service.name))
    }

    pub fn can(&self, button: ToolButton) -> bool {
        let service = self.model.selected();
        let busy = service.is_some_and(|service| self.model.busy_of(&service.name).is_some());
        can(button, service, busy)
    }

    pub fn start_type_anchor(&self) -> Point {
        let rect = self.button_rect(ToolButton::StartType);
        Point {
            x: rect.left,
            y: rect.bottom,
        }
    }

    pub fn context_target(&mut self, mouse: Option<Point>) -> Option<Point> {
        let point = match mouse {
            Some(point) => self.grid.context_select(point).then_some(point),
            None => self.grid.context_anchor(),
        }?;
        self.select_from_grid();
        Some(point)
    }

    pub fn header_contains(&self, point: Point) -> bool {
        self.grid.header_contains(point)
    }

    fn select_from_grid(&mut self) -> bool {
        self.grid
            .selected()
            .is_some_and(|row| self.model.select_row(row))
    }

    // --- layout --------------------------------------------------------------------

    /// The laid-out slot of a button: its rect and the rect of its label. Paint,
    /// hit-testing and UI Automation all read this, so they always agree.
    fn button_slot(&self, button: ToolButton) -> ButtonSlot {
        let index = ToolButton::ALL
            .iter()
            .position(|candidate| *candidate == button)
            .unwrap_or(0);
        let top = self.toolbar.top + m::MODE_MARGIN;
        let bottom = top + m::MODE_HEIGHT;
        let limit = self.toggle_rect().left - TOGGLE_CLEARANCE;
        let slots = fit_buttons(
            &self.label_widths,
            self.toolbar.left + TOOLBAR_PAD,
            limit,
            top,
            bottom,
        );
        slots[index]
    }

    fn button_rect(&self, button: ToolButton) -> Rect {
        self.button_slot(button).rect
    }

    fn toggle_rect(&self) -> Rect {
        let right = self.toolbar.right - TOOLBAR_PAD;
        Rect::new(
            right - self.toggle_width,
            self.toolbar.top + m::MODE_MARGIN,
            right,
            self.toolbar.top + m::MODE_MARGIN + m::MODE_HEIGHT,
        )
    }

    fn hover_at(&self, point: Point) -> Option<Hover> {
        ToolButton::ALL
            .into_iter()
            .find(|button| {
                let rect = self.button_rect(*button);
                rect.width() > 0.0 && rect.contains(point)
            })
            .map(Hover::Button)
            .or_else(|| self.toggle_rect().contains(point).then_some(Hover::Toggle))
    }

    fn apply_grid(&mut self, event: GridEvent) -> bool {
        match event {
            GridEvent::None => false,
            GridEvent::Sort(column) => {
                if let Some(column) = ServiceColumn::ALL.get(column) {
                    self.model.set_sort(*column);
                    self.sync_grid();
                }
                true
            }
            GridEvent::Resize(column, width) => {
                if let Some(slot) = self.widths.get_mut(column) {
                    *slot = width;
                }
                self.grid.layout(self.grid_bounds(), &self.widths);
                true
            }
            GridEvent::Select => self.select_from_grid(),
        }
    }

    fn grid_bounds(&self) -> Rect {
        Rect::new(
            self.bounds.left,
            self.toolbar.bottom,
            self.bounds.right,
            (self.bounds.bottom - 2.0 - DETAILS_HEIGHT).max(self.toolbar.bottom),
        )
    }

    // --- accessibility -------------------------------------------------------------

    pub fn grid_rect(&self) -> Rect {
        self.grid.bounds()
    }

    /// The text for the status bar: how many services are listed and how many run.
    pub fn status_text(&self, numbers: &crate::format::NumberFormat, language: Language) -> String {
        language
            .get(Key::SvcSummary)
            .replace("{count}", &numbers.integer(self.model.len() as u64))
            .replace(
                "{running}",
                &numbers.integer(self.model.running_count() as u64),
            )
    }

    /// The text of the details area.
    pub fn details_text(&self) -> (String, String) {
        let Some(service) = self.model.selected() else {
            return (String::new(), String::new());
        };
        let description = match self.descriptions.get(&service.name.to_lowercase()) {
            Some(Some(text)) => text.to_string(),
            Some(None) => self.language.get(Key::SvcNoDescription).to_owned(),
            None => String::new(),
        };
        (
            description,
            services_model::dependency_text(service, self.language),
        )
    }

    /// The rows for UI Automation, with the visible ones marked.
    pub fn uia_rows(&self) -> Vec<UiaListRow> {
        let body = self.grid.body();
        let visible = self.grid.visible_rows();
        (0..self.model.len())
            .map(|row| {
                let rect = self.grid.row_rect(row);
                UiaListRow {
                    name: self.row_text(row),
                    help: self
                        .model
                        .service(row)
                        .map(|service| service.name.to_string())
                        .unwrap_or_default(),
                    rect,
                    selected: self.grid.selected() == Some(row),
                    offscreen: !visible.contains(&row) || rect.bottom <= body.top,
                }
            })
            .collect()
    }

    /// The toolbar for UI Automation: the six buttons, then the toggle.
    pub fn uia_buttons(&self, language: Language) -> Vec<UiaListButton> {
        let mut buttons: Vec<UiaListButton> = ToolButton::ALL
            .into_iter()
            .map(|button| UiaListButton {
                name: language.get(button.label()).to_owned(),
                rect: self.button_rect(button),
                enabled: self.can(button),
            })
            .collect();
        buttons.push(UiaListButton {
            name: language.get(Key::SvcNonMicrosoft).to_owned(),
            rect: self.toggle_rect(),
            enabled: true,
        });
        buttons
    }

    /// What invoking each of [`Self::uia_buttons`] does (`None` while disabled).
    pub fn toolbar_commands(&self) -> Vec<Option<Command>> {
        let mut commands: Vec<Option<Command>> = ToolButton::ALL
            .into_iter()
            .map(|button| self.can(button).then(|| button.command()))
            .collect();
        commands.push(Some(Command::ToggleNonMicrosoftServices));
        commands
    }

    /// Selects a row on behalf of an accessibility client.
    pub fn select_row_from_ui(&mut self, row: usize) -> bool {
        if self.model.select_row(row) {
            self.sync_grid();
            return true;
        }
        false
    }

    pub fn row_text(&self, row: usize) -> String {
        let Some(service) = self.model.service(row) else {
            return String::new();
        };
        let mut parts = vec![service.display_name.to_string()];
        for column in [
            ServiceColumn::Status,
            ServiceColumn::Startup,
            ServiceColumn::Pid,
        ] {
            let text = self.model.text(service, column);
            if !text.is_empty() {
                parts.push(text.into_owned());
            }
        }
        parts.join(", ")
    }

    // --- painting ------------------------------------------------------------------

    fn paint_button(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        slot: ButtonSlot,
        label: &str,
        enabled: bool,
        hovered: bool,
    ) -> Result<()> {
        let theme = context.theme;
        if slot.rect.width() <= 0.0 {
            return Ok(());
        }
        gfx.button(slot.rect, hovered && enabled);
        gfx.text(
            label,
            slot.label,
            TextStyle::Center,
            if enabled { theme.text } else { theme.secondary },
        )
    }

    fn paint_toolbar(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        for button in ToolButton::ALL {
            let label = context.language.get(button.label());
            let text;
            let label = if button == ToolButton::StartType {
                text = format!("{label} ▾");
                text.as_str()
            } else {
                label
            };
            self.paint_button(
                gfx,
                context,
                self.button_slot(button),
                label,
                self.can(button),
                self.hover == Some(Hover::Button(button)),
            )?;
        }
        let toggle = self.toggle_rect();
        if self.hover == Some(Hover::Toggle) {
            gfx.round(toggle, 8.0, theme.hover, 1.0);
        }
        let top = toggle.top + (toggle.height() - CHECK_SIZE) / 2.0;
        let boxed = Rect::new(
            toggle.left + 4.0,
            top,
            toggle.left + 4.0 + CHECK_SIZE,
            top + CHECK_SIZE,
        );
        let checked = self.model.non_microsoft();
        if checked {
            gfx.round(boxed, 4.0, theme.accent, 1.0);
        } else {
            gfx.round(boxed, 4.0, theme.background, 1.0);
            gfx.outline(boxed, 4.0, theme.secondary);
        }
        if checked {
            gfx.text(
                "✓",
                boxed,
                TextStyle::Center,
                if theme.dark {
                    theme.background
                } else {
                    Color(0x00ff_ffff)
                },
            )?;
        }
        gfx.text(
            context.language.get(Key::SvcNonMicrosoft),
            Rect::new(boxed.right + 6.0, toggle.top, toggle.right, toggle.bottom),
            TextStyle::Body,
            theme.text,
        )
    }
}

impl View for ServicesView {
    fn help_at(&self, point: Point) -> Option<HelpTarget> {
        let (index, anchor) = self.grid.header_column_at(point)?;
        let column = *ServiceColumn::ALL.get(index)?;
        Some(HelpTarget {
            title: column.title(),
            body: column.help()?,
            anchor,
        })
    }

    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
        self.toolbar = Rect::new(
            bounds.left,
            bounds.top,
            bounds.right,
            bounds.top + m::MODE_HEIGHT + 2.0 * m::MODE_MARGIN,
        );
        // The card ends 4 DIP above the view bottom (2 inset + 2 here): 8 DIP to the status capsule.
        self.details = Rect::new(
            bounds.left,
            (bounds.bottom - 2.0 - DETAILS_HEIGHT).max(self.toolbar.bottom),
            bounds.right,
            bounds.bottom - 2.0,
        );
        self.grid.layout(self.grid_bounds(), &self.widths);
        self.grid.set_len(self.model.len());
        self.sync_grid();
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        let titles: Vec<&str> = ServiceColumn::ALL
            .iter()
            .map(|column| context.language.get(column.title()))
            .collect();
        let numeric: Vec<bool> = ServiceColumn::ALL.iter().map(|c| c.numeric()).collect();
        let sort = (self.model.sort.column.index(), self.model.sort.descending);
        self.grid.paint(
            gfx,
            context,
            &titles,
            &numeric,
            Some(sort),
            |gfx, row, rect, edges| {
                let dim = self.model.is_dim(row);
                let Some(service) = self.model.service(row) else {
                    return Ok(());
                };
                for (column, &(left, right)) in ServiceColumn::ALL.iter().zip(edges) {
                    if right <= rect.left || left >= rect.right {
                        continue;
                    }
                    let text = self.model.text(service, *column);
                    gfx.text(
                        &text,
                        padded(Rect::new(left, rect.top, right, rect.bottom)),
                        if column.numeric() {
                            TextStyle::Numeric
                        } else {
                            TextStyle::Body
                        },
                        if dim { theme.secondary } else { theme.text },
                    )?;
                }
                Ok(())
            },
        )?;
        gfx.restore_ambient(self.toolbar);
        gfx.card(self.toolbar.inset(CARD_EDGE, 3.0));
        self.paint_toolbar(gfx, context)?;
        let body = self.grid.body();
        if let Some(error) = &self.error {
            gfx.text(
                &context
                    .language
                    .get(Key::SvcListFailed)
                    .replace("{error}", error),
                padded(Rect::new(
                    body.left,
                    body.top,
                    body.right,
                    body.top + m::ROW,
                )),
                TextStyle::Body,
                theme.warning,
            )?;
        } else if !self.model.loaded {
            gfx.text(
                context.language.get(Key::SvcLoading),
                padded(Rect::new(
                    body.left,
                    body.top,
                    body.right,
                    body.top + m::ROW,
                )),
                TextStyle::Body,
                theme.secondary,
            )?;
        }
        gfx.restore_ambient(self.details);
        gfx.card(self.details.inset(CARD_EDGE, 2.0));
        let (description, dependencies) = self.details_text();
        let line = (self.details.height() - 8.0) / 2.0;
        let first = Rect::new(
            self.details.left + TOOLBAR_PAD + 2.0,
            self.details.top + 4.0,
            self.details.right - TOOLBAR_PAD - 2.0,
            self.details.top + 4.0 + line,
        );
        gfx.text(&description, first, TextStyle::Body, theme.text)?;
        gfx.text(
            &dependencies,
            Rect::new(first.left, first.bottom, first.right, first.bottom + line),
            TextStyle::Body,
            theme.secondary,
        )
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        let point = match event {
            MouseEvent::Move(point) | MouseEvent::Down(point, _) | MouseEvent::Up(point) => {
                Some(point)
            }
            _ => None,
        };
        let mut response = Response::default();
        if let MouseEvent::Down(point, _) = event
            && let Some(hover) = self.hover_at(point)
        {
            response.command = match hover {
                Hover::Button(button) if self.can(button) => Some(button.command()),
                Hover::Button(_) => None,
                Hover::Toggle => Some(Command::ToggleNonMicrosoftServices),
            };
            return response;
        }
        let hover = match event {
            MouseEvent::Move(point) => self.hover_at(point),
            MouseEvent::Leave => None,
            _ => self.hover,
        };
        if hover != self.hover {
            self.hover = hover;
            response.changed = true;
        }
        let was_resizing = point.is_some_and(|point| self.grid.resize_cursor(point));
        let output = self.grid.mouse(event);
        let applied = self.apply_grid(output.event);
        let mut grid = output.response;
        grid.changed |= applied | response.changed;
        if let Some(point) = point {
            let resizing = self.grid.resize_cursor(point);
            if resizing || was_resizing {
                set_resize_cursor(resizing);
            }
        }
        if grid.capture == Capture::Keep && response.capture != Capture::Keep {
            grid.capture = response.capture;
        }
        grid
    }

    fn key(&mut self, key: Navigation, _modifiers: Modifiers) -> Response {
        let output = self.grid.key(key);
        let applied = self.apply_grid(output.event);
        let mut response = output.response;
        response.changed |= applied;
        response
    }

    fn on_snapshot(&mut self, _snapshot: Arc<Snapshot>) {}

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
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

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::services::ServiceType;

    fn service(state: ServiceState, start: StartType, pid: Option<u32>) -> ServiceInfo {
        ServiceInfo {
            name: "Svc".into(),
            display_name: "Svc".into(),
            description: None,
            state,
            start_type: start,
            trigger_start: false,
            pid,
            image: None,
            service_type: ServiceType::from_raw(0x10),
            dependencies: Vec::new(),
            dependents: Vec::new(),
            account: None,
            is_microsoft: false,
        }
    }

    #[test]
    fn buttons_shrink_then_cut_then_drop() {
        let labels = [40.0, 40.0, 50.0, 70.0, 80.0, 90.0];
        let run = |limit: f32| fit_buttons(&labels, 18.0, limit, 0.0, 28.0);
        // Fits: natural 12 DIP padding.
        let wide = run(1000.0);
        assert_eq!(wide[0].rect.width(), 40.0 + 24.0);
        assert_eq!(wide[5].label, wide[5].rect);
        // Natural: 18 + 370 + 20 + 144 = 552. Slightly less: padding shrinks uniformly.
        let tight = run(530.0);
        let pad = (tight[0].rect.width() - 40.0) / 2.0;
        assert!((6.0..12.0).contains(&pad));
        assert!((tight[3].rect.width() - 70.0 - 2.0 * pad).abs() < 1e-3);
        assert!(tight[5].rect.right <= 530.0 + 1e-3);
        assert_eq!(tight[5].label, tight[5].rect);
        // Minimum padding still too wide: the last button is cut, label inset by 6.
        let cut = run(450.0);
        assert_eq!(cut[0].rect.width(), 40.0 + 12.0);
        assert_eq!(cut[5].rect.right, 450.0);
        assert!(cut[5].rect.width() >= BUTTON_MIN_WIDTH);
        assert_eq!(cut[5].label.left, cut[5].rect.left + 6.0);
        assert_eq!(cut[5].label.right, 444.0);
        // Under 40 DIP left: dropped.
        let dropped = run(cut[5].rect.left + 39.0);
        assert!(dropped[5].rect.width() <= 0.0);
        assert!(dropped[5].label.width() <= 0.0);
        assert!(dropped[4].rect.width() > 0.0);
    }

    #[test]
    fn buttons_follow_the_state_of_the_selected_service() {
        let running = service(ServiceState::Running, StartType::Auto, Some(7));
        let stopped = service(ServiceState::Stopped, StartType::Manual, None);
        let disabled = service(ServiceState::Stopped, StartType::Disabled, None);
        assert!(can(ToolButton::Stop, Some(&running), false));
        assert!(can(ToolButton::Restart, Some(&running), false));
        assert!(!can(ToolButton::Start, Some(&running), false));
        assert!(can(ToolButton::GoToProcess, Some(&running), false));
        assert!(can(ToolButton::Start, Some(&stopped), false));
        assert!(!can(ToolButton::Stop, Some(&stopped), false));
        assert!(!can(ToolButton::GoToProcess, Some(&stopped), false));
        assert!(!can(ToolButton::Start, Some(&disabled), false));
        assert!(can(ToolButton::StartType, Some(&disabled), false));
    }

    #[test]
    fn a_busy_service_allows_no_changes_and_no_selection_only_the_console() {
        let running = service(ServiceState::Running, StartType::Auto, Some(7));
        for button in [
            ToolButton::Start,
            ToolButton::Stop,
            ToolButton::Restart,
            ToolButton::StartType,
        ] {
            assert!(!can(button, Some(&running), true));
        }
        for button in ToolButton::ALL {
            assert_eq!(can(button, None, false), button == ToolButton::Console);
        }
    }
}
