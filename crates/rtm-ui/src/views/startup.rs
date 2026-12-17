//! The Startup tab: every program that starts with Windows, with a switch that enables or
//! disables it without deleting anything.
//!
//! Layout: a toolbar row with the actions of the selected entry, the sortable grid, and one
//! secondary-text line under it for the sources that could not be read.

use super::View;
use crate::{
    commands::{Command, Navigation},
    format::NumberFormat,
    gfx::{Graphics, TextStyle},
    grid::{Grid, GridEvent, padded},
    metrics::{self as m, Dpi, Point, Rect},
    startup_impact::{self, Impact, Measurement},
    strings::{Key, Language},
    table::{Modifiers, MouseEvent, PaintContext, Response},
    theme::Theme,
    tooltip::HelpTarget,
    uia::{UiaListButton, UiaListRow},
};
use rtm_core::{
    model::{Icon, ProcessKey, Snapshot},
    startup::{Hive, SourceFailure, StartupEntry, StartupSource, StartupState},
};
use std::{borrow::Cow, collections::HashMap, env, fs, io, path::PathBuf, sync::Arc};
use windows_core::Result;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDC_ARROW, IDC_SIZEWE, LoadCursorW, SetCursor};

/// Height of the secondary line under the table that names unreadable sources.
const FAILURE_LINE: f32 = m::ROW;
/// Cards sit 12 DIP from the window edge, like the chrome capsules; the buttons sit 6 DIP
/// inside the toolbar card.
const CARD_EDGE: f32 = 12.0;
const TOOLBAR_PAD: f32 = CARD_EDGE + 6.0;
const BUTTON_GAP: f32 = 8.0;
const SHIELD_WIDTH: f32 = 12.0;
const SHIELD_HEIGHT: f32 = 14.0;
const SHIELD_GAP: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupColumn {
    Name,
    Publisher,
    Status,
    Impact,
    Source,
    Command,
}

impl StartupColumn {
    pub const ALL: [Self; 6] = [
        Self::Name,
        Self::Publisher,
        Self::Status,
        Self::Impact,
        Self::Source,
        Self::Command,
    ];
    const DEFAULT_WIDTHS: [u16; 6] = [240, 170, 120, 120, 160, 420];

    pub const fn label(self) -> Key {
        match self {
            Self::Name => Key::Name,
            Self::Publisher => Key::Publisher,
            Self::Status => Key::Status,
            Self::Impact => Key::StartupImpact,
            Self::Source => Key::StartupSource,
            Self::Command => Key::CommandLine,
        }
    }

    pub const fn help(self) -> Option<Key> {
        match self {
            Self::Impact => Some(Key::HelpStartupImpact),
            Self::Source => Some(Key::HelpStartupSource),
            _ => None,
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Publisher => "publisher",
            Self::Status => "status",
            Self::Impact => "impact",
            Self::Source => "source",
            Self::Command => "command",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|column| column.id() == id)
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// One row: the entry, its icon (read once on the listing thread) and its search text.
pub struct StartupItem {
    pub entry: StartupEntry,
    pub icon: Option<Arc<Icon>>,
    search: String,
}

/// The raw names behind an entry (Run value name, file name, task path, service name),
/// so that a search finds an entry by the name it has on disk or in the registry.
fn source_search_text(source: &StartupSource) -> String {
    match source {
        StartupSource::RunKey { value_name, .. } => value_name.to_string(),
        StartupSource::StartupFolder { file, .. } => file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        StartupSource::PackagedApp {
            package_family_name,
            task_id,
        } => format!("{package_family_name} {task_id}"),
        StartupSource::ScheduledTask { path, .. } => path.to_string(),
        StartupSource::Service { name } => name.to_string(),
    }
}

impl StartupItem {
    pub fn new(entry: StartupEntry, icon: Option<Arc<Icon>>, language: Language) -> Self {
        let search = format!(
            "{}\n{}\n{}\n{}\n{}",
            entry.name,
            entry.publisher.as_deref().unwrap_or(""),
            entry.command,
            language.get(source_key(&entry.source)),
            source_search_text(&entry.source),
        )
        .to_lowercase();
        Self {
            entry,
            icon,
            search,
        }
    }

    /// The program file: the entry's image, or the shortcut itself for a Startup folder file.
    pub fn file(&self) -> Option<PathBuf> {
        self.entry
            .image
            .clone()
            .or_else(|| match &self.entry.source {
                StartupSource::StartupFolder { file, .. } => Some(file.clone()),
                _ => None,
            })
    }

    pub fn service_name(&self) -> Option<&str> {
        match &self.entry.source {
            StartupSource::Service { name } => Some(name),
            _ => None,
        }
    }
}

/// What a listing worker hands over.
pub struct Listing {
    pub items: Vec<StartupItem>,
    pub failures: Vec<SourceFailure>,
    pub impacts: HashMap<String, Measurement>,
}

pub const fn source_key(source: &StartupSource) -> Key {
    match source {
        StartupSource::RunKey {
            hive: Hive::CurrentUser,
            once: false,
            ..
        } => Key::StartupSourceRegistryUser,
        StartupSource::RunKey {
            hive: Hive::CurrentUser,
            once: true,
            ..
        } => Key::StartupSourceRunOnceUser,
        StartupSource::RunKey { once: false, .. } => Key::StartupSourceRegistryMachine,
        StartupSource::RunKey { once: true, .. } => Key::StartupSourceRunOnceMachine,
        StartupSource::StartupFolder { .. } => Key::StartupSourceFolder,
        StartupSource::PackagedApp { .. } => Key::StartupSourceStoreApp,
        StartupSource::ScheduledTask { .. } => Key::StartupSourceTask,
        StartupSource::Service { .. } => Key::StartupSourceService,
    }
}

const fn status_key(state: StartupState) -> Key {
    match state {
        StartupState::Enabled => Key::StartupEnabled,
        StartupState::Disabled { .. } => Key::StartupDisabled,
        StartupState::DisabledByPolicy => Key::StartupDisabledByPolicy,
    }
}

const fn impact_key(impact: Impact) -> Key {
    match impact {
        Impact::High => Key::StartupImpactHigh,
        Impact::Medium => Key::StartupImpactMedium,
        Impact::Low => Key::StartupImpactLow,
        Impact::NotMeasured => Key::StartupImpactNotMeasured,
    }
}

/// An enable or disable on its way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Busy {
    pub id: Arc<str>,
    pub enabling: bool,
}

/// The toolbar buttons, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Primary,
    OpenLocation,
    Properties,
    CopyCommand,
}

impl Button {
    const ALL: [Self; 4] = [
        Self::Primary,
        Self::OpenLocation,
        Self::Properties,
        Self::CopyCommand,
    ];
}

/// What the first toolbar button does for the selected entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    Enable,
    Disable,
    ManageInServices,
}

/// What the toolbar offers for the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolbarState {
    pub primary: Primary,
    pub primary_enabled: bool,
    /// The primary button needs administrator rights that this program lacks.
    pub shield: bool,
    pub file_actions: bool,
    pub copy: bool,
}

pub fn toolbar_state(item: Option<&StartupItem>, busy: bool, elevated: bool) -> ToolbarState {
    let Some(item) = item else {
        return ToolbarState {
            primary: Primary::Disable,
            primary_enabled: false,
            shield: false,
            file_actions: false,
            copy: false,
        };
    };
    let entry = &item.entry;
    let (primary, toggleable) = match (&entry.source, entry.state) {
        (StartupSource::Service { .. }, _) => (Primary::ManageInServices, true),
        (StartupSource::RunKey { once: true, .. }, state) => (
            if matches!(state, StartupState::Disabled { .. }) {
                Primary::Enable
            } else {
                Primary::Disable
            },
            false,
        ),
        (_, StartupState::Enabled) => (Primary::Disable, true),
        (_, StartupState::Disabled { .. }) => (Primary::Enable, true),
        (_, StartupState::DisabledByPolicy) => (Primary::Enable, false),
    };
    let toggles = primary != Primary::ManageInServices;
    ToolbarState {
        primary,
        primary_enabled: toggleable && !(busy && toggles),
        shield: toggles && toggleable && entry.needs_admin && !elevated,
        file_actions: item.file().is_some(),
        copy: !entry.command.is_empty(),
    }
}

/// The text of one cell. The status of the row being changed reads "Enabling…".
pub fn cell_text<'a>(
    column: StartupColumn,
    item: &'a StartupItem,
    measurement: Option<&Measurement>,
    busy: Option<&Busy>,
    language: Language,
) -> Cow<'a, str> {
    let entry = &item.entry;
    match column {
        StartupColumn::Name => Cow::Borrowed(&entry.name),
        StartupColumn::Publisher => Cow::Borrowed(entry.publisher.as_deref().unwrap_or("")),
        StartupColumn::Status => Cow::Borrowed(match busy {
            Some(busy) if busy.id == entry.id => language.get(if busy.enabling {
                Key::StartupEnabling
            } else {
                Key::StartupDisabling
            }),
            _ => language.get(status_key(entry.state)),
        }),
        StartupColumn::Impact => {
            Cow::Borrowed(language.get(impact_key(startup_impact::classify(measurement))))
        }
        StartupColumn::Source => Cow::Borrowed(language.get(source_key(&entry.source))),
        StartupColumn::Command => Cow::Borrowed(&entry.command),
    }
}

/// Indices of the items that match `filter` (lowercase), in the requested order.
pub fn build_order(
    items: &[StartupItem],
    filter: &str,
    sort: (StartupColumn, bool),
    impacts: &HashMap<String, Measurement>,
    language: Language,
) -> Vec<usize> {
    let filter = filter.trim();
    let mut order: Vec<usize> = (0..items.len())
        .filter(|&index| filter.is_empty() || items[index].search.contains(filter))
        .collect();
    let (column, descending) = sort;
    let impact_of =
        |item: &StartupItem| startup_impact::classify(impacts.get(&*item.entry.id)).rank();
    let state_rank = |item: &StartupItem| match item.entry.state {
        StartupState::Enabled => 0,
        StartupState::Disabled { .. } => 1,
        StartupState::DisabledByPolicy => 2,
    };
    order.sort_by(|&a, &b| {
        let (a, b) = (&items[a], &items[b]);
        let primary = match column {
            StartupColumn::Name => a
                .entry
                .name
                .to_lowercase()
                .cmp(&b.entry.name.to_lowercase()),
            StartupColumn::Publisher => a
                .entry
                .publisher
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b.entry.publisher.as_deref().unwrap_or("").to_lowercase()),
            StartupColumn::Status => state_rank(a).cmp(&state_rank(b)),
            StartupColumn::Impact => impact_of(b).cmp(&impact_of(a)),
            StartupColumn::Source => language
                .get(source_key(&a.entry.source))
                .cmp(language.get(source_key(&b.entry.source))),
            StartupColumn::Command => a
                .entry
                .command
                .to_lowercase()
                .cmp(&b.entry.command.to_lowercase()),
        };
        let primary = if descending {
            primary.reverse()
        } else {
            primary
        };
        primary
            .then_with(|| {
                a.entry
                    .name
                    .to_lowercase()
                    .cmp(&b.entry.name.to_lowercase())
            })
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
    order
}

/// "scheduled tasks (access denied), services (…)" for the line under the table.
pub fn failure_text(failures: &[SourceFailure]) -> String {
    failures
        .iter()
        .map(|failure| format!("{} ({})", failure.source, failure.message))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Sort and widths, kept in `startup-view.ini` next to `settings.ini`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewSettings {
    pub sort: StartupColumn,
    pub descending: bool,
    pub widths: [u16; 6],
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            sort: StartupColumn::Name,
            descending: false,
            widths: StartupColumn::DEFAULT_WIDTHS,
        }
    }
}

impl ViewSettings {
    pub fn serialize(&self) -> String {
        let mut text = format!(
            "[view]\nsort={}\ndescending={}\n\n[columns]\n",
            self.sort.id(),
            u8::from(self.descending)
        );
        for column in StartupColumn::ALL {
            text.push_str(&format!(
                "{}={}\n",
                column.id(),
                self.widths[column.index()]
            ));
        }
        text
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        let mut section = "";
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if let Some(header) = line
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                section = header;
                continue;
            }
            let Some((key, value)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else {
                continue;
            };
            match (section, key) {
                ("view", "sort") => {
                    if let Some(column) = StartupColumn::from_id(value) {
                        settings.sort = column;
                    }
                }
                ("view", "descending") => match value {
                    "0" => settings.descending = false,
                    "1" => settings.descending = true,
                    _ => {}
                },
                ("columns", id) => {
                    if let (Some(column), Ok(width)) =
                        (StartupColumn::from_id(id), value.parse::<u16>())
                    {
                        settings.widths[column.index()] = crate::view_model::normalize_width(width);
                    }
                }
                _ => {}
            }
        }
        settings
    }

    fn path() -> Option<PathBuf> {
        env::var_os("APPDATA")
            .filter(|dir| !dir.is_empty())
            .map(|dir| {
                PathBuf::from(dir)
                    .join("RustTaskManager")
                    .join("startup-view.ini")
            })
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|path| fs::read_to_string(path).ok())
            .map_or_else(Self::default, |text| Self::parse(&text))
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(path) = Self::path() else {
            return Ok(());
        };
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        fs::write(path, self.serialize())
    }
}

pub struct StartupView {
    grid: Grid,
    bounds: Rect,
    items: Vec<StartupItem>,
    failures: Vec<SourceFailure>,
    impacts: HashMap<String, Measurement>,
    order: Vec<usize>,
    filter: String,
    settings: ViewSettings,
    selected_id: Option<Arc<str>>,
    busy: Option<Busy>,
    loaded: bool,
    elevated: bool,
    language: Language,
    buttons: [Rect; 4],
    button_widths: [f32; 4],
    hover: Option<Button>,
    settings_dirty: bool,
}

impl StartupView {
    pub fn new(language: Language, elevated: bool) -> Self {
        Self {
            grid: Grid::default(),
            bounds: Rect::default(),
            items: Vec::new(),
            failures: Vec::new(),
            impacts: HashMap::new(),
            order: Vec::new(),
            filter: String::new(),
            settings: ViewSettings::load(),
            selected_id: None,
            busy: None,
            loaded: false,
            elevated,
            language,
            buttons: [Rect::default(); 4],
            button_widths: [96.0; 4],
            hover: None,
            settings_dirty: false,
        }
    }

    pub fn measure_controls(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        let width = |gfx: &mut Graphics, key| -> Result<f32> {
            Ok(gfx.measure(language.get(key), TextStyle::Body)? + 2.0 * m::TAB_PAD)
        };
        let mut primary = 0.0_f32;
        for key in [
            Key::StartupEnable,
            Key::StartupDisable,
            Key::StartupManageInServices,
        ] {
            primary = primary.max(width(gfx, key)?);
        }
        self.button_widths = [
            primary + SHIELD_WIDTH + SHIELD_GAP,
            width(gfx, Key::OpenFileLocation)?,
            width(gfx, Key::FileProperties)?,
            width(gfx, Key::StartupCopyCommand)?,
        ];
        self.layout_buttons();
        Ok(())
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn set_busy(&mut self, busy: Option<Busy>) {
        self.busy = busy;
    }

    pub fn busy(&self) -> Option<&Busy> {
        self.busy.as_ref()
    }

    /// Takes a fresh listing, keeping the selection by entry id.
    pub fn set_listing(&mut self, listing: Listing) {
        self.items = listing.items;
        self.failures = listing.failures;
        self.impacts = listing.impacts;
        self.loaded = true;
        self.rebuild();
    }

    pub fn set_impacts(&mut self, impacts: HashMap<String, Measurement>) {
        self.impacts = impacts;
        self.rebuild();
    }

    pub fn set_filter(&mut self, filter: &str) -> bool {
        let filter = filter.trim().to_lowercase();
        if filter == self.filter {
            return false;
        }
        self.filter = filter;
        self.grid.reset_scroll();
        self.rebuild();
        true
    }

    fn rebuild(&mut self) {
        self.order = build_order(
            &self.items,
            &self.filter,
            (self.settings.sort, self.settings.descending),
            &self.impacts,
            self.language,
        );
        self.grid.set_len(self.order.len());
        let position = self.selected_id.as_ref().and_then(|id| {
            self.order
                .iter()
                .position(|&index| self.items[index].entry.id == *id)
        });
        self.grid.select(position);
        if position.is_none() {
            self.selected_id = None;
        }
    }

    fn layout_buttons(&mut self) {
        let top = self.bounds.top + m::MODE_MARGIN;
        let mut left = self.bounds.left + TOOLBAR_PAD;
        for (rect, width) in self.buttons.iter_mut().zip(self.button_widths) {
            *rect = Rect::new(left, top, left + width, top + m::MODE_HEIGHT);
            left += width + BUTTON_GAP;
        }
    }

    fn failure_line(&self) -> bool {
        !self.failures.is_empty()
    }

    fn widths(&self) -> [u16; 6] {
        self.settings.widths
    }

    pub fn selected_item(&self) -> Option<&StartupItem> {
        let index = self.grid.selected()?;
        self.order.get(index).map(|&item| &self.items[item])
    }

    pub fn item_by_id(&self, id: &str) -> Option<&StartupItem> {
        self.items.iter().find(|item| &*item.entry.id == id)
    }

    pub fn items(&self) -> &[StartupItem] {
        &self.items
    }

    pub fn toolbar(&self) -> ToolbarState {
        toolbar_state(self.selected_item(), self.busy.is_some(), self.elevated)
    }

    /// The command the Space key and the primary button run for the selection.
    pub fn primary_command(&self) -> Option<Command> {
        let state = self.toolbar();
        if !state.primary_enabled {
            return None;
        }
        Some(match state.primary {
            Primary::ManageInServices => Command::StartupManageInServices,
            Primary::Enable | Primary::Disable => Command::StartupToggle,
        })
    }

    pub fn context_command_enabled(&self, command: Command) -> bool {
        let state = self.toolbar();
        match command {
            Command::StartupToggle | Command::StartupManageInServices => {
                state.primary_enabled
                    && (command == Command::StartupManageInServices)
                        == (state.primary == Primary::ManageInServices)
            }
            Command::OpenFileLocation | Command::FileProperties => state.file_actions,
            Command::StartupCopyCommand => state.copy,
            _ => false,
        }
    }

    pub fn take_settings_dirty(&mut self) -> Option<ViewSettings> {
        std::mem::take(&mut self.settings_dirty).then_some(self.settings)
    }

    pub fn header_contains(&self, point: Point) -> bool {
        self.grid.header_contains(point)
    }

    pub fn context_target(&mut self, point: Option<Point>) -> Option<Point> {
        match point {
            Some(point) => self.grid.context_select(point).then_some(point),
            None => self.grid.context_anchor(),
        }
        .inspect(|_| self.sync_selection())
    }

    fn sync_selection(&mut self) {
        self.selected_id = self.selected_item().map(|item| Arc::clone(&item.entry.id));
    }

    /// The text for the status bar.
    pub fn status_text(&self, theme_numbers: &NumberFormat, language: Language) -> String {
        if let Some(item) = self.selected_item() {
            let measurement = self.impacts.get(&*item.entry.id);
            return match measurement {
                Some(m) => {
                    let impact = language.get(impact_key(startup_impact::classify(Some(m))));
                    let io = if m.io_bytes >= 1024 * 1024 {
                        theme_numbers.memory(m.io_bytes)
                    } else {
                        format!(
                            "{} {}",
                            theme_numbers.integer(m.io_bytes / 1024),
                            language.get(Key::StartupKilobytes)
                        )
                    };
                    language
                        .get(Key::StartupImpactDetail)
                        .replace("{impact}", impact)
                        .replace("{cpu}", &theme_numbers.seconds(m.cpu_ms as f64 / 1000.0))
                        .replace("{io}", &io)
                        .replace("{date}", &startup_impact::date_text(m.measured_at))
                }
                None => language.get(Key::StartupImpactNone).to_owned(),
            };
        }
        let disabled = self
            .items
            .iter()
            .filter(|item| item.entry.state != StartupState::Enabled)
            .count();
        language
            .get(Key::StartupSummary)
            .replace("{count}", &theme_numbers.integer(self.items.len() as u64))
            .replace("{disabled}", &theme_numbers.integer(disabled as u64))
    }

    fn button_at(&self, point: Point) -> Option<Button> {
        Button::ALL
            .into_iter()
            .zip(self.buttons)
            .find_map(|(button, rect)| rect.contains(point).then_some(button))
    }

    fn button_enabled(&self, button: Button) -> bool {
        let state = self.toolbar();
        match button {
            Button::Primary => state.primary_enabled,
            Button::OpenLocation | Button::Properties => state.file_actions,
            Button::CopyCommand => state.copy,
        }
    }

    fn button_command(&self, button: Button) -> Option<Command> {
        match button {
            Button::Primary => self.primary_command(),
            Button::OpenLocation => Some(Command::OpenFileLocation),
            Button::Properties => Some(Command::FileProperties),
            Button::CopyCommand => Some(Command::StartupCopyCommand),
        }
    }

    pub(crate) fn uia_rows(&self, context: &PaintContext<'_>) -> Vec<UiaListRow> {
        let language = context.language;
        let body = self.grid.body();
        let visible = self.grid.visible_rows();
        self.order
            .iter()
            .enumerate()
            .map(|(row, &index)| {
                let item = &self.items[index];
                let measurement = self.impacts.get(&*item.entry.id);
                let rect = self.grid.row_rect(row);
                let name = format!(
                    "{}, {}, {}",
                    item.entry.name,
                    cell_text(
                        StartupColumn::Status,
                        item,
                        measurement,
                        self.busy.as_ref(),
                        language
                    ),
                    cell_text(StartupColumn::Impact, item, measurement, None, language),
                );
                UiaListRow {
                    name,
                    help: item.entry.command.to_string(),
                    rect,
                    selected: self.grid.selected() == Some(row),
                    offscreen: !visible.contains(&row) || rect.bottom <= body.top,
                }
            })
            .collect()
    }

    pub fn select_row(&mut self, row: usize) -> bool {
        if row >= self.order.len() {
            return false;
        }
        self.grid.select(Some(row));
        self.grid.ensure_visible(row);
        self.sync_selection();
        true
    }

    pub(crate) fn uia_buttons(&self, language: Language) -> Vec<UiaListButton> {
        let labels = self.toolbar_labels(language);
        let enabled = self.toolbar_enabled();
        (0..4)
            .map(|index| UiaListButton {
                name: labels[index].to_owned(),
                rect: self.buttons[index],
                enabled: enabled[index],
            })
            .collect()
    }

    pub fn grid_rect(&self) -> Rect {
        self.grid.bounds()
    }

    pub fn toolbar_rects(&self) -> [Rect; 4] {
        self.buttons
    }

    pub fn toolbar_labels(&self, language: Language) -> [&'static str; 4] {
        let primary = match self.toolbar().primary {
            Primary::Enable => Key::StartupEnable,
            Primary::Disable => Key::StartupDisable,
            Primary::ManageInServices => Key::StartupManageInServices,
        };
        [
            language.get(primary),
            language.get(Key::OpenFileLocation),
            language.get(Key::FileProperties),
            language.get(Key::StartupCopyCommand),
        ]
    }

    pub fn toolbar_enabled(&self) -> [bool; 4] {
        Button::ALL.map(|button| self.button_enabled(button))
    }

    pub fn toolbar_commands(&self) -> [Option<Command>; 4] {
        Button::ALL.map(|button| self.button_command(button))
    }

    fn after_grid(&mut self, output: crate::grid::GridOutput) -> Response {
        let mut response = output.response;
        match output.event {
            GridEvent::Select => {
                self.sync_selection();
                response.changed = true;
            }
            GridEvent::Sort(column) => {
                if let Some(&column) = StartupColumn::ALL.get(column) {
                    if self.settings.sort == column {
                        self.settings.descending = !self.settings.descending;
                    } else {
                        self.settings.sort = column;
                        // Impact reads best heaviest first, everything else A to Z.
                        self.settings.descending = false;
                    }
                    self.settings_dirty = true;
                    self.rebuild();
                    response.changed = true;
                }
            }
            GridEvent::Resize(column, width) => {
                if column < self.settings.widths.len() {
                    self.settings.widths[column] = width;
                    self.settings_dirty = true;
                    self.layout_grid();
                    response.changed = true;
                }
            }
            GridEvent::None => {}
        }
        response
    }

    fn layout_grid(&mut self) {
        let top = self.bounds.top + m::MODE_HEIGHT + 2.0 * m::MODE_MARGIN;
        let bottom = if self.failure_line() {
            self.bounds.bottom - FAILURE_LINE
        } else {
            self.bounds.bottom
        };
        let widths = self.widths();
        self.grid.layout(
            Rect::new(self.bounds.left, top, self.bounds.right, bottom.max(top)),
            &widths,
        );
    }

    fn paint_button(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        button: Button,
        label: &str,
        state: &ToolbarState,
    ) -> Result<()> {
        let theme = context.theme;
        let rect = self.buttons[Button::ALL
            .iter()
            .position(|candidate| *candidate == button)
            .unwrap_or(0)];
        let enabled = self.button_enabled(button);
        gfx.button(rect, enabled && self.hover == Some(button));
        let body = rect.expand(-context.dpi.hairline());
        let mut text_rect = body;
        if button == Button::Primary {
            // The shield sits in a fixed slot so the label does not jump.
            let slot = SHIELD_WIDTH + SHIELD_GAP;
            text_rect.left += m::TAB_PAD / 2.0 + slot / 2.0;
            text_rect.right -= m::TAB_PAD / 2.0 - slot / 2.0 + slot;
            if state.shield {
                let left = body.left + m::TAB_PAD / 2.0;
                paint_shield(
                    gfx,
                    Point {
                        x: left,
                        y: body.top + (body.height() - SHIELD_HEIGHT) / 2.0,
                    },
                    context.dpi,
                    if enabled {
                        theme.accent
                    } else {
                        theme.secondary
                    },
                )?;
            }
        }
        gfx.text(
            label,
            text_rect,
            TextStyle::Center,
            if enabled { theme.text } else { theme.secondary },
        )
    }

    fn paint_cells(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        row: usize,
        rect: Rect,
        edges: &[(f32, f32)],
    ) -> Result<()> {
        let theme = context.theme;
        let item = &self.items[self.order[row]];
        let measurement = self.impacts.get(&*item.entry.id);
        let disabled = !matches!(item.entry.state, StartupState::Enabled);
        let color = if disabled {
            theme.secondary
        } else {
            theme.text
        };
        for (column, &(left, right)) in StartupColumn::ALL.into_iter().zip(edges) {
            let cell = Rect::new(left, rect.top, right, rect.bottom);
            let mut text_rect = padded(cell);
            if column == StartupColumn::Name {
                let icon_left = cell.left + m::ICON_PAD;
                let icon_top = rect.top + (m::ROW - m::ICON) / 2.0;
                if let Some(icon) = &item.icon
                    && icon_left + m::ICON <= cell.right
                {
                    gfx.icon(
                        icon,
                        Rect::new(icon_left, icon_top, icon_left + m::ICON, icon_top + m::ICON),
                    )?;
                }
                text_rect.left = icon_left + m::ICON + m::ICON_GAP;
            }
            let text = cell_text(
                column,
                item,
                measurement,
                self.busy.as_ref(),
                context.language,
            );
            let color = if column == StartupColumn::Impact
                && startup_impact::classify(measurement) == Impact::High
            {
                theme.warning
            } else if column == StartupColumn::Impact
                && startup_impact::classify(measurement) == Impact::NotMeasured
            {
                theme.secondary
            } else {
                color
            };
            gfx.text(&text, text_rect, TextStyle::Body, color)?;
        }
        Ok(())
    }
}

fn paint_shield(
    gfx: &mut Graphics,
    origin: Point,
    dpi: Dpi,
    color: crate::theme::Color,
) -> Result<()> {
    let at = |x: f32, y: f32| Point {
        x: origin.x + x,
        y: origin.y + y,
    };
    let outline = [
        at(0.5, 2.0),
        at(SHIELD_WIDTH / 2.0, 0.5),
        at(SHIELD_WIDTH - 0.5, 2.0),
        at(SHIELD_WIDTH - 0.5, 7.5),
        at(SHIELD_WIDTH / 2.0, SHIELD_HEIGHT - 0.5),
        at(0.5, 7.5),
        at(0.5, 2.0),
    ];
    let width = dpi.hairline().max(1.0);
    for pair in outline.windows(2) {
        gfx.line(pair[0], pair[1], width, color)?;
    }
    gfx.line(
        at(SHIELD_WIDTH / 2.0, 3.0),
        at(SHIELD_WIDTH / 2.0, 9.0),
        width,
        color,
    )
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

impl View for StartupView {
    fn help_at(&self, point: Point) -> Option<HelpTarget> {
        let (index, anchor) = self.grid.header_column_at(point)?;
        let column = *StartupColumn::ALL.get(index)?;
        Some(HelpTarget {
            title: column.label(),
            body: column.help()?,
            anchor,
        })
    }

    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
        self.layout_buttons();
        self.layout_grid();
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme: &Theme = context.theme;
        let language = context.language;
        let titles = StartupColumn::ALL.map(|column| language.get(column.label()));
        self.grid.paint(
            gfx,
            context,
            &titles,
            &[false; 6],
            Some((self.settings.sort.index(), self.settings.descending)),
            |gfx, row, rect, edges| self.paint_cells(gfx, context, row, rect, edges),
        )?;
        let toolbar = Rect {
            bottom: self.grid.header_rect().top,
            ..self.bounds
        };
        gfx.restore_ambient(toolbar);
        gfx.card(toolbar.inset(CARD_EDGE, 3.0));
        let state = self.toolbar();
        let labels = self.toolbar_labels(language);
        for (button, label) in Button::ALL.into_iter().zip(labels) {
            self.paint_button(gfx, context, button, label, &state)?;
        }
        let body = self.grid.body();
        if self.order.is_empty() {
            let key = if !self.loaded {
                Key::StartupLoading
            } else if self.items.is_empty() {
                Key::StartupEmpty
            } else {
                Key::StartupNoMatches
            };
            gfx.text(
                language.get(key),
                Rect::new(
                    body.left + m::TOP_PAD,
                    body.top + m::ROW / 2.0,
                    body.right - m::TOP_PAD,
                    body.top + m::ROW * 1.5,
                ),
                TextStyle::Body,
                theme.secondary,
            )?;
        }
        if self.failure_line() {
            gfx.restore_ambient(Rect {
                top: body.bottom,
                ..self.bounds
            });
            let line = Rect::new(
                self.bounds.left + m::TOP_PAD,
                self.bounds.bottom - FAILURE_LINE,
                self.bounds.right - m::TOP_PAD,
                self.bounds.bottom,
            );
            gfx.text(
                &language
                    .get(Key::StartupCouldNotRead)
                    .replace("{sources}", &failure_text(&self.failures)),
                line,
                TextStyle::Body,
                theme.secondary,
            )?;
        }
        Ok(())
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        let point = match event {
            MouseEvent::Move(point) | MouseEvent::Down(point, _) | MouseEvent::Up(point) => {
                Some(point)
            }
            _ => None,
        };
        let hover = point.and_then(|point| self.button_at(point));
        let mut hover_changed = false;
        if matches!(event, MouseEvent::Move(_) | MouseEvent::Leave) && hover != self.hover {
            self.hover = hover;
            hover_changed = true;
        }
        if let MouseEvent::Down(point, _) = event
            && let Some(button) = self.button_at(point)
        {
            let command = self
                .button_enabled(button)
                .then(|| self.button_command(button))
                .flatten();
            return Response {
                command,
                ..Response::default()
            };
        }
        let was_resizing = point.is_some_and(|point| self.grid.resize_cursor(point));
        let output = self.grid.mouse(event);
        let mut response = self.after_grid(output);
        if let Some(point) = point {
            let resizing = self.grid.resize_cursor(point);
            if resizing || was_resizing {
                set_resize_cursor(resizing);
            }
        }
        if hover_changed {
            response.changed = true;
        }
        response
    }

    fn key(&mut self, key: Navigation, _modifiers: Modifiers) -> Response {
        if key == Navigation::Toggle {
            return Response {
                command: self.primary_command(),
                ..Response::default()
            };
        }
        let output = self.grid.key(key);
        self.after_grid(output)
    }

    fn on_snapshot(&mut self, _snapshot: Arc<Snapshot>) {}

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn only_technical_startup_columns_have_help() {
        assert_eq!(StartupColumn::Name.help(), None);
        assert_eq!(StartupColumn::Impact.help(), Some(Key::HelpStartupImpact));
        assert_eq!(StartupColumn::Source.help(), Some(Key::HelpStartupSource));
    }

    fn entry(name: &str, source: StartupSource, state: StartupState) -> StartupEntry {
        StartupEntry {
            id: Arc::from(source.id()),
            name: Arc::from(name),
            command: Arc::from(format!(r#""C:\Apps\{name}.exe" /silent"#)),
            image: Some(PathBuf::from(format!(r"C:\Apps\{name}.exe"))),
            publisher: Some(Arc::from("Acme")),
            source,
            state,
            needs_admin: false,
        }
    }

    fn run(name: &str, hive: Hive, once: bool) -> StartupSource {
        StartupSource::RunKey {
            hive,
            wow64: false,
            once,
            value_name: Arc::from(name),
        }
    }

    fn item(name: &str, source: StartupSource, state: StartupState) -> StartupItem {
        StartupItem::new(entry(name, source, state), None, Language::English)
    }

    fn enabled(name: &str) -> StartupItem {
        item(
            name,
            run(name, Hive::CurrentUser, false),
            StartupState::Enabled,
        )
    }

    #[test]
    fn toolbar_offers_the_opposite_state_and_manage_for_services() {
        let on = enabled("a");
        assert_eq!(
            toolbar_state(Some(&on), false, false).primary,
            Primary::Disable
        );
        let off = item(
            "b",
            run("b", Hive::CurrentUser, false),
            StartupState::Disabled { since: None },
        );
        let state = toolbar_state(Some(&off), false, false);
        assert_eq!(state.primary, Primary::Enable);
        assert!(state.primary_enabled);
        let service = item(
            "c",
            StartupSource::Service {
                name: Arc::from("c"),
            },
            StartupState::Enabled,
        );
        let state = toolbar_state(Some(&service), true, false);
        assert_eq!(state.primary, Primary::ManageInServices);
        assert!(
            state.primary_enabled,
            "managing in Services is not blocked by a busy toggle"
        );
        assert!(!state.shield);
    }

    #[test]
    fn toolbar_blocks_policy_run_once_busy_and_no_selection() {
        let policy = item(
            "p",
            run("p", Hive::LocalMachine, false),
            StartupState::DisabledByPolicy,
        );
        assert!(!toolbar_state(Some(&policy), false, false).primary_enabled);
        let once = item(
            "o",
            run("o", Hive::CurrentUser, true),
            StartupState::Enabled,
        );
        assert!(!toolbar_state(Some(&once), false, false).primary_enabled);
        assert!(!toolbar_state(Some(&enabled("a")), true, false).primary_enabled);
        let none = toolbar_state(None, false, false);
        assert!(!none.primary_enabled && !none.file_actions && !none.copy);
    }

    #[test]
    fn the_shield_shows_only_for_admin_entries_without_elevation() {
        let mut machine = enabled("m");
        machine.entry.needs_admin = true;
        assert!(toolbar_state(Some(&machine), false, false).shield);
        assert!(!toolbar_state(Some(&machine), false, true).shield);
        assert!(!toolbar_state(Some(&enabled("u")), false, false).shield);
    }

    #[test]
    fn file_actions_need_a_file_and_a_startup_folder_uses_its_shortcut() {
        let mut no_image = enabled("x");
        no_image.entry.image = None;
        assert!(!toolbar_state(Some(&no_image), false, false).file_actions);
        let folder = item(
            "f",
            StartupSource::StartupFolder {
                common: false,
                file: PathBuf::from(r"C:\Start\f.lnk"),
            },
            StartupState::Enabled,
        );
        let mut folder = folder;
        folder.entry.image = None;
        assert_eq!(folder.file().as_deref(), Some(Path::new(r"C:\Start\f.lnk")));
    }

    #[test]
    fn source_labels_cover_every_source() {
        let sources = [
            (
                run("a", Hive::CurrentUser, false),
                Key::StartupSourceRegistryUser,
            ),
            (
                run("a", Hive::LocalMachine, false),
                Key::StartupSourceRegistryMachine,
            ),
            (
                run("a", Hive::CurrentUser, true),
                Key::StartupSourceRunOnceUser,
            ),
            (
                run("a", Hive::LocalMachine, true),
                Key::StartupSourceRunOnceMachine,
            ),
            (
                StartupSource::StartupFolder {
                    common: true,
                    file: PathBuf::from("x"),
                },
                Key::StartupSourceFolder,
            ),
            (
                StartupSource::PackagedApp {
                    package_family_name: Arc::from("p"),
                    task_id: Arc::from("t"),
                },
                Key::StartupSourceStoreApp,
            ),
            (
                StartupSource::ScheduledTask {
                    path: Arc::from(r"\t"),
                    boot: false,
                },
                Key::StartupSourceTask,
            ),
            (
                StartupSource::Service {
                    name: Arc::from("s"),
                },
                Key::StartupSourceService,
            ),
        ];
        for (source, key) in sources {
            assert_eq!(source_key(&source), key);
        }
    }

    #[test]
    fn busy_status_and_impact_cells() {
        let on = enabled("a");
        let busy = Busy {
            id: Arc::clone(&on.entry.id),
            enabling: false,
        };
        let text = |column, measurement, busy| {
            cell_text(column, &on, measurement, busy, Language::English).into_owned()
        };
        assert_eq!(text(StartupColumn::Status, None, None), "Enabled");
        assert_eq!(text(StartupColumn::Status, None, Some(&busy)), "Disabling…");
        let other = Busy {
            id: Arc::from("someone else"),
            enabling: true,
        };
        assert_eq!(text(StartupColumn::Status, None, Some(&other)), "Enabled");
        assert_eq!(text(StartupColumn::Impact, None, None), "Not measured");
        let heavy = Measurement {
            cpu_ms: 5_000,
            io_bytes: 0,
            measured_at: 0,
        };
        assert_eq!(text(StartupColumn::Impact, Some(&heavy), None), "High");
        assert_eq!(text(StartupColumn::Source, None, None), "Registry (user)");
    }

    #[test]
    fn order_filters_and_sorts_with_stable_ties() {
        let items = vec![
            enabled("beta"),
            item(
                "Alpha",
                run("Alpha", Hive::LocalMachine, false),
                StartupState::Disabled { since: None },
            ),
            enabled("gamma"),
        ];
        let none = HashMap::new();
        let order =
            |filter: &str, sort| build_order(&items, filter, sort, &none, Language::English);
        assert_eq!(order("", (StartupColumn::Name, false)), vec![1, 0, 2]);
        assert_eq!(order("", (StartupColumn::Name, true)), vec![2, 0, 1]);
        assert_eq!(order("", (StartupColumn::Status, false)), vec![0, 2, 1]);
        assert_eq!(
            order("registry (machine)", (StartupColumn::Name, false)),
            vec![1]
        );
        assert_eq!(
            order(
                "GAMMA".to_lowercase().as_str(),
                (StartupColumn::Name, false)
            ),
            vec![2]
        );
        assert!(order("nothing", (StartupColumn::Name, false)).is_empty());
    }

    #[test]
    fn impact_sorts_heaviest_first_and_not_measured_last() {
        let items = vec![enabled("a"), enabled("b"), enabled("c")];
        let mut impacts = HashMap::new();
        let measure = |cpu_ms| Measurement {
            cpu_ms,
            io_bytes: 0,
            measured_at: 0,
        };
        impacts.insert(items[1].entry.id.to_string(), measure(5_000));
        impacts.insert(items[2].entry.id.to_string(), measure(10));
        let order = build_order(
            &items,
            "",
            (StartupColumn::Impact, false),
            &impacts,
            Language::English,
        );
        assert_eq!(order, vec![1, 2, 0]);
    }

    #[test]
    fn failures_read_as_one_line() {
        let failures = vec![
            SourceFailure {
                source: "scheduled tasks",
                message: "access denied".into(),
            },
            SourceFailure {
                source: "services",
                message: "unavailable".into(),
            },
        ];
        assert_eq!(
            failure_text(&failures),
            "scheduled tasks (access denied), services (unavailable)"
        );
    }

    #[test]
    fn view_settings_round_trip_and_ignore_garbage() {
        let settings = ViewSettings {
            sort: StartupColumn::Impact,
            descending: true,
            widths: [111, 122, 133, 144, 155, 166],
        };
        assert_eq!(ViewSettings::parse(&settings.serialize()), settings);
        assert_eq!(
            ViewSettings::parse("[view]\nsort=bogus\ndescending=x\n[columns]\nname=zzz\nfuture=3"),
            ViewSettings::default()
        );
    }

    #[test]
    fn listing_keeps_the_selection_by_id_across_refreshes() {
        let mut view = StartupView::new(Language::English, false);
        let listing = |names: &[&str]| Listing {
            items: names.iter().map(|name| enabled(name)).collect(),
            failures: Vec::new(),
            impacts: HashMap::new(),
        };
        view.layout(Rect::new(0.0, 0.0, 900.0, 400.0), Dpi::new(96));
        view.set_listing(listing(&["a", "b", "c"]));
        assert!(view.select_row(1));
        assert_eq!(
            view.selected_item().map(|i| i.entry.name.to_string()),
            Some("b".into())
        );
        view.set_listing(listing(&["0", "a", "b", "c"]));
        assert_eq!(
            view.selected_item().map(|i| i.entry.name.to_string()),
            Some("b".into())
        );
        view.set_listing(listing(&["a", "c"]));
        assert!(view.selected_item().is_none());
    }

    #[test]
    fn the_filter_applies_to_the_view_and_reports_changes_only() {
        let mut view = StartupView::new(Language::English, false);
        view.set_listing(Listing {
            items: vec![enabled("Spotify"), enabled("Docker")],
            failures: Vec::new(),
            impacts: HashMap::new(),
        });
        assert!(view.set_filter("  SPOT "));
        assert_eq!(view.order.len(), 1);
        assert!(!view.set_filter("spot"));
        assert!(view.set_filter(""));
        assert_eq!(view.order.len(), 2);
    }

    #[test]
    fn the_filter_also_matches_the_run_value_name_and_the_file_name() {
        let mut view = StartupView::new(Language::English, false);
        let named = item(
            "Friendly Name",
            run("RawValueName", Hive::CurrentUser, false),
            StartupState::Enabled,
        );
        let in_folder = item(
            "Other",
            StartupSource::StartupFolder {
                common: false,
                file: PathBuf::from(r"C:\Users\x\Startup\launcher.lnk"),
            },
            StartupState::Enabled,
        );
        view.set_listing(Listing {
            items: vec![named, in_folder],
            failures: Vec::new(),
            impacts: HashMap::new(),
        });
        assert!(view.set_filter("rawvaluename"));
        assert_eq!(view.order.len(), 1);
        assert!(view.set_filter("launcher.lnk"));
        assert_eq!(view.order.len(), 1);
    }

    #[test]
    fn space_and_primary_button_map_to_the_right_command() {
        let mut view = StartupView::new(Language::English, false);
        view.layout(Rect::new(0.0, 0.0, 900.0, 400.0), Dpi::new(96));
        view.set_listing(Listing {
            items: vec![
                enabled("a"),
                item(
                    "svc",
                    StartupSource::Service {
                        name: Arc::from("svc"),
                    },
                    StartupState::Enabled,
                ),
            ],
            failures: Vec::new(),
            impacts: HashMap::new(),
        });
        assert_eq!(view.primary_command(), None);
        view.select_row(0);
        assert_eq!(view.primary_command(), Some(Command::StartupToggle));
        assert_eq!(
            view.key(Navigation::Toggle, Modifiers::default()).command,
            Some(Command::StartupToggle)
        );
        view.select_row(1);
        assert_eq!(
            view.primary_command(),
            Some(Command::StartupManageInServices)
        );
        assert!(view.context_command_enabled(Command::StartupManageInServices));
        assert!(!view.context_command_enabled(Command::StartupToggle));
    }

    #[test]
    fn status_text_summarises_or_describes_the_selection() {
        let mut view = StartupView::new(Language::English, false);
        let numbers = NumberFormat::current(Language::English);
        let a = enabled("a");
        let mut impacts = HashMap::new();
        impacts.insert(
            a.entry.id.to_string(),
            Measurement {
                cpu_ms: 1_500,
                io_bytes: 200 * 1024,
                measured_at: 1_765_843_200,
            },
        );
        view.set_listing(Listing {
            items: vec![
                a,
                item(
                    "b",
                    run("b", Hive::CurrentUser, false),
                    StartupState::Disabled { since: None },
                ),
            ],
            failures: Vec::new(),
            impacts,
        });
        let summary = view.status_text(&numbers, Language::English);
        assert!(
            summary.contains("2 entries") && summary.contains("1 disabled"),
            "{summary}"
        );
        view.layout(Rect::new(0.0, 0.0, 900.0, 400.0), Dpi::new(96));
        view.select_row(0);
        let detail = view.status_text(&numbers, Language::English);
        assert!(
            detail.contains("High") && detail.contains("2025-12-16") && detail.contains("200"),
            "{detail}"
        );
        view.select_row(1);
        assert!(
            view.status_text(&numbers, Language::English)
                .contains("not been measured")
        );
    }
}
