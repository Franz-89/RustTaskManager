//! Pure Rust UI Automation tree snapshot, navigation, hit-testing, and event diffing.
#![allow(non_upper_case_globals)]

use crate::{
    commands::Tab,
    details_pane::SubTab,
    metrics::{Dpi, Point, Rect},
    strings::{Key, Language},
    view_model::{Column, Mode, Section},
    views::{
        diagnosis::{ButtonKind, UiaDiagItem},
        settings::{Section as SettingsSection, SettingId},
    },
};
use rtm_core::model::ProcessKey;
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    ExpandCollapseState_LeafNode, UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId,
    UIA_CONTROLTYPE_ID, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
    UIA_GroupControlTypeId, UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId,
    UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_RadioButtonControlTypeId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_StatusBarControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UiaAppendRuntimeId, UiaRect,
};

/// Stable identity for a row in the process table (process/group or section header).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowId {
    Process(ProcessKey),
    Section(Section),
}

impl RowId {
    pub(crate) fn automation_id(self) -> String {
        match self {
            Self::Process(key) => format!("row-{}-{}", key.pid, key.create_time),
            Self::Section(Section::Background) => "section-background".to_owned(),
            Self::Section(Section::Windows) => "section-windows".to_owned(),
        }
    }
}

/// Identifies a realized UI Automation fragment inside the main window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeId {
    TabList,
    TabItem(Tab),
    SearchBox,
    SettingsButton,
    OverflowButton,
    ModeSwitch,
    ModeItem(Mode),
    ProcessTable,
    TableHeader,
    HeaderItem(Column),
    ProcessRow(RowId),
    ProcessCell(RowId, Column),
    StatusBar,
    ResourceList,
    ResourceItem(usize),
    PerfDetails,
    CpuGraphMode,
    CpuGraphModeItem(bool),
    PerfFigure(usize),
    CompactText(usize),
    CompactList,
    CompactItem(usize),
    DiagTimeline,
    DiagFindings,
    DiagFinding(usize),
    DiagFindingButton(usize, ButtonKind),
    DiagDetails,
    DiagResults,
    DiagResult(usize),
    DiagResultButton(usize, ButtonKind),
    DiagBrowse,
    DiagFind,
    /// The list of a list tab (Startup, Services), its rows and its toolbar buttons.
    ListView,
    ListRow(usize),
    ListButton(usize),
    /// The details pane under the process table, its sub-tabs, General fields and list rows.
    PaneGroup,
    PaneTabs,
    PaneTab(usize),
    PaneField(usize),
    PaneList,
    PaneRow(usize),
    /// The Back button of the Settings page.
    SettingsBack,
    /// The section list of the Settings page and its items.
    SettingsNav,
    SettingsNavItem(SettingsSection),
    /// One row's control on the Settings page (toggle, choice, button or status text).
    SettingsControl(SettingId),
    /// One segment of a choice control.
    SettingsSegment(SettingId, u8),
}

/// Result of hit-testing a client DIP point against [`UiaTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HitResult {
    /// The point landed on the native child `EDIT` search box.
    SearchHwnd,
    /// The point landed on a custom UIA fragment.
    Node(NodeId),
    /// The point landed on the window background.
    Root,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaHeaderItem {
    pub(crate) column: Column,
    pub(crate) col_index: usize,
    pub(crate) name: String,
    /// The plain-language explanation shown as the header tooltip.
    pub(crate) help: Option<String>,
    pub(crate) rect: Rect,
    pub(crate) offscreen: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaCell {
    pub(crate) column: Column,
    pub(crate) text: String,
    pub(crate) rect: Rect,
    pub(crate) offscreen: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaRow {
    pub(crate) id: RowId,
    pub(crate) row_index: usize,
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) expandable: bool,
    pub(crate) open: bool,
    pub(crate) selected: bool,
    pub(crate) cells: Vec<UiaCell>,
}

/// Lightweight summary of every row in the table (including off-viewport rows) for
/// `IGridProvider::RowCount` and `IItemContainerProvider::FindItemByProperty`.
#[derive(Clone, Debug)]
pub(crate) struct UiaRowSummary {
    pub(crate) id: RowId,
    pub(crate) row_index: usize,
    pub(crate) name: String,
    pub(crate) selected: bool,
    pub(crate) expandable: bool,
    pub(crate) open: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaResourceItem {
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) selected: bool,
    pub(crate) offscreen: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaCpuToggleItem {
    pub(crate) per_core: bool,
    pub(crate) name: &'static str,
    pub(crate) rect: Rect,
    pub(crate) selected: bool,
}

/// One row of a list tab.
#[derive(Clone, Debug)]
pub(crate) struct UiaListRow {
    pub(crate) name: String,
    pub(crate) help: String,
    pub(crate) rect: Rect,
    pub(crate) selected: bool,
    pub(crate) offscreen: bool,
}

/// One toolbar button of a list tab.
#[derive(Clone, Debug)]
pub(crate) struct UiaListButton {
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) enabled: bool,
}

/// A sub-tab of the details pane.
#[derive(Clone, Debug)]
pub(crate) struct UiaPaneTab {
    pub(crate) tab: SubTab,
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) selected: bool,
}

/// A text line of the General tab or a row of the Network or Modules list.
#[derive(Clone, Debug)]
pub(crate) struct UiaPaneItem {
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) offscreen: bool,
    pub(crate) selected: bool,
    /// The explanation of the label, shown as the element's help text.
    pub(crate) help: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaPaneList {
    pub(crate) name: String,
    pub(crate) rows: Vec<UiaPaneItem>,
}

/// The open details pane.
#[derive(Clone, Debug)]
pub(crate) struct UiaPane {
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) tabs: Vec<UiaPaneTab>,
    pub(crate) fields: Vec<UiaPaneItem>,
    pub(crate) list: Option<UiaPaneList>,
    pub(crate) list_rect: Rect,
}

/// What the control of a Settings row is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UiaSettingKind {
    Toggle(bool),
    /// The segments, each with its label and whether it is the chosen one.
    Choice(Vec<UiaSegment>),
    Button,
    Status,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiaSegment {
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) selected: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaSettingNav {
    pub(crate) section: SettingsSection,
    pub(crate) name: String,
    pub(crate) rect: Rect,
    pub(crate) selected: bool,
    pub(crate) focused: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UiaSettingRow {
    pub(crate) id: SettingId,
    pub(crate) name: String,
    pub(crate) help: String,
    pub(crate) kind: UiaSettingKind,
    /// The control, clipped to the scrolled viewport.
    pub(crate) rect: Rect,
    pub(crate) enabled: bool,
    pub(crate) focused: bool,
}

/// The Settings page.
#[derive(Clone, Debug, Default)]
pub(crate) struct UiaSettings {
    pub(crate) back: Rect,
    pub(crate) nav: Vec<UiaSettingNav>,
    pub(crate) rows: Vec<UiaSettingRow>,
}

/// Immutable snapshot of the window's accessible UI tree. Built only when UIA is active.
#[derive(Clone, Debug)]
pub(crate) struct UiaTree {
    pub(crate) language: Language,
    pub(crate) dpi: Dpi,
    pub(crate) compact_mode: bool,
    pub(crate) tab: Tab,
    pub(crate) tabs: [(Tab, Rect); Tab::COUNT],
    pub(crate) search_rect: Rect,
    pub(crate) gear_rect: Rect,
    pub(crate) overflow_rect: Rect,
    pub(crate) status_rect: Rect,
    pub(crate) status_text: String,
    // Process view
    pub(crate) mode: Mode,
    pub(crate) mode_segments: [(Mode, Rect); 3],
    pub(crate) table_bounds: Rect,
    pub(crate) table_body: Rect,
    pub(crate) table_header_rect: Rect,
    pub(crate) headers: Vec<UiaHeaderItem>,
    pub(crate) visible_rows: Vec<UiaRow>,
    pub(crate) all_rows: Vec<UiaRowSummary>,
    pub(crate) focused_row: Option<RowId>,
    // Performance view
    pub(crate) sidebar_rect: Rect,
    pub(crate) resources: Vec<UiaResourceItem>,
    pub(crate) selected_resource: Option<usize>,
    pub(crate) perf_detail_rect: Rect,
    pub(crate) perf_detail_title: String,
    pub(crate) cpu_toggle: Option<[UiaCpuToggleItem; 2]>,
    pub(crate) perf_figures: Vec<(String, Rect)>,
    /// The explanation of each figure's label, when it has one; parallel to `perf_figures`.
    pub(crate) perf_figure_help: Vec<Option<String>>,
    // Compact view
    pub(crate) compact_texts: Vec<(String, Rect)>,
    pub(crate) compact_list_rect: Rect,
    pub(crate) compact_items: Vec<(String, Rect)>,
    // Diagnosis view
    pub(crate) diagnosis_badge: usize,
    pub(crate) diag_timeline_rect: Rect,
    pub(crate) diag_cursor_text: String,
    pub(crate) diag_findings_rect: Rect,
    pub(crate) diag_findings: Vec<UiaDiagItem>,
    pub(crate) diag_details_rect: Rect,
    pub(crate) diag_details_text: String,
    pub(crate) diag_results: Vec<UiaDiagItem>,
    pub(crate) diag_browse_rect: Rect,
    pub(crate) diag_find_rect: Rect,
    // List tabs (Startup, Services)
    pub(crate) list_title: String,
    pub(crate) list_rect: Rect,
    pub(crate) list_rows: Vec<UiaListRow>,
    pub(crate) list_buttons: Vec<UiaListButton>,
    // Details pane (Processes tab)
    pub(crate) pane: Option<UiaPane>,
    // Settings page
    pub(crate) settings: UiaSettings,
    /// The controls of the install card above the view (empty when it is not shown).
    pub(crate) banner: Vec<UiaSettingRow>,
}

impl Default for UiaTree {
    fn default() -> Self {
        Self {
            language: Language::default(),
            dpi: Dpi::new(crate::metrics::DEFAULT_DPI),
            compact_mode: false,
            tab: Tab::Processes,
            tabs: Tab::ALL.map(|tab| (tab, Rect::default())),
            search_rect: Rect::default(),
            gear_rect: Rect::default(),
            overflow_rect: Rect::default(),
            status_rect: Rect::default(),
            status_text: String::new(),
            mode: Mode::App,
            mode_segments: [
                (Mode::App, Rect::default()),
                (Mode::Tree, Rect::default()),
                (Mode::List, Rect::default()),
            ],
            table_bounds: Rect::default(),
            table_body: Rect::default(),
            table_header_rect: Rect::default(),
            headers: Vec::new(),
            visible_rows: Vec::new(),
            all_rows: Vec::new(),
            focused_row: None,
            sidebar_rect: Rect::default(),
            resources: Vec::new(),
            selected_resource: None,
            perf_detail_rect: Rect::default(),
            perf_detail_title: String::new(),
            cpu_toggle: None,
            perf_figures: Vec::new(),
            perf_figure_help: Vec::new(),
            compact_texts: Vec::new(),
            compact_list_rect: Rect::default(),
            compact_items: Vec::new(),
            diagnosis_badge: 0,
            diag_timeline_rect: Rect::default(),
            diag_cursor_text: String::new(),
            diag_findings_rect: Rect::default(),
            diag_findings: Vec::new(),
            diag_details_rect: Rect::default(),
            diag_details_text: String::new(),
            diag_results: Vec::new(),
            diag_browse_rect: Rect::default(),
            diag_find_rect: Rect::default(),
            list_title: String::new(),
            list_rect: Rect::default(),
            list_rows: Vec::new(),
            list_buttons: Vec::new(),
            pane: None,
            settings: UiaSettings::default(),
            banner: Vec::new(),
        }
    }
}

/// Property query parsed from a `VARIANT` for `IItemContainerProvider::FindItemByProperty`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PropertyQuery {
    Any,
    Name(String),
    AutomationId(String),
    IsSelected(bool),
    Unsupported,
}

/// Selection delta calculated between two [`UiaTree`] snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SelectionDiff {
    #[default]
    None,
    Single(RowId),
    Invalidated {
        focused: Option<RowId>,
    },
}

/// Minimal set of UIA events to raise after updating from one [`UiaTree`] to the next.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TreeDiff {
    pub(crate) root_structure_changed: bool,
    pub(crate) tab_selected: Option<Tab>,
    pub(crate) mode_selected: Option<Mode>,
    pub(crate) table_structure_changed: bool,
    pub(crate) expanded_changes: Vec<(RowId, bool)>,
    pub(crate) row_selection_changed: SelectionDiff,
    pub(crate) resource_list_structure_changed: bool,
    pub(crate) resource_selected: Option<usize>,
    pub(crate) perf_details_structure_changed: bool,
    pub(crate) cpu_toggle_selected: Option<bool>,
    pub(crate) status_text_changed: Option<(String, String)>,
    pub(crate) diagnosis_structure_changed: bool,
    pub(crate) pane_structure_changed: bool,
    pub(crate) focus_changed: Option<NodeId>,
    /// Switches (of the Settings page or the install card) whose state changed, with the new one.
    pub(crate) toggle_changes: Vec<(SettingId, bool)>,
    /// Segments newly chosen in a choice row of the Settings page.
    pub(crate) segment_selected: Vec<(SettingId, u8)>,
}

impl UiaTree {
    pub(crate) fn root_children(&self) -> Vec<NodeId> {
        let mut children = self.view_root_children();
        // The install card sits between the top bar and the view.
        if let Some(index) = children
            .iter()
            .position(|&node| node == NodeId::OverflowButton)
        {
            children.splice(
                index + 1..index + 1,
                self.banner
                    .iter()
                    .map(|row| NodeId::SettingsControl(row.id)),
            );
        }
        children
    }

    fn view_root_children(&self) -> Vec<NodeId> {
        if self.compact_mode {
            let mut children: Vec<NodeId> = (0..self.compact_texts.len())
                .map(NodeId::CompactText)
                .collect();
            children.push(NodeId::CompactList);
            return children;
        }
        match self.tab {
            Tab::Processes => {
                let mut children = vec![
                    NodeId::TabList,
                    NodeId::SearchBox,
                    NodeId::SettingsButton,
                    NodeId::OverflowButton,
                    NodeId::ModeSwitch,
                    NodeId::ProcessTable,
                ];
                if self.pane.is_some() {
                    children.push(NodeId::PaneGroup);
                }
                children.push(NodeId::StatusBar);
                children
            }
            Tab::Performance => vec![
                NodeId::TabList,
                NodeId::SearchBox,
                NodeId::SettingsButton,
                NodeId::OverflowButton,
                NodeId::ResourceList,
                NodeId::PerfDetails,
                NodeId::StatusBar,
            ],
            Tab::Diagnosis => {
                let mut children = vec![
                    NodeId::TabList,
                    NodeId::SearchBox,
                    NodeId::SettingsButton,
                    NodeId::OverflowButton,
                    NodeId::DiagTimeline,
                    NodeId::DiagFindings,
                    NodeId::DiagDetails,
                ];
                if !self.diag_results.is_empty() {
                    children.push(NodeId::DiagResults);
                }
                children.extend([NodeId::DiagBrowse, NodeId::DiagFind, NodeId::StatusBar]);
                children
            }
            Tab::Startup | Tab::Services => {
                let mut children = vec![
                    NodeId::TabList,
                    NodeId::SearchBox,
                    NodeId::SettingsButton,
                    NodeId::OverflowButton,
                ];
                children.extend((0..self.list_buttons.len()).map(NodeId::ListButton));
                children.extend([NodeId::ListView, NodeId::StatusBar]);
                children
            }
            Tab::Settings => {
                let mut children = vec![
                    NodeId::TabList,
                    NodeId::SearchBox,
                    NodeId::SettingsButton,
                    NodeId::OverflowButton,
                    NodeId::SettingsBack,
                    NodeId::SettingsNav,
                ];
                children.extend(
                    self.settings
                        .rows
                        .iter()
                        .map(|row| NodeId::SettingsControl(row.id)),
                );
                children.push(NodeId::StatusBar);
                children
            }
        }
    }

    pub(crate) fn children(&self, node: NodeId) -> Vec<NodeId> {
        match node {
            NodeId::TabList => Tab::ALL.into_iter().map(NodeId::TabItem).collect(),
            NodeId::ModeSwitch => vec![
                NodeId::ModeItem(Mode::App),
                NodeId::ModeItem(Mode::Tree),
                NodeId::ModeItem(Mode::List),
            ],
            NodeId::ProcessTable => {
                let mut list = Vec::with_capacity(1 + self.visible_rows.len());
                list.push(NodeId::TableHeader);
                list.extend(self.visible_rows.iter().map(|r| NodeId::ProcessRow(r.id)));
                list
            }
            NodeId::TableHeader => self
                .headers
                .iter()
                .map(|h| NodeId::HeaderItem(h.column))
                .collect(),
            NodeId::ProcessRow(row_id) => self
                .visible_row(row_id)
                .map(|row| {
                    row.cells
                        .iter()
                        .map(|c| NodeId::ProcessCell(row_id, c.column))
                        .collect()
                })
                .unwrap_or_default(),
            NodeId::ResourceList => (0..self.resources.len())
                .map(NodeId::ResourceItem)
                .collect(),
            NodeId::PerfDetails => {
                let mut list = Vec::with_capacity(
                    usize::from(self.cpu_toggle.is_some()) + self.perf_figures.len(),
                );
                if self.cpu_toggle.is_some() {
                    list.push(NodeId::CpuGraphMode);
                }
                list.extend((0..self.perf_figures.len()).map(NodeId::PerfFigure));
                list
            }
            NodeId::CpuGraphMode => {
                if self.cpu_toggle.is_some() {
                    vec![
                        NodeId::CpuGraphModeItem(false),
                        NodeId::CpuGraphModeItem(true),
                    ]
                } else {
                    Vec::new()
                }
            }
            NodeId::CompactList => (0..self.compact_items.len())
                .map(NodeId::CompactItem)
                .collect(),
            NodeId::DiagFindings => (0..self.diag_findings.len())
                .map(NodeId::DiagFinding)
                .collect(),
            NodeId::DiagFinding(index) => self
                .diag_findings
                .get(index)
                .map(|item| diag_buttons(item, |kind| NodeId::DiagFindingButton(index, kind)))
                .unwrap_or_default(),
            NodeId::ListView => (0..self.list_rows.len()).map(NodeId::ListRow).collect(),
            NodeId::SettingsNav => self
                .settings
                .nav
                .iter()
                .map(|item| NodeId::SettingsNavItem(item.section))
                .collect(),
            NodeId::SettingsControl(id) => match self.setting_row(id).map(|row| &row.kind) {
                Some(UiaSettingKind::Choice(segments)) => (0..segments.len())
                    .map(|index| NodeId::SettingsSegment(id, index as u8))
                    .collect(),
                _ => Vec::new(),
            },
            NodeId::PaneGroup => self.pane.as_ref().map_or_else(Vec::new, |pane| {
                let mut list = vec![NodeId::PaneTabs];
                list.extend((0..pane.fields.len()).map(NodeId::PaneField));
                if pane.list.is_some() {
                    list.push(NodeId::PaneList);
                }
                list
            }),
            NodeId::PaneTabs => self.pane.as_ref().map_or_else(Vec::new, |pane| {
                (0..pane.tabs.len()).map(NodeId::PaneTab).collect()
            }),
            NodeId::PaneList => self
                .pane
                .as_ref()
                .and_then(|pane| pane.list.as_ref())
                .map_or_else(Vec::new, |list| {
                    (0..list.rows.len()).map(NodeId::PaneRow).collect()
                }),
            NodeId::DiagResults => (0..self.diag_results.len())
                .map(NodeId::DiagResult)
                .collect(),
            NodeId::DiagResult(index) => self
                .diag_results
                .get(index)
                .map(|item| diag_buttons(item, |kind| NodeId::DiagResultButton(index, kind)))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Returns the parent fragment, or `None` when the parent is the window root.
    pub(crate) fn parent(&self, node: NodeId) -> Option<NodeId> {
        match node {
            NodeId::TabList
            | NodeId::SearchBox
            | NodeId::SettingsButton
            | NodeId::OverflowButton
            | NodeId::ModeSwitch
            | NodeId::ProcessTable
            | NodeId::StatusBar
            | NodeId::ResourceList
            | NodeId::PerfDetails
            | NodeId::CompactText(_)
            | NodeId::CompactList
            | NodeId::DiagTimeline
            | NodeId::DiagFindings
            | NodeId::DiagDetails
            | NodeId::DiagResults
            | NodeId::DiagBrowse
            | NodeId::DiagFind
            | NodeId::ListView
            | NodeId::PaneGroup
            | NodeId::ListButton(_)
            | NodeId::SettingsBack
            | NodeId::SettingsNav
            | NodeId::SettingsControl(_) => None,
            NodeId::SettingsNavItem(_) => Some(NodeId::SettingsNav),
            NodeId::SettingsSegment(id, _) => Some(NodeId::SettingsControl(id)),
            NodeId::ListRow(_) => Some(NodeId::ListView),
            NodeId::PaneTabs | NodeId::PaneField(_) | NodeId::PaneList => Some(NodeId::PaneGroup),
            NodeId::PaneTab(_) => Some(NodeId::PaneTabs),
            NodeId::PaneRow(_) => Some(NodeId::PaneList),
            NodeId::TabItem(_) => Some(NodeId::TabList),
            NodeId::ModeItem(_) => Some(NodeId::ModeSwitch),
            NodeId::TableHeader | NodeId::ProcessRow(_) => Some(NodeId::ProcessTable),
            NodeId::HeaderItem(_) => Some(NodeId::TableHeader),
            NodeId::ProcessCell(row_id, _) => Some(NodeId::ProcessRow(row_id)),
            NodeId::ResourceItem(_) => Some(NodeId::ResourceList),
            NodeId::CpuGraphMode | NodeId::PerfFigure(_) => Some(NodeId::PerfDetails),
            NodeId::CpuGraphModeItem(_) => Some(NodeId::CpuGraphMode),
            NodeId::CompactItem(_) => Some(NodeId::CompactList),
            NodeId::DiagFinding(_) => Some(NodeId::DiagFindings),
            NodeId::DiagFindingButton(index, _) => Some(NodeId::DiagFinding(index)),
            NodeId::DiagResult(_) => Some(NodeId::DiagResults),
            NodeId::DiagResultButton(index, _) => Some(NodeId::DiagResult(index)),
        }
    }

    fn pane_row(&self, index: usize) -> Option<&UiaPaneItem> {
        self.pane.as_ref()?.list.as_ref()?.rows.get(index)
    }

    pub(crate) fn first_child(&self, node: NodeId) -> Option<NodeId> {
        self.children(node).into_iter().next()
    }

    pub(crate) fn last_child(&self, node: NodeId) -> Option<NodeId> {
        self.children(node).into_iter().next_back()
    }

    pub(crate) fn next_sibling(&self, node: NodeId) -> Option<NodeId> {
        let siblings = match self.parent(node) {
            Some(parent) => self.children(parent),
            None => self.root_children(),
        };
        let pos = siblings.iter().position(|&item| item == node)?;
        siblings.get(pos + 1).copied()
    }

    pub(crate) fn prev_sibling(&self, node: NodeId) -> Option<NodeId> {
        let siblings = match self.parent(node) {
            Some(parent) => self.children(parent),
            None => self.root_children(),
        };
        let pos = siblings.iter().position(|&item| item == node)?;
        pos.checked_sub(1)
            .and_then(|idx| siblings.get(idx).copied())
    }

    pub(crate) fn visible_row(&self, id: RowId) -> Option<&UiaRow> {
        self.visible_rows.iter().find(|row| row.id == id)
    }

    pub(crate) fn row_summary(&self, id: RowId) -> Option<&UiaRowSummary> {
        self.all_rows.iter().find(|row| row.id == id)
    }

    pub(crate) fn header_by_column(&self, column: Column) -> Option<&UiaHeaderItem> {
        self.headers.iter().find(|h| h.column == column)
    }

    pub(crate) fn cell(&self, row_id: RowId, column: Column) -> Option<&UiaCell> {
        self.visible_row(row_id)?
            .cells
            .iter()
            .find(|c| c.column == column)
    }

    /// Returns the logical custom fragment that should report keyboard focus when the
    /// main window holds Win32 focus.
    pub(crate) fn focused_node(&self) -> Option<NodeId> {
        if self.compact_mode {
            return None;
        }
        // The install card sits above every view but Settings, and its Tab stops come first.
        if let Some(row) = self.banner.iter().find(|row| row.focused) {
            return Some(NodeId::SettingsControl(row.id));
        }
        match self.tab {
            Tab::Processes => {
                if let Some(row_id) = self.focused_row
                    && self.visible_row(row_id).is_some()
                {
                    return Some(NodeId::ProcessRow(row_id));
                }
                Some(NodeId::ProcessTable)
            }
            Tab::Performance => {
                if let Some(idx) = self.selected_resource
                    && idx < self.resources.len()
                {
                    return Some(NodeId::ResourceItem(idx));
                }
                Some(NodeId::ResourceList)
            }
            Tab::Diagnosis => Some(
                self.diag_findings
                    .iter()
                    .position(|item| item.selected)
                    .map_or(NodeId::DiagTimeline, NodeId::DiagFinding),
            ),
            Tab::Startup | Tab::Services => Some(
                self.list_rows
                    .iter()
                    .position(|row| row.selected)
                    .map_or(NodeId::ListView, NodeId::ListRow),
            ),
            Tab::Settings => self
                .settings
                .nav
                .iter()
                .find(|item| item.focused)
                .map(|item| NodeId::SettingsNavItem(item.section))
                .or_else(|| {
                    self.settings
                        .rows
                        .iter()
                        .find(|row| row.focused)
                        .map(|row| NodeId::SettingsControl(row.id))
                }),
        }
    }

    /// The control kind of a Settings row or install-card control, which decides its UIA patterns.
    pub(crate) fn setting_kind(&self, id: SettingId) -> Option<&UiaSettingKind> {
        self.setting_row(id).map(|row| &row.kind)
    }

    /// Whether the Settings control or install-card control `node` is on screen now. UI Automation
    /// actions on a Settings control are refused while another tab is shown.
    pub(crate) fn setting_available(&self, node: NodeId) -> bool {
        if let NodeId::SettingsNavItem(_) = node {
            return !self.compact_mode && self.tab == Tab::Settings;
        }
        let (NodeId::SettingsControl(id) | NodeId::SettingsSegment(id, _)) = node else {
            return true;
        };
        if self.compact_mode {
            return false;
        }
        if id.is_offer() {
            self.banner.iter().any(|row| row.id == id)
        } else {
            self.tab == Tab::Settings && self.settings.rows.iter().any(|row| row.id == id)
        }
    }

    fn setting_row(&self, id: SettingId) -> Option<&UiaSettingRow> {
        self.settings
            .rows
            .iter()
            .chain(&self.banner)
            .find(|row| row.id == id)
    }

    /// The state of a toggle row (`None` for any other kind of row).
    pub(crate) fn toggle_state(&self, id: SettingId) -> Option<bool> {
        match self.setting_row(id)?.kind {
            UiaSettingKind::Toggle(on) => Some(on),
            _ => None,
        }
    }

    fn segment(&self, id: SettingId, index: u8) -> Option<&UiaSegment> {
        match &self.setting_row(id)?.kind {
            UiaSettingKind::Choice(segments) => segments.get(usize::from(index)),
            _ => None,
        }
    }

    pub(crate) fn hit_test(&self, point: Point) -> HitResult {
        if self.compact_mode {
            for (idx, (_, rect)) in self.compact_items.iter().enumerate() {
                if rect.contains(point) {
                    return HitResult::Node(NodeId::CompactItem(idx));
                }
            }
            if self.compact_list_rect.contains(point) {
                return HitResult::Node(NodeId::CompactList);
            }
            for (idx, (_, rect)) in self.compact_texts.iter().enumerate() {
                if rect.contains(point) {
                    return HitResult::Node(NodeId::CompactText(idx));
                }
            }
            return HitResult::Root;
        }

        if self.search_rect.contains(point) {
            return HitResult::SearchHwnd;
        }
        for &(tab, rect) in &self.tabs {
            if rect.contains(point) {
                return HitResult::Node(NodeId::TabItem(tab));
            }
        }
        if self.gear_rect.contains(point) {
            return HitResult::Node(NodeId::SettingsButton);
        }
        if self.overflow_rect.contains(point) {
            return HitResult::Node(NodeId::OverflowButton);
        }
        if self.status_rect.contains(point) {
            return HitResult::Node(NodeId::StatusBar);
        }
        for row in &self.banner {
            if row.rect.contains(point) {
                return HitResult::Node(NodeId::SettingsControl(row.id));
            }
        }

        match self.tab {
            Tab::Processes => {
                for &(mode, rect) in &self.mode_segments {
                    if rect.contains(point) {
                        return HitResult::Node(NodeId::ModeItem(mode));
                    }
                }
                if let Some(pane) = self.pane.as_ref().filter(|pane| pane.rect.contains(point)) {
                    return HitResult::Node(pane.hit(point));
                }
                if self.table_header_rect.contains(point) {
                    for header in &self.headers {
                        if !header.offscreen && header.rect.contains(point) {
                            return HitResult::Node(NodeId::HeaderItem(header.column));
                        }
                    }
                    return HitResult::Node(NodeId::TableHeader);
                }
                if self.table_body.contains(point) {
                    for row in &self.visible_rows {
                        if row.rect.contains(point) {
                            for cell in &row.cells {
                                if !cell.offscreen && cell.rect.contains(point) {
                                    return HitResult::Node(NodeId::ProcessCell(
                                        row.id,
                                        cell.column,
                                    ));
                                }
                            }
                            return HitResult::Node(NodeId::ProcessRow(row.id));
                        }
                    }
                }
                if self.table_bounds.contains(point) {
                    return HitResult::Node(NodeId::ProcessTable);
                }
            }
            Tab::Performance => {
                if self.sidebar_rect.contains(point) {
                    for (idx, item) in self.resources.iter().enumerate() {
                        if !item.offscreen && item.rect.contains(point) {
                            return HitResult::Node(NodeId::ResourceItem(idx));
                        }
                    }
                    return HitResult::Node(NodeId::ResourceList);
                }
                if let Some(toggle) = &self.cpu_toggle {
                    for item in toggle {
                        if item.rect.contains(point) {
                            return HitResult::Node(NodeId::CpuGraphModeItem(item.per_core));
                        }
                    }
                }
                for (idx, (_, rect)) in self.perf_figures.iter().enumerate() {
                    if rect.contains(point) {
                        return HitResult::Node(NodeId::PerfFigure(idx));
                    }
                }
                if self.perf_detail_rect.contains(point) {
                    return HitResult::Node(NodeId::PerfDetails);
                }
            }
            Tab::Diagnosis => {
                if self.diag_browse_rect.contains(point) {
                    return HitResult::Node(NodeId::DiagBrowse);
                }
                if self.diag_find_rect.contains(point) {
                    return HitResult::Node(NodeId::DiagFind);
                }
                if self.diag_timeline_rect.contains(point) {
                    return HitResult::Node(NodeId::DiagTimeline);
                }
                if self.diag_findings_rect.contains(point) {
                    for (index, item) in self.diag_findings.iter().enumerate() {
                        for kind in [ButtonKind::Show, ButtonKind::End] {
                            let rect = match kind {
                                ButtonKind::Show => item.show,
                                ButtonKind::End => item.end,
                            };
                            if rect.is_some_and(|r| r.contains(point)) {
                                return HitResult::Node(NodeId::DiagFindingButton(index, kind));
                            }
                        }
                        if !item.offscreen && item.rect.contains(point) {
                            return HitResult::Node(NodeId::DiagFinding(index));
                        }
                    }
                    return HitResult::Node(NodeId::DiagFindings);
                }
                if self.diag_details_rect.contains(point) {
                    for (index, item) in self.diag_results.iter().enumerate() {
                        for kind in [ButtonKind::Show, ButtonKind::End] {
                            let rect = match kind {
                                ButtonKind::Show => item.show,
                                ButtonKind::End => item.end,
                            };
                            if rect.is_some_and(|r| r.contains(point)) {
                                return HitResult::Node(NodeId::DiagResultButton(index, kind));
                            }
                        }
                        if !item.offscreen && item.rect.contains(point) {
                            return HitResult::Node(NodeId::DiagResult(index));
                        }
                    }
                    return HitResult::Node(if self.diag_results.is_empty() {
                        NodeId::DiagDetails
                    } else {
                        NodeId::DiagResults
                    });
                }
            }
            Tab::Startup | Tab::Services => {
                for (index, button) in self.list_buttons.iter().enumerate() {
                    if button.rect.contains(point) {
                        return HitResult::Node(NodeId::ListButton(index));
                    }
                }
                if self.list_rect.contains(point) {
                    for (index, row) in self.list_rows.iter().enumerate() {
                        if !row.offscreen && row.rect.contains(point) {
                            return HitResult::Node(NodeId::ListRow(index));
                        }
                    }
                    return HitResult::Node(NodeId::ListView);
                }
            }
            Tab::Settings => {
                if self.settings.back.contains(point) {
                    return HitResult::Node(NodeId::SettingsBack);
                }
                for item in &self.settings.nav {
                    if item.rect.contains(point) {
                        return HitResult::Node(NodeId::SettingsNavItem(item.section));
                    }
                }
                for row in &self.settings.rows {
                    if !row.rect.contains(point) {
                        continue;
                    }
                    if let UiaSettingKind::Choice(segments) = &row.kind
                        && let Some(index) = segments.iter().position(|s| s.rect.contains(point))
                    {
                        return HitResult::Node(NodeId::SettingsSegment(row.id, index as u8));
                    }
                    return HitResult::Node(NodeId::SettingsControl(row.id));
                }
            }
        }
        HitResult::Root
    }

    pub(crate) fn control_type(&self, node: NodeId) -> UIA_CONTROLTYPE_ID {
        match node {
            NodeId::TabList | NodeId::ModeSwitch | NodeId::CpuGraphMode => UIA_TabControlTypeId,
            NodeId::TabItem(_) | NodeId::ModeItem(_) | NodeId::CpuGraphModeItem(_) => {
                UIA_TabItemControlTypeId
            }
            NodeId::DiagTimeline | NodeId::DiagDetails => UIA_TextControlTypeId,
            NodeId::DiagFindings | NodeId::DiagResults | NodeId::ListView | NodeId::PaneList => {
                UIA_ListControlTypeId
            }
            NodeId::PaneGroup => UIA_GroupControlTypeId,
            NodeId::PaneTabs => UIA_TabControlTypeId,
            NodeId::PaneTab(_) => UIA_TabItemControlTypeId,
            NodeId::PaneField(_) => UIA_TextControlTypeId,
            NodeId::PaneRow(_) => UIA_ListItemControlTypeId,
            NodeId::DiagFinding(_) | NodeId::DiagResult(_) | NodeId::ListRow(_) => {
                UIA_ListItemControlTypeId
            }
            NodeId::DiagFindingButton(..)
            | NodeId::DiagResultButton(..)
            | NodeId::ListButton(_)
            | NodeId::DiagBrowse
            | NodeId::DiagFind => UIA_ButtonControlTypeId,
            NodeId::SearchBox => windows::Win32::UI::Accessibility::UIA_EditControlTypeId,
            NodeId::SettingsButton | NodeId::OverflowButton => UIA_ButtonControlTypeId,
            NodeId::ProcessTable => UIA_DataGridControlTypeId,
            NodeId::TableHeader => UIA_HeaderControlTypeId,
            NodeId::HeaderItem(_) => UIA_HeaderItemControlTypeId,
            NodeId::ProcessRow(RowId::Process(_)) => UIA_DataItemControlTypeId,
            NodeId::ProcessRow(RowId::Section(_)) => UIA_GroupControlTypeId,
            NodeId::ProcessCell(_, _) | NodeId::PerfFigure(_) | NodeId::CompactText(_) => {
                UIA_TextControlTypeId
            }
            NodeId::StatusBar => UIA_StatusBarControlTypeId,
            NodeId::ResourceList | NodeId::CompactList => UIA_ListControlTypeId,
            NodeId::ResourceItem(_) | NodeId::CompactItem(_) => UIA_ListItemControlTypeId,
            NodeId::PerfDetails => UIA_GroupControlTypeId,
            NodeId::SettingsBack => UIA_ButtonControlTypeId,
            NodeId::SettingsNav => UIA_ListControlTypeId,
            NodeId::SettingsNavItem(_) => UIA_ListItemControlTypeId,
            NodeId::SettingsSegment(..) => UIA_RadioButtonControlTypeId,
            NodeId::SettingsControl(id) => match self.setting_row(id).map(|row| &row.kind) {
                Some(UiaSettingKind::Choice(_)) => UIA_GroupControlTypeId,
                Some(UiaSettingKind::Status) => UIA_TextControlTypeId,
                _ => UIA_ButtonControlTypeId,
            },
        }
    }

    pub(crate) fn name(&self, node: NodeId) -> String {
        let lang = self.language;
        match node {
            NodeId::TabList => lang.get(Key::UiaTabs).to_owned(),
            NodeId::TabItem(Tab::Processes) => lang.get(Key::Processes).to_owned(),
            NodeId::TabItem(Tab::Performance) => lang.get(Key::Performance).to_owned(),
            NodeId::TabItem(Tab::Diagnosis) if self.diagnosis_badge > 0 => {
                format!("{} ({})", lang.get(Key::Diagnosis), self.diagnosis_badge)
            }
            NodeId::TabItem(Tab::Diagnosis) => lang.get(Key::Diagnosis).to_owned(),
            NodeId::TabItem(Tab::Startup) => lang.get(Key::Startup).to_owned(),
            NodeId::TabItem(Tab::Services) => lang.get(Key::Services).to_owned(),
            NodeId::TabItem(Tab::Settings) | NodeId::SettingsButton => {
                lang.get(Key::UiaSettings).to_owned()
            }
            NodeId::ListView => self.list_title.clone(),
            NodeId::PaneGroup => self
                .pane
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            NodeId::PaneTabs => lang.get(Key::UiaPaneTabs).to_owned(),
            NodeId::PaneTab(index) => self
                .pane
                .as_ref()
                .and_then(|pane| pane.tabs.get(index))
                .map(|tab| tab.name.clone())
                .unwrap_or_default(),
            NodeId::PaneField(index) => self
                .pane
                .as_ref()
                .and_then(|pane| pane.fields.get(index))
                .map(|item| item.name.clone())
                .unwrap_or_default(),
            NodeId::PaneList => self
                .pane
                .as_ref()
                .and_then(|pane| pane.list.as_ref())
                .map(|list| list.name.clone())
                .unwrap_or_default(),
            NodeId::PaneRow(index) => self
                .pane_row(index)
                .map(|item| item.name.clone())
                .unwrap_or_default(),
            NodeId::ListRow(index) => self
                .list_rows
                .get(index)
                .map(|row| row.name.clone())
                .unwrap_or_default(),
            NodeId::ListButton(index) => self
                .list_buttons
                .get(index)
                .map(|button| button.name.clone())
                .unwrap_or_default(),
            NodeId::SearchBox => lang.get(Key::Search).to_owned(),
            NodeId::OverflowButton => lang.get(Key::UiaMoreOptions).to_owned(),
            NodeId::ModeSwitch => lang.get(Key::UiaViewMode).to_owned(),
            NodeId::ModeItem(mode) => lang.get(mode.label()).to_owned(),
            NodeId::ProcessTable => lang.get(Key::Processes).to_owned(),
            NodeId::TableHeader => lang.get(Key::UiaColumnHeaders).to_owned(),
            NodeId::HeaderItem(col) => self
                .header_by_column(col)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| lang.get(col.label()).to_owned()),
            NodeId::ProcessRow(row_id) => self
                .visible_row(row_id)
                .map(|r| r.name.clone())
                .or_else(|| self.row_summary(row_id).map(|r| r.name.clone()))
                .unwrap_or_default(),
            NodeId::ProcessCell(row_id, col) => self
                .cell(row_id, col)
                .map(|c| c.text.clone())
                .unwrap_or_default(),
            NodeId::StatusBar => self.status_text.clone(),
            NodeId::ResourceList => lang.get(Key::UiaResources).to_owned(),
            NodeId::ResourceItem(idx) => self
                .resources
                .get(idx)
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            NodeId::PerfDetails => self.perf_detail_title.clone(),
            NodeId::CpuGraphMode => lang.get(Key::UiaGraphView).to_owned(),
            NodeId::CpuGraphModeItem(per_core) => self
                .cpu_toggle
                .as_ref()
                .and_then(|t| t.iter().find(|item| item.per_core == per_core))
                .map(|item| item.name.to_owned())
                .unwrap_or_else(|| {
                    lang.get(if per_core {
                        Key::LogicalProcessors
                    } else {
                        Key::Overall
                    })
                    .to_owned()
                }),
            NodeId::PerfFigure(idx) => self
                .perf_figures
                .get(idx)
                .map(|(text, _)| text.clone())
                .unwrap_or_default(),
            NodeId::CompactText(idx) => self
                .compact_texts
                .get(idx)
                .map(|(text, _)| text.clone())
                .unwrap_or_default(),
            NodeId::CompactList => lang.get(Key::UiaTopProcesses).to_owned(),
            NodeId::CompactItem(idx) => self
                .compact_items
                .get(idx)
                .map(|(text, _)| text.clone())
                .unwrap_or_default(),
            NodeId::DiagTimeline => {
                format!(
                    "{}: {}",
                    lang.get(Key::DiagTimelineCursor),
                    self.diag_cursor_text
                )
            }
            NodeId::DiagFindings => lang.get(Key::DiagFindingsList).to_owned(),
            NodeId::DiagFinding(index) => self
                .diag_findings
                .get(index)
                .map(|item| item.name.clone())
                .unwrap_or_default(),
            NodeId::DiagFindingButton(_, kind) => lang.get(diag_button_key(kind)).to_owned(),
            NodeId::DiagResultButton(index, kind) => {
                let closes_handle = kind == ButtonKind::End
                    && self
                        .diag_results
                        .get(index)
                        .is_some_and(|item| item.close_handle);
                lang.get(if closes_handle {
                    Key::HandlesCloseAction
                } else {
                    diag_button_key(kind)
                })
                .to_owned()
            }
            NodeId::DiagDetails => {
                format!("{}: {}", lang.get(Key::DiagDetails), self.diag_details_text)
            }
            NodeId::DiagResults => self.diag_details_text.clone(),
            NodeId::DiagResult(index) => self
                .diag_results
                .get(index)
                .map(|item| item.name.clone())
                .unwrap_or_default(),
            NodeId::DiagBrowse => lang.get(Key::Browse).to_owned(),
            NodeId::DiagFind => lang.get(Key::WhoFind).to_owned(),
            NodeId::SettingsBack => lang.get(Key::Back).to_owned(),
            NodeId::SettingsNav => lang.get(Key::SettingsTitle).to_owned(),
            NodeId::SettingsNavItem(section) => self
                .settings
                .nav
                .iter()
                .find(|item| item.section == section)
                .map(|item| item.name.clone())
                .unwrap_or_default(),
            NodeId::SettingsControl(id) => self
                .setting_row(id)
                .map(|row| row.name.clone())
                .unwrap_or_default(),
            NodeId::SettingsSegment(id, index) => self
                .segment(id, index)
                .map(|segment| segment.name.clone())
                .unwrap_or_default(),
        }
    }

    /// The longer description of an element, if it has one.
    pub(crate) fn help_text(&self, node: NodeId) -> Option<String> {
        match node {
            NodeId::DiagFinding(index) => self.diag_findings.get(index).map(|i| i.help.clone()),
            NodeId::DiagResult(index) => self.diag_results.get(index).map(|i| i.help.clone()),
            NodeId::ListRow(index) => self.list_rows.get(index).map(|row| row.help.clone()),
            NodeId::SettingsControl(id) => self.setting_row(id).map(|row| row.help.clone()),
            NodeId::HeaderItem(col) => self.header_by_column(col)?.help.clone(),
            NodeId::PerfFigure(index) => self.perf_figure_help.get(index)?.clone(),
            NodeId::PaneField(index) => self.pane.as_ref()?.fields.get(index)?.help.clone(),
            NodeId::DiagTimeline => Some(self.language.get(Key::HelpDiagTimeline).to_owned()),
            NodeId::DiagFind => Some(self.language.get(Key::HelpDiagWhoBar).to_owned()),
            _ => None,
        }
    }

    pub(crate) fn automation_id(&self, node: NodeId) -> String {
        match node {
            NodeId::TabList => "TabList".to_owned(),
            NodeId::TabItem(Tab::Processes) => "TabProcesses".to_owned(),
            NodeId::TabItem(Tab::Performance) => "TabPerformance".to_owned(),
            NodeId::TabItem(Tab::Diagnosis) => "TabDiagnosis".to_owned(),
            NodeId::TabItem(Tab::Startup) => "TabStartup".to_owned(),
            NodeId::TabItem(Tab::Services) => "TabServices".to_owned(),
            NodeId::TabItem(Tab::Settings) => "TabSettings".to_owned(),
            NodeId::SettingsButton => "SettingsButton".to_owned(),
            NodeId::ListView => "ListView".to_owned(),
            NodeId::PaneGroup => "DetailsPane".to_owned(),
            NodeId::PaneTabs => "DetailsTabs".to_owned(),
            NodeId::PaneTab(index) => format!("DetailsTab_{index}"),
            NodeId::PaneField(index) => format!("DetailsField_{index}"),
            NodeId::PaneList => "DetailsList".to_owned(),
            NodeId::PaneRow(index) => format!("DetailsRow_{index}"),
            NodeId::ListRow(index) => format!("ListRow_{index}"),
            NodeId::ListButton(index) => format!("ListButton_{index}"),
            NodeId::SearchBox => "SearchBox".to_owned(),
            NodeId::OverflowButton => "OverflowButton".to_owned(),
            NodeId::ModeSwitch => "ModeSwitch".to_owned(),
            NodeId::ModeItem(mode) => format!("Mode_{}", mode.id()),
            NodeId::ProcessTable => "ProcessTable".to_owned(),
            NodeId::TableHeader => "TableHeader".to_owned(),
            NodeId::HeaderItem(col) => format!("Header_{}", col.id()),
            NodeId::ProcessRow(row_id) => row_id.automation_id(),
            NodeId::ProcessCell(row_id, col) => format!("{}_{}", row_id.automation_id(), col.id()),
            NodeId::StatusBar => "StatusBar".to_owned(),
            NodeId::ResourceList => "ResourceList".to_owned(),
            NodeId::ResourceItem(idx) => format!("Resource_{idx}"),
            NodeId::PerfDetails => "PerformanceDetails".to_owned(),
            NodeId::CpuGraphMode => "CpuGraphMode".to_owned(),
            NodeId::CpuGraphModeItem(false) => "CpuGraphOverall".to_owned(),
            NodeId::CpuGraphModeItem(true) => "CpuGraphLogical".to_owned(),
            NodeId::PerfFigure(idx) => format!("PerfFigure_{idx}"),
            NodeId::CompactText(idx) => format!("CompactSummary_{idx}"),
            NodeId::CompactList => "CompactTopProcesses".to_owned(),
            NodeId::CompactItem(idx) => format!("CompactProcess_{idx}"),
            NodeId::DiagTimeline => "TimelineCursor".to_owned(),
            NodeId::DiagFindings => "FindingsList".to_owned(),
            NodeId::DiagFinding(idx) => format!("Finding_{idx}"),
            NodeId::DiagFindingButton(idx, kind) => {
                format!("Finding_{idx}_{}", diag_button_id(kind))
            }
            NodeId::DiagDetails => "CursorDetails".to_owned(),
            NodeId::DiagResults => "WhoResults".to_owned(),
            NodeId::DiagResult(idx) => format!("WhoResult_{idx}"),
            NodeId::DiagResultButton(idx, kind) => {
                format!("WhoResult_{idx}_{}", diag_button_id(kind))
            }
            NodeId::DiagBrowse => "WhoBrowse".to_owned(),
            NodeId::DiagFind => "WhoFindPort".to_owned(),
            NodeId::SettingsBack => "SettingsBack".to_owned(),
            NodeId::SettingsNav => "SettingsNav".to_owned(),
            NodeId::SettingsNavItem(section) => format!("SettingsNav_{section:?}"),
            NodeId::SettingsControl(id) => format!("Setting_{id:?}"),
            NodeId::SettingsSegment(id, index) => format!("Setting_{id:?}_{index}"),
        }
    }

    pub(crate) fn dip_rect(&self, node: NodeId) -> Rect {
        match node {
            NodeId::TabList => self
                .tabs
                .iter()
                .map(|&(_, rect)| rect)
                .reduce(union_rect)
                .map(|r| r.expand(crate::metrics::LENS_PAD))
                .unwrap_or_default(),
            NodeId::ListView => self.list_rect,
            NodeId::PaneGroup => self.pane.as_ref().map_or(Rect::default(), |pane| pane.rect),
            NodeId::PaneTabs => self.pane.as_ref().map_or(Rect::default(), |pane| {
                pane.tabs
                    .iter()
                    .map(|tab| tab.rect)
                    .reduce(union_rect)
                    .unwrap_or_default()
            }),
            NodeId::PaneTab(index) => self
                .pane
                .as_ref()
                .and_then(|pane| pane.tabs.get(index))
                .map_or(Rect::default(), |tab| tab.rect),
            NodeId::PaneField(index) => self
                .pane
                .as_ref()
                .and_then(|pane| pane.fields.get(index))
                .map_or(Rect::default(), |item| item.rect),
            NodeId::PaneList => self
                .pane
                .as_ref()
                .map_or(Rect::default(), |pane| pane.list_rect),
            NodeId::PaneRow(index) => self
                .pane_row(index)
                .map_or(Rect::default(), |item| item.rect),
            NodeId::ListRow(index) => self
                .list_rows
                .get(index)
                .map_or(Rect::default(), |row| clip_rect(row.rect, self.list_rect)),
            NodeId::ListButton(index) => self
                .list_buttons
                .get(index)
                .map_or(Rect::default(), |button| button.rect),
            NodeId::TabItem(tab) => self
                .tabs
                .iter()
                .find(|&&(t, _)| t == tab)
                .map_or(Rect::default(), |&(_, rect)| rect),
            NodeId::SearchBox => self.search_rect,
            NodeId::SettingsButton => self.gear_rect,
            NodeId::OverflowButton => self.overflow_rect,
            NodeId::ModeSwitch => union_rect(
                union_rect(self.mode_segments[0].1, self.mode_segments[1].1),
                self.mode_segments[2].1,
            )
            .expand(crate::metrics::SEGMENT_PAD),
            NodeId::ModeItem(mode) => self
                .mode_segments
                .iter()
                .find(|&&(m, _)| m == mode)
                .map_or(Rect::default(), |&(_, rect)| rect),
            NodeId::ProcessTable => self.table_bounds,
            NodeId::TableHeader => self.table_header_rect,
            NodeId::HeaderItem(col) => self
                .header_by_column(col)
                .map_or(Rect::default(), |h| h.rect),
            NodeId::ProcessRow(row_id) => {
                self.visible_row(row_id).map_or(Rect::default(), |r| r.rect)
            }
            NodeId::ProcessCell(row_id, col) => {
                self.cell(row_id, col).map_or(Rect::default(), |c| c.rect)
            }
            NodeId::StatusBar => self.status_rect,
            NodeId::ResourceList => self.sidebar_rect,
            NodeId::ResourceItem(idx) => self
                .resources
                .get(idx)
                .map_or(Rect::default(), |r| clip_rect(r.rect, self.sidebar_rect)),
            NodeId::PerfDetails => self.perf_detail_rect,
            NodeId::CpuGraphMode => self
                .cpu_toggle
                .as_ref()
                .map_or(Rect::default(), |t| union_rect(t[0].rect, t[1].rect)),
            NodeId::CpuGraphModeItem(per_core) => self
                .cpu_toggle
                .as_ref()
                .and_then(|t| t.iter().find(|item| item.per_core == per_core))
                .map_or(Rect::default(), |item| item.rect),
            NodeId::PerfFigure(idx) => self
                .perf_figures
                .get(idx)
                .map_or(Rect::default(), |&(_, rect)| rect),
            NodeId::CompactText(idx) => self
                .compact_texts
                .get(idx)
                .map_or(Rect::default(), |&(_, rect)| rect),
            NodeId::CompactList => self.compact_list_rect,
            NodeId::CompactItem(idx) => self
                .compact_items
                .get(idx)
                .map_or(Rect::default(), |&(_, rect)| rect),
            NodeId::DiagTimeline => self.diag_timeline_rect,
            NodeId::DiagFindings => self.diag_findings_rect,
            NodeId::DiagFinding(idx) => self
                .diag_findings
                .get(idx)
                .map_or(Rect::default(), |item| item.rect),
            NodeId::DiagFindingButton(idx, kind) => self
                .diag_findings
                .get(idx)
                .and_then(|item| diag_button_rect(item, kind))
                .unwrap_or_default(),
            NodeId::DiagDetails | NodeId::DiagResults => self.diag_details_rect,
            NodeId::DiagResult(idx) => self
                .diag_results
                .get(idx)
                .map_or(Rect::default(), |item| item.rect),
            NodeId::DiagResultButton(idx, kind) => self
                .diag_results
                .get(idx)
                .and_then(|item| diag_button_rect(item, kind))
                .unwrap_or_default(),
            NodeId::DiagBrowse => self.diag_browse_rect,
            NodeId::DiagFind => self.diag_find_rect,
            NodeId::SettingsBack => self.settings.back,
            NodeId::SettingsNav => self
                .settings
                .nav
                .iter()
                .map(|item| item.rect)
                .reduce(union_rect)
                .unwrap_or_default(),
            NodeId::SettingsNavItem(section) => self
                .settings
                .nav
                .iter()
                .find(|item| item.section == section)
                .map_or(Rect::default(), |item| item.rect),
            NodeId::SettingsControl(id) => {
                self.setting_row(id).map_or(Rect::default(), |row| row.rect)
            }
            NodeId::SettingsSegment(id, index) => self
                .segment(id, index)
                .map_or(Rect::default(), |segment| segment.rect),
        }
    }

    pub(crate) fn is_offscreen(&self, node: NodeId) -> bool {
        match node {
            NodeId::HeaderItem(col) => self.header_by_column(col).is_none_or(|h| h.offscreen),
            NodeId::ProcessRow(row_id) => self.visible_row(row_id).is_none(),
            NodeId::ProcessCell(row_id, col) => self.cell(row_id, col).is_none_or(|c| c.offscreen),
            NodeId::ResourceItem(idx) => self.resources.get(idx).is_none_or(|r| r.offscreen),
            NodeId::DiagFinding(idx) => self.diag_findings.get(idx).is_none_or(|i| i.offscreen),
            NodeId::DiagResult(idx) => self.diag_results.get(idx).is_none_or(|i| i.offscreen),
            NodeId::ListRow(index) => self.list_rows.get(index).is_none_or(|row| row.offscreen),
            NodeId::PaneField(index) => self
                .pane
                .as_ref()
                .and_then(|pane| pane.fields.get(index))
                .is_none_or(|item| item.offscreen),
            NodeId::PaneRow(index) => self.pane_row(index).is_none_or(|item| item.offscreen),
            _ => {
                let rect = self.dip_rect(node);
                rect.width() <= 0.0 || rect.height() <= 0.0
            }
        }
    }

    /// Whether the control accepts input (a list tab's buttons can be unavailable).
    pub(crate) fn is_enabled(&self, node: NodeId) -> bool {
        match node {
            NodeId::ListButton(index) => self
                .list_buttons
                .get(index)
                .is_none_or(|button| button.enabled),
            NodeId::SettingsControl(id) | NodeId::SettingsSegment(id, _) => {
                self.setting_row(id).is_none_or(|row| row.enabled)
            }
            _ => true,
        }
    }

    pub(crate) fn is_keyboard_focusable(&self, node: NodeId) -> bool {
        if let NodeId::SettingsControl(id) = node {
            return self
                .setting_row(id)
                .is_some_and(|row| row.enabled && row.kind != UiaSettingKind::Status);
        }
        matches!(
            node,
            NodeId::TabItem(_)
                | NodeId::OverflowButton
                | NodeId::ModeItem(_)
                | NodeId::ProcessTable
                | NodeId::ProcessRow(RowId::Process(_))
                | NodeId::ResourceList
                | NodeId::ResourceItem(_)
                | NodeId::CpuGraphModeItem(_)
                | NodeId::DiagTimeline
                | NodeId::DiagFinding(_)
                | NodeId::DiagFindingButton(..)
                | NodeId::DiagResultButton(..)
                | NodeId::DiagBrowse
                | NodeId::DiagFind
                | NodeId::ListView
                | NodeId::ListRow(_)
                | NodeId::ListButton(_)
                | NodeId::PaneTab(_)
                | NodeId::SettingsNavItem(_)
        )
    }

    pub(crate) fn is_selected(&self, node: NodeId) -> bool {
        match node {
            NodeId::TabItem(tab) => self.tab == tab,
            NodeId::ModeItem(mode) => self.mode == mode,
            NodeId::SettingsNavItem(section) => self
                .settings
                .nav
                .iter()
                .any(|item| item.section == section && item.selected),
            NodeId::SettingsSegment(id, index) => self
                .segment(id, index)
                .is_some_and(|segment| segment.selected),
            NodeId::ProcessRow(row_id) => self
                .visible_row(row_id)
                .map(|r| r.selected)
                .or_else(|| self.row_summary(row_id).map(|r| r.selected))
                .unwrap_or(false),
            NodeId::ResourceItem(idx) => self.resources.get(idx).is_some_and(|r| r.selected),
            NodeId::DiagFinding(idx) => self.diag_findings.get(idx).is_some_and(|i| i.selected),
            NodeId::ListRow(index) => self.list_rows.get(index).is_some_and(|row| row.selected),
            NodeId::PaneTab(index) => self
                .pane
                .as_ref()
                .and_then(|pane| pane.tabs.get(index))
                .is_some_and(|tab| tab.selected),
            NodeId::PaneRow(index) => self.pane_row(index).is_some_and(|item| item.selected),
            NodeId::CpuGraphModeItem(per_core) => self
                .cpu_toggle
                .as_ref()
                .and_then(|t| t.iter().find(|item| item.per_core == per_core))
                .is_some_and(|item| item.selected),
            _ => false,
        }
    }

    pub(crate) fn expand_collapse_state(&self, row_id: RowId) -> ExpandCollapseState {
        let Some(row) = self.visible_row(row_id) else {
            return self
                .row_summary(row_id)
                .map_or(ExpandCollapseState_LeafNode, |r| {
                    if !r.expandable {
                        ExpandCollapseState_LeafNode
                    } else if r.open {
                        ExpandCollapseState_Expanded
                    } else {
                        ExpandCollapseState_Collapsed
                    }
                });
        };
        if !row.expandable {
            ExpandCollapseState_LeafNode
        } else if row.open {
            ExpandCollapseState_Expanded
        } else {
            ExpandCollapseState_Collapsed
        }
    }

    /// Searches `all_rows` starting after `start_after` (if any) for the first row matching
    /// `query`. Returns `(row_id, is_currently_visible)`.
    pub(crate) fn find_row_by_property(
        &self,
        start_after: Option<RowId>,
        property_id: UIA_PROPERTY_ID,
        query: &PropertyQuery,
    ) -> Option<(RowId, bool)> {
        let start_index = match start_after {
            Some(id) => self.all_rows.iter().position(|r| r.id == id)? + 1,
            None => 0,
        };
        let found = self.all_rows.get(start_index..)?.iter().find(|row| {
            if property_id.0 == 0 {
                return true;
            }
            match (property_id, query) {
                (UIA_NamePropertyId, PropertyQuery::Name(needle)) => {
                    row.name.eq_ignore_ascii_case(needle)
                        || row.name.to_lowercase() == needle.to_lowercase()
                }
                (UIA_AutomationIdPropertyId, PropertyQuery::AutomationId(needle)) => {
                    row.id.automation_id() == *needle
                }
                (UIA_SelectionItemIsSelectedPropertyId, PropertyQuery::IsSelected(want)) => {
                    row.selected == *want
                }
                _ => false,
            }
        })?;
        let visible = self.visible_row(found.id).is_some();
        Some((found.id, visible))
    }
}

fn diag_button_key(kind: ButtonKind) -> Key {
    match kind {
        ButtonKind::Show => Key::DiagShow,
        ButtonKind::End => Key::DiagEndTask,
    }
}

fn diag_button_id(kind: ButtonKind) -> &'static str {
    match kind {
        ButtonKind::Show => "Show",
        ButtonKind::End => "End",
    }
}

fn diag_button_rect(item: &UiaDiagItem, kind: ButtonKind) -> Option<Rect> {
    match kind {
        ButtonKind::Show => item.show,
        ButtonKind::End => item.end,
    }
}

/// The buttons an item has, as child nodes.
fn diag_buttons(item: &UiaDiagItem, node: impl Fn(ButtonKind) -> NodeId) -> Vec<NodeId> {
    [ButtonKind::Show, ButtonKind::End]
        .into_iter()
        .filter(|&kind| diag_button_rect(item, kind).is_some())
        .map(node)
        .collect()
}

/// Computes a deterministic, collision-free UIA runtime ID array (starting with `UiaAppendRuntimeId`)
/// for any realized fragment node.
pub(crate) fn runtime_id(node: NodeId) -> Vec<i32> {
    let prefix = UiaAppendRuntimeId as i32;
    match node {
        NodeId::TabList => vec![prefix, 1],
        NodeId::TabItem(Tab::Processes) => vec![prefix, 2, 0],
        NodeId::TabItem(Tab::Performance) => vec![prefix, 2, 1],
        NodeId::TabItem(Tab::Diagnosis) => vec![prefix, 2, 2],
        NodeId::TabItem(Tab::Startup) => vec![prefix, 2, 3],
        NodeId::TabItem(Tab::Services) => vec![prefix, 2, 4],
        NodeId::TabItem(Tab::Settings) => vec![prefix, 2, 5],
        NodeId::SettingsButton => vec![prefix, 43],
        NodeId::SettingsBack => vec![prefix, 44],
        NodeId::SettingsNav => vec![prefix, 45],
        NodeId::SettingsNavItem(section) => vec![prefix, 46, section as i32],
        NodeId::SettingsControl(id) => vec![prefix, 47, id as i32],
        NodeId::SettingsSegment(id, index) => vec![prefix, 48, id as i32, i32::from(index)],
        NodeId::ListView => vec![prefix, 34],
        NodeId::ListRow(idx) => vec![prefix, 35, idx as i32],
        NodeId::ListButton(idx) => vec![prefix, 36, idx as i32],
        NodeId::PaneGroup => vec![prefix, 37],
        NodeId::PaneTabs => vec![prefix, 38],
        NodeId::PaneTab(idx) => vec![prefix, 39, idx as i32],
        NodeId::PaneField(idx) => vec![prefix, 40, idx as i32],
        NodeId::PaneList => vec![prefix, 41],
        NodeId::PaneRow(idx) => vec![prefix, 42, idx as i32],
        NodeId::SearchBox => vec![prefix, 23],
        NodeId::OverflowButton => vec![prefix, 3],
        NodeId::ModeSwitch => vec![prefix, 4],
        NodeId::ModeItem(Mode::App) => vec![prefix, 5, 0],
        NodeId::ModeItem(Mode::Tree) => vec![prefix, 5, 1],
        NodeId::ModeItem(Mode::List) => vec![prefix, 5, 2],
        NodeId::ProcessTable => vec![prefix, 6],
        NodeId::TableHeader => vec![prefix, 7],
        NodeId::HeaderItem(col) => vec![prefix, 8, column_code(col)],
        NodeId::ProcessRow(row_id) => row_runtime_id(row_id),
        NodeId::ProcessCell(RowId::Process(key), col) => vec![
            prefix,
            11,
            key.pid as i32,
            (key.create_time & 0xFFFF_FFFF) as i32,
            (key.create_time >> 32) as i32,
            column_code(col),
        ],
        NodeId::ProcessCell(RowId::Section(section), col) => {
            vec![prefix, 12, section_code(section), column_code(col)]
        }
        NodeId::StatusBar => vec![prefix, 13],
        NodeId::ResourceList => vec![prefix, 14],
        NodeId::ResourceItem(idx) => vec![prefix, 15, idx as i32],
        NodeId::PerfDetails => vec![prefix, 16],
        NodeId::CpuGraphMode => vec![prefix, 17],
        NodeId::CpuGraphModeItem(per_core) => vec![prefix, 18, i32::from(per_core)],
        NodeId::PerfFigure(idx) => vec![prefix, 19, idx as i32],
        NodeId::CompactText(idx) => vec![prefix, 20, idx as i32],
        NodeId::CompactList => vec![prefix, 21],
        NodeId::CompactItem(idx) => vec![prefix, 22, idx as i32],
        NodeId::DiagTimeline => vec![prefix, 24],
        NodeId::DiagFindings => vec![prefix, 25],
        NodeId::DiagFinding(idx) => vec![prefix, 26, idx as i32],
        NodeId::DiagFindingButton(idx, kind) => vec![prefix, 27, idx as i32, kind as i32],
        NodeId::DiagDetails => vec![prefix, 28],
        NodeId::DiagResults => vec![prefix, 29],
        NodeId::DiagResult(idx) => vec![prefix, 30, idx as i32],
        NodeId::DiagResultButton(idx, kind) => vec![prefix, 31, idx as i32, kind as i32],
        NodeId::DiagBrowse => vec![prefix, 32],
        NodeId::DiagFind => vec![prefix, 33],
    }
}

/// Runtime ID for a process/section row (shared between realized and virtualized row providers).
pub(crate) fn row_runtime_id(row_id: RowId) -> Vec<i32> {
    let prefix = UiaAppendRuntimeId as i32;
    match row_id {
        RowId::Process(key) => vec![
            prefix,
            9,
            key.pid as i32,
            (key.create_time & 0xFFFF_FFFF) as i32,
            (key.create_time >> 32) as i32,
        ],
        RowId::Section(section) => vec![prefix, 10, section_code(section)],
    }
}

fn section_code(section: Section) -> i32 {
    match section {
        Section::Background => 0,
        Section::Windows => 1,
    }
}

fn column_code(column: Column) -> i32 {
    Column::ALL.iter().position(|&c| c == column).unwrap_or(0) as i32
}

/// Converts a client-relative DIP rectangle to a screen-coordinate [`UiaRect`] honoring DPI.
pub(crate) fn dip_rect_to_screen_uia(rect: Rect, dpi: Dpi, client_origin: (i32, i32)) -> UiaRect {
    let left = client_origin.0 + dpi.pixels(rect.left);
    let top = client_origin.1 + dpi.pixels(rect.top);
    let right = client_origin.0 + dpi.pixels(rect.right);
    let bottom = client_origin.1 + dpi.pixels(rect.bottom);
    UiaRect {
        left: f64::from(left),
        top: f64::from(top),
        width: f64::from((right - left).max(0)),
        height: f64::from((bottom - top).max(0)),
    }
}

/// Clips `a` to the bounds of `b`, returning a zero-area rect if disjoint.
pub(crate) fn clip_rect(a: Rect, b: Rect) -> Rect {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right).max(left);
    let bottom = a.bottom.min(b.bottom).max(top);
    Rect::new(left, top, right, bottom)
}

/// Returns the smallest rectangle enclosing both `a` and `b`.
pub(crate) fn union_rect(a: Rect, b: Rect) -> Rect {
    if a.width() <= 0.0 && a.height() <= 0.0 {
        return b;
    }
    if b.width() <= 0.0 && b.height() <= 0.0 {
        return a;
    }
    Rect::new(
        a.left.min(b.left),
        a.top.min(b.top),
        a.right.max(b.right),
        a.bottom.max(b.bottom),
    )
}

/// Computes the minimal UIA events to emit when transitioning from `old` to `new`.
pub(crate) fn diff_trees(old: &UiaTree, new: &UiaTree, main_window_focused: bool) -> TreeDiff {
    let mut diff = TreeDiff::default();

    if old.compact_mode != new.compact_mode
        || old.tab != new.tab
        || old.banner.len() != new.banner.len()
    {
        diff.root_structure_changed = true;
    }
    if !new.compact_mode && old.tab != new.tab {
        diff.tab_selected = Some(new.tab);
    }
    if !new.compact_mode
        && old.status_text != new.status_text
        && (!old.status_text.is_empty() || !new.status_text.is_empty())
    {
        diff.status_text_changed = Some((old.status_text.clone(), new.status_text.clone()));
    }

    if !new.compact_mode && new.tab == Tab::Processes {
        if old.tab == Tab::Processes && old.mode != new.mode {
            diff.mode_selected = Some(new.mode);
        }
        let visible_rows_changed = old.tab != Tab::Processes
            || old.visible_rows.len() != new.visible_rows.len()
            || old
                .visible_rows
                .iter()
                .zip(&new.visible_rows)
                .any(|(a, b)| a.id != b.id);
        let columns_changed = old.headers.len() != new.headers.len()
            || old
                .headers
                .iter()
                .zip(&new.headers)
                .any(|(a, b)| a.column != b.column);
        if visible_rows_changed || columns_changed {
            diff.table_structure_changed = true;
        }

        // Expand/collapse state flips on rows that remained visible.
        for new_row in &new.visible_rows {
            if new_row.expandable
                && let Some(old_row) = old.visible_row(new_row.id)
                && old_row.expandable
                && old_row.open != new_row.open
            {
                diff.expanded_changes.push((new_row.id, new_row.open));
            }
        }

        // Row selection changes.
        let old_selected: Vec<RowId> = old
            .all_rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.id)
            .collect();
        let new_selected: Vec<RowId> = new
            .all_rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.id)
            .collect();
        if old_selected != new_selected {
            if new_selected.len() == 1 && new.visible_row(new_selected[0]).is_some() {
                diff.row_selection_changed = SelectionDiff::Single(new_selected[0]);
            } else {
                let focused = new
                    .focused_row
                    .filter(|&id| new.visible_row(id).is_some_and(|r| r.selected));
                diff.row_selection_changed = SelectionDiff::Invalidated { focused };
            }
        }
    }

    if !new.compact_mode && new.tab == Tab::Performance {
        let resources_changed = old.resources.len() != new.resources.len();
        if resources_changed {
            diff.resource_list_structure_changed = true;
        }
        if old.tab == Tab::Performance && old.selected_resource != new.selected_resource {
            diff.resource_selected = new.selected_resource;
            diff.perf_details_structure_changed = true;
        } else if old.perf_figures.len() != new.perf_figures.len()
            || old.cpu_toggle.is_some() != new.cpu_toggle.is_some()
        {
            diff.perf_details_structure_changed = true;
        }
        if let (Some(old_toggle), Some(new_toggle)) = (&old.cpu_toggle, &new.cpu_toggle)
            && old_toggle[1].selected != new_toggle[1].selected
        {
            diff.cpu_toggle_selected = Some(new_toggle[1].selected);
        }
    }

    if !new.compact_mode
        && new.tab == Tab::Diagnosis
        && (old.tab != Tab::Diagnosis
            || old.diag_findings.len() != new.diag_findings.len()
            || old.diag_results.len() != new.diag_results.len())
    {
        diff.diagnosis_structure_changed = true;
    }

    if !new.compact_mode
        && matches!(new.tab, Tab::Startup | Tab::Services)
        && (old.tab != new.tab || old.list_rows.len() != new.list_rows.len())
    {
        diff.diagnosis_structure_changed = true;
    }

    if !new.compact_mode && new.tab == Tab::Processes && pane_shape(old) != pane_shape(new) {
        diff.pane_structure_changed = true;
    }

    let old_rows: std::collections::HashMap<SettingId, &UiaSettingRow> = old
        .settings
        .rows
        .iter()
        .chain(&old.banner)
        .map(|row| (row.id, row))
        .collect();
    for new_row in new.settings.rows.iter().chain(&new.banner) {
        let Some(old_row) = old_rows.get(&new_row.id) else {
            continue;
        };
        match (&old_row.kind, &new_row.kind) {
            (UiaSettingKind::Toggle(was), UiaSettingKind::Toggle(now)) if was != now => {
                diff.toggle_changes.push((new_row.id, *now));
            }
            (UiaSettingKind::Choice(was), UiaSettingKind::Choice(now)) => {
                let chosen = |segments: &[UiaSegment]| segments.iter().position(|s| s.selected);
                if let Some(index) = chosen(now)
                    && chosen(was) != Some(index)
                    && was.len() == now.len()
                {
                    diff.segment_selected.push((new_row.id, index as u8));
                }
            }
            _ => {}
        }
    }

    if main_window_focused {
        let old_focus = old.focused_node();
        let new_focus = new.focused_node();
        if old_focus != new_focus {
            diff.focus_changed = new_focus;
        }
    }

    diff
}

/// What decides whether the children of the details pane changed: whether it is open, which
/// sub-tab shows, and how many fields and rows it lists.
fn pane_shape(tree: &UiaTree) -> Option<(usize, usize, usize)> {
    let pane = tree.pane.as_ref()?;
    let selected = pane.tabs.iter().position(|tab| tab.selected).unwrap_or(0);
    Some((
        selected,
        pane.fields.len(),
        pane.list.as_ref().map_or(0, |list| list.rows.len()),
    ))
}

impl UiaPane {
    /// The deepest node of the pane at this point.
    fn hit(&self, point: Point) -> NodeId {
        if let Some(index) = self.tabs.iter().position(|tab| tab.rect.contains(point)) {
            return NodeId::PaneTab(index);
        }
        if let Some(index) = self
            .fields
            .iter()
            .position(|item| !item.offscreen && item.rect.contains(point))
        {
            return NodeId::PaneField(index);
        }
        if let Some(list) = &self.list
            && self.list_rect.contains(point)
        {
            return list
                .rows
                .iter()
                .position(|row| !row.offscreen && row.rect.contains(point))
                .map_or(NodeId::PaneList, NodeId::PaneRow);
        }
        NodeId::PaneGroup
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn sample_key(pid: u32) -> ProcessKey {
        ProcessKey {
            pid,
            create_time: 100 + u64::from(pid),
        }
    }

    fn sample_tree() -> UiaTree {
        let k1 = sample_key(10);
        let k2 = sample_key(20);
        let k3 = sample_key(30);
        UiaTree {
            language: Language::English,
            dpi: Dpi::new(144),
            compact_mode: false,
            tab: Tab::Processes,
            tabs: [
                (Tab::Processes, Rect::new(12.0, 0.0, 100.0, 44.0)),
                (Tab::Performance, Rect::new(100.0, 0.0, 210.0, 44.0)),
                (Tab::Diagnosis, Rect::new(210.0, 0.0, 320.0, 44.0)),
                (Tab::Startup, Rect::new(320.0, 0.0, 400.0, 44.0)),
                (Tab::Services, Rect::new(400.0, 0.0, 480.0, 44.0)),
            ],
            search_rect: Rect::new(760.0, 8.0, 1040.0, 36.0),
            overflow_rect: Rect::new(1052.0, 8.0, 1080.0, 36.0),
            status_rect: Rect::new(0.0, 696.0, 1100.0, 720.0),
            status_text: "3 processes · CPU 12%".to_owned(),
            mode: Mode::App,
            mode_segments: [
                (Mode::App, Rect::new(12.0, 52.0, 76.0, 78.0)),
                (Mode::Tree, Rect::new(76.0, 52.0, 140.0, 78.0)),
                (Mode::List, Rect::new(140.0, 52.0, 204.0, 78.0)),
            ],
            table_bounds: Rect::new(0.0, 86.0, 1100.0, 696.0),
            table_body: Rect::new(0.0, 114.0, 1100.0, 696.0),
            table_header_rect: Rect::new(0.0, 86.0, 1100.0, 114.0),
            headers: vec![
                UiaHeaderItem {
                    column: Column::Name,
                    col_index: 0,
                    name: "Name".to_owned(),
                    help: None,
                    rect: Rect::new(0.0, 86.0, 300.0, 114.0),
                    offscreen: false,
                },
                UiaHeaderItem {
                    column: Column::Cpu,
                    col_index: 1,
                    name: "CPU 12%".to_owned(),
                    help: None,
                    rect: Rect::new(300.0, 86.0, 400.0, 114.0),
                    offscreen: false,
                },
            ],
            visible_rows: vec![
                UiaRow {
                    id: RowId::Process(k1),
                    row_index: 0,
                    name: "Chrome (2)".to_owned(),
                    rect: Rect::new(0.0, 114.0, 1100.0, 138.0),
                    expandable: true,
                    open: false,
                    selected: true,
                    cells: vec![
                        UiaCell {
                            column: Column::Name,
                            text: "Chrome (2)".to_owned(),
                            rect: Rect::new(0.0, 114.0, 300.0, 138.0),
                            offscreen: false,
                        },
                        UiaCell {
                            column: Column::Cpu,
                            text: "5.2%".to_owned(),
                            rect: Rect::new(300.0, 114.0, 400.0, 138.0),
                            offscreen: false,
                        },
                    ],
                },
                UiaRow {
                    id: RowId::Process(k2),
                    row_index: 1,
                    name: "explorer.exe".to_owned(),
                    rect: Rect::new(0.0, 138.0, 1100.0, 162.0),
                    expandable: false,
                    open: false,
                    selected: false,
                    cells: vec![
                        UiaCell {
                            column: Column::Name,
                            text: "explorer.exe".to_owned(),
                            rect: Rect::new(0.0, 138.0, 300.0, 162.0),
                            offscreen: false,
                        },
                        UiaCell {
                            column: Column::Cpu,
                            text: "0.4%".to_owned(),
                            rect: Rect::new(300.0, 138.0, 400.0, 162.0),
                            offscreen: false,
                        },
                    ],
                },
            ],
            all_rows: vec![
                UiaRowSummary {
                    id: RowId::Process(k1),
                    row_index: 0,
                    name: "Chrome (2)".to_owned(),
                    selected: true,
                    expandable: true,
                    open: false,
                },
                UiaRowSummary {
                    id: RowId::Process(k2),
                    row_index: 1,
                    name: "explorer.exe".to_owned(),
                    selected: false,
                    expandable: false,
                    open: false,
                },
                UiaRowSummary {
                    id: RowId::Process(k3),
                    row_index: 2,
                    name: "notepad.exe".to_owned(),
                    selected: false,
                    expandable: false,
                    open: false,
                },
            ],
            focused_row: Some(RowId::Process(k1)),
            ..UiaTree::default()
        }
    }

    #[test]
    fn dip_to_screen_uia_honors_dpi_and_negative_monitor_origin() {
        let dpi = Dpi::new(144); // 150%
        let rect = Rect::new(10.0, 20.0, 110.0, 44.0);
        let uia = dip_rect_to_screen_uia(rect, dpi, (-1920, 100));
        assert_eq!(uia.left, -1905.0);
        assert_eq!(uia.top, 130.0);
        assert_eq!(uia.width, 150.0);
        assert_eq!(uia.height, 36.0);
    }

    #[test]
    fn tree_navigation_covers_tabs_modes_table_and_status() {
        let tree = sample_tree();
        let top = tree.root_children();
        assert_eq!(
            top,
            vec![
                NodeId::TabList,
                NodeId::SearchBox,
                NodeId::SettingsButton,
                NodeId::OverflowButton,
                NodeId::ModeSwitch,
                NodeId::ProcessTable,
                NodeId::StatusBar,
            ]
        );
        assert_eq!(tree.next_sibling(NodeId::TabList), Some(NodeId::SearchBox));
        assert_eq!(
            tree.next_sibling(NodeId::SearchBox),
            Some(NodeId::SettingsButton)
        );
        assert_eq!(
            tree.next_sibling(NodeId::SettingsButton),
            Some(NodeId::OverflowButton)
        );
        assert_eq!(
            tree.prev_sibling(NodeId::StatusBar),
            Some(NodeId::ProcessTable)
        );
        assert_eq!(tree.prev_sibling(NodeId::TabList), None);

        let table_children = tree.children(NodeId::ProcessTable);
        assert_eq!(table_children.len(), 3); // header + 2 visible rows (3rd is virtualized)
        assert_eq!(table_children[0], NodeId::TableHeader);
        assert_eq!(
            tree.parent(NodeId::ProcessCell(
                RowId::Process(sample_key(10)),
                Column::Cpu
            )),
            Some(NodeId::ProcessRow(RowId::Process(sample_key(10))))
        );
    }

    #[test]
    fn settings_button_is_a_named_invokable_button() {
        let mut tree = sample_tree();
        tree.gear_rect = Rect::new(1042.0, 8.0, 1050.0, 36.0);
        assert_eq!(
            tree.hit_test(Point { x: 1046.0, y: 20.0 }),
            HitResult::Node(NodeId::SettingsButton)
        );
        assert_eq!(
            tree.control_type(NodeId::SettingsButton),
            UIA_ButtonControlTypeId
        );
        assert_eq!(tree.automation_id(NodeId::SettingsButton), "SettingsButton");
        assert!(!tree.name(NodeId::SettingsButton).is_empty());
        assert_ne!(
            runtime_id(NodeId::SettingsButton),
            runtime_id(NodeId::OverflowButton)
        );
    }

    #[test]
    fn hit_testing_identifies_search_cells_headers_and_chrome() {
        let tree = sample_tree();
        assert_eq!(
            tree.hit_test(Point { x: 800.0, y: 20.0 }),
            HitResult::SearchHwnd
        );
        assert_eq!(
            tree.hit_test(Point { x: 50.0, y: 20.0 }),
            HitResult::Node(NodeId::TabItem(Tab::Processes))
        );
        assert_eq!(
            tree.hit_test(Point { x: 350.0, y: 120.0 }),
            HitResult::Node(NodeId::ProcessCell(
                RowId::Process(sample_key(10)),
                Column::Cpu
            ))
        );
        assert_eq!(
            tree.hit_test(Point { x: 100.0, y: 710.0 }),
            HitResult::Node(NodeId::StatusBar)
        );
    }

    #[test]
    fn find_row_by_property_finds_offscreen_virtualized_rows() {
        let tree = sample_tree();
        let found = tree.find_row_by_property(
            None,
            UIA_NamePropertyId,
            &PropertyQuery::Name("NOTEPAD.EXE".to_owned()),
        );
        assert_eq!(found, Some((RowId::Process(sample_key(30)), false)));

        let first = tree.find_row_by_property(None, UIA_PROPERTY_ID(0), &PropertyQuery::Any);
        assert_eq!(first, Some((RowId::Process(sample_key(10)), true)));
        let second = tree.find_row_by_property(
            Some(RowId::Process(sample_key(10))),
            UIA_PROPERTY_ID(0),
            &PropertyQuery::Any,
        );
        assert_eq!(second, Some((RowId::Process(sample_key(20)), true)));
    }

    #[test]
    fn runtime_ids_are_unique_across_nodes() {
        let tree = sample_tree();
        let mut seen = HashSet::new();
        let mut queue = tree.root_children();
        while let Some(node) = queue.pop() {
            let rid = runtime_id(node);
            assert_eq!(rid[0], UiaAppendRuntimeId as i32);
            assert!(seen.insert(rid), "duplicate runtime id for {node:?}");
            queue.extend(tree.children(node));
        }
    }

    #[test]
    fn diff_detects_focus_selection_structure_expand_and_status_changes() {
        let old = sample_tree();
        let mut new = old.clone();
        let k1 = RowId::Process(sample_key(10));
        let k2 = RowId::Process(sample_key(20));

        // Identical trees produce no events.
        assert_eq!(diff_trees(&old, &new, true), TreeDiff::default());

        // Move keyboard focus and selection to k2, expand k1, update status bar.
        new.focused_row = Some(k2);
        new.visible_rows[0].selected = false;
        new.visible_rows[0].open = true;
        new.visible_rows[1].selected = true;
        new.all_rows[0].selected = false;
        new.all_rows[0].open = true;
        new.all_rows[1].selected = true;
        new.status_text = "3 processes · CPU 18%".to_owned();

        let diff = diff_trees(&old, &new, true);
        assert_eq!(diff.focus_changed, Some(NodeId::ProcessRow(k2)));
        assert_eq!(diff.row_selection_changed, SelectionDiff::Single(k2));
        assert_eq!(diff.expanded_changes, vec![(k1, true)]);
        assert!(!diff.table_structure_changed);
        assert_eq!(
            diff.status_text_changed,
            Some((
                "3 processes · CPU 12%".to_owned(),
                "3 processes · CPU 18%".to_owned()
            ))
        );
    }

    #[test]
    fn performance_view_navigation_and_diffs_work() {
        let mut tree = UiaTree {
            language: Language::English,
            tab: Tab::Performance,
            sidebar_rect: Rect::new(0.0, 44.0, 240.0, 696.0),
            resources: vec![
                UiaResourceItem {
                    name: "CPU: 12%".to_owned(),
                    rect: Rect::new(0.0, 44.0, 240.0, 108.0),
                    selected: true,
                    offscreen: false,
                },
                UiaResourceItem {
                    name: "Memory: 8/16 GB (50%)".to_owned(),
                    rect: Rect::new(0.0, 108.0, 240.0, 172.0),
                    selected: false,
                    offscreen: false,
                },
            ],
            selected_resource: Some(0),
            perf_detail_rect: Rect::new(256.0, 56.0, 1084.0, 684.0),
            perf_detail_title: "CPU".to_owned(),
            cpu_toggle: Some([
                UiaCpuToggleItem {
                    per_core: false,
                    name: "Overall",
                    rect: Rect::new(860.0, 56.0, 940.0, 82.0),
                    selected: true,
                },
                UiaCpuToggleItem {
                    per_core: true,
                    name: "Logical processors",
                    rect: Rect::new(940.0, 56.0, 1080.0, 82.0),
                    selected: false,
                },
            ]),
            perf_figures: vec![
                (
                    "Utilization: 12.3%".to_owned(),
                    Rect::new(256.0, 580.0, 450.0, 630.0),
                ),
                (
                    "Speed: 3.40 GHz".to_owned(),
                    Rect::new(462.0, 580.0, 650.0, 630.0),
                ),
            ],
            ..UiaTree::default()
        };

        assert_eq!(
            tree.root_children(),
            vec![
                NodeId::TabList,
                NodeId::SearchBox,
                NodeId::SettingsButton,
                NodeId::OverflowButton,
                NodeId::ResourceList,
                NodeId::PerfDetails,
                NodeId::StatusBar,
            ]
        );
        assert_eq!(
            tree.children(NodeId::ResourceList),
            vec![NodeId::ResourceItem(0), NodeId::ResourceItem(1)]
        );
        assert_eq!(
            tree.children(NodeId::PerfDetails),
            vec![
                NodeId::CpuGraphMode,
                NodeId::PerfFigure(0),
                NodeId::PerfFigure(1),
            ]
        );
        assert_eq!(tree.focused_node(), Some(NodeId::ResourceItem(0)));
        assert_eq!(
            tree.hit_test(Point { x: 300.0, y: 600.0 }),
            HitResult::Node(NodeId::PerfFigure(0))
        );

        let mut next = tree.clone();
        next.resources[0].selected = false;
        next.resources[1].selected = true;
        next.selected_resource = Some(1);
        next.cpu_toggle = None;
        let diff = diff_trees(&tree, &next, true);
        assert_eq!(diff.resource_selected, Some(1));
        assert!(diff.perf_details_structure_changed);
        assert_eq!(diff.focus_changed, Some(NodeId::ResourceItem(1)));

        // Switching to compact mode emits root structure changed.
        tree.compact_mode = true;
        tree.compact_texts = vec![
            ("CPU: 12%".to_owned(), Rect::new(10.0, 8.0, 290.0, 32.0)),
            ("Memory: 50%".to_owned(), Rect::new(10.0, 38.0, 290.0, 62.0)),
        ];
        assert_eq!(
            tree.root_children(),
            vec![
                NodeId::CompactText(0),
                NodeId::CompactText(1),
                NodeId::CompactList,
            ]
        );
    }

    #[test]
    fn scrolling_visible_rows_triggers_table_structure_changed() {
        let old = sample_tree();
        let mut scrolled = old.clone();
        scrolled.visible_rows.remove(0);
        let diff = diff_trees(&old, &scrolled, true);
        assert!(diff.table_structure_changed);
    }

    fn sample_pane() -> UiaPane {
        let item = |name: &str, top: f32| UiaPaneItem {
            name: name.to_owned(),
            rect: Rect::new(0.0, top, 1100.0, top + 22.0),
            offscreen: false,
            selected: false,
            help: None,
        };
        UiaPane {
            name: "rtm.exe (PID 1)".to_owned(),
            rect: Rect::new(0.0, 450.0, 1100.0, 696.0),
            tabs: [SubTab::General, SubTab::Network, SubTab::Modules]
                .into_iter()
                .enumerate()
                .map(|(index, tab)| UiaPaneTab {
                    tab,
                    name: format!("tab{index}"),
                    rect: Rect::new(
                        12.0 + index as f32 * 80.0,
                        460.0,
                        92.0 + index as f32 * 80.0,
                        480.0,
                    ),
                    selected: index == 0,
                })
                .collect(),
            fields: vec![
                item("Image path: C:\\rtm.exe", 490.0),
                item("Working directory: C:\\", 512.0),
            ],
            list: None,
            list_rect: Rect::new(0.0, 484.0, 1100.0, 696.0),
        }
    }

    #[test]
    fn details_pane_is_a_group_with_tabs_and_text_fields() {
        let mut tree = sample_tree();
        assert!(!tree.root_children().contains(&NodeId::PaneGroup));
        tree.pane = Some(sample_pane());
        let root = tree.root_children();
        let group = root.iter().position(|n| *n == NodeId::PaneGroup).unwrap();
        assert_eq!(root[group - 1], NodeId::ProcessTable);
        assert_eq!(root[group + 1], NodeId::StatusBar);
        assert_eq!(
            tree.children(NodeId::PaneGroup),
            [NodeId::PaneTabs, NodeId::PaneField(0), NodeId::PaneField(1)]
        );
        assert_eq!(
            tree.children(NodeId::PaneTabs),
            [NodeId::PaneTab(0), NodeId::PaneTab(1), NodeId::PaneTab(2)]
        );
        assert_eq!(
            tree.control_type(NodeId::PaneTab(1)),
            UIA_TabItemControlTypeId
        );
        assert_eq!(
            tree.control_type(NodeId::PaneField(0)),
            UIA_TextControlTypeId
        );
        assert_eq!(tree.name(NodeId::PaneField(1)), "Working directory: C:\\");
        assert!(tree.is_selected(NodeId::PaneTab(0)));
        assert!(!tree.is_selected(NodeId::PaneTab(2)));
        assert_eq!(tree.parent(NodeId::PaneField(0)), Some(NodeId::PaneGroup));
        assert_eq!(
            tree.hit_test(Point { x: 20.0, y: 470.0 }),
            HitResult::Node(NodeId::PaneTab(0))
        );
        assert_eq!(
            tree.hit_test(Point { x: 400.0, y: 500.0 }),
            HitResult::Node(NodeId::PaneField(0))
        );
    }

    #[test]
    fn details_pane_lists_rows_and_reports_structure_changes() {
        let mut tree = sample_tree();
        let mut pane = sample_pane();
        pane.fields.clear();
        pane.tabs[0].selected = false;
        pane.tabs[2].selected = true;
        pane.list = Some(UiaPaneList {
            name: "Modules".to_owned(),
            rows: vec![UiaPaneItem {
                name: "Name: ntdll.dll; Size: 2 MB".to_owned(),
                rect: Rect::new(0.0, 520.0, 1100.0, 542.0),
                offscreen: false,
                selected: true,
                help: None,
            }],
        });
        tree.pane = Some(pane);
        assert_eq!(
            tree.children(NodeId::PaneGroup),
            [NodeId::PaneTabs, NodeId::PaneList]
        );
        assert_eq!(tree.children(NodeId::PaneList), [NodeId::PaneRow(0)]);
        assert_eq!(
            tree.control_type(NodeId::PaneRow(0)),
            UIA_ListItemControlTypeId
        );
        assert_eq!(tree.name(NodeId::PaneRow(0)), "Name: ntdll.dll; Size: 2 MB");
        assert!(tree.is_selected(NodeId::PaneRow(0)));
        assert_eq!(
            tree.hit_test(Point { x: 300.0, y: 530.0 }),
            HitResult::Node(NodeId::PaneRow(0))
        );
        let mut closed = tree.clone();
        closed.pane = None;
        assert!(diff_trees(&closed, &tree, true).pane_structure_changed);
        assert!(!diff_trees(&tree, &tree.clone(), true).pane_structure_changed);
        let ids: HashSet<Vec<i32>> = [
            NodeId::PaneGroup,
            NodeId::PaneTabs,
            NodeId::PaneTab(0),
            NodeId::PaneField(0),
            NodeId::PaneList,
            NodeId::PaneRow(0),
        ]
        .into_iter()
        .map(runtime_id)
        .collect();
        assert_eq!(ids.len(), 6);
    }

    #[test]
    fn handle_result_button_is_named_close_handle() {
        let item = |close_handle| UiaDiagItem {
            name: "x.exe (1)".to_owned(),
            help: String::new(),
            rect: Rect::new(0.0, 0.0, 100.0, 40.0),
            selected: false,
            offscreen: false,
            show: Some(Rect::new(0.0, 0.0, 10.0, 10.0)),
            end: Some(Rect::new(10.0, 0.0, 20.0, 10.0)),
            close_handle,
        };
        let mut tree = sample_tree();
        tree.language = Language::English;
        tree.diag_results = vec![item(false), item(true)];
        let end = |index| NodeId::DiagResultButton(index, ButtonKind::End);
        assert_eq!(tree.name(end(0)), "End task");
        assert_eq!(tree.name(end(1)), "Close handle");
        assert_eq!(
            tree.name(NodeId::DiagResultButton(1, ButtonKind::Show)),
            tree.name(NodeId::DiagResultButton(0, ButtonKind::Show))
        );
    }

    fn settings_tree() -> UiaTree {
        use crate::views::{
            View,
            settings::{SettingsState, SettingsView},
        };
        let mut view = SettingsView::default();
        view.set_state(SettingsState {
            always_on_top: true,
            ..SettingsState::default()
        });
        view.layout(Rect::new(0.0, 0.0, 900.0, 5000.0), Dpi::new(96));
        UiaTree {
            language: Language::English,
            tab: Tab::Settings,
            settings: view.uia(Language::English),
            ..UiaTree::default()
        }
    }

    #[test]
    fn header_items_expose_their_help_text() {
        let mut tree = sample_tree();
        tree.headers[1].help = Some("Explained".to_owned());
        assert_eq!(
            tree.help_text(NodeId::HeaderItem(Column::Cpu)).as_deref(),
            Some("Explained")
        );
        assert_eq!(tree.help_text(NodeId::HeaderItem(Column::Name)), None);
    }

    #[test]
    fn settings_nodes_expose_name_and_help_text() {
        let tree = settings_tree();
        let node = NodeId::SettingsControl(SettingId::AlwaysOnTop);
        assert_eq!(tree.name(node), Language::English.get(Key::AlwaysOnTop));
        assert_eq!(
            tree.help_text(node).as_deref(),
            Some(Language::English.get(Key::SettingAlwaysOnTopDesc))
        );
        assert_eq!(tree.control_type(node), UIA_ButtonControlTypeId);
        assert_eq!(tree.toggle_state(SettingId::AlwaysOnTop), Some(true));
        assert_eq!(tree.toggle_state(SettingId::CompactMode), Some(false));
        assert_eq!(tree.toggle_state(SettingId::Theme), None);
        assert!(tree.root_children().contains(&NodeId::SettingsBack));
        assert!(tree.root_children().contains(&node));
    }

    #[test]
    fn install_card_controls_sit_after_the_top_bar() {
        use crate::{install_banner::InstallBanner, integration::install::Offer};
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(Rect::new(0.0, 60.0, 900.0, 700.0), Dpi::new(96));
        let mut tree = UiaTree {
            language: Language::English,
            banner: banner.uia(Language::English),
            ..UiaTree::default()
        };
        let install = NodeId::SettingsControl(SettingId::OfferInstall);
        let children = tree.root_children();
        let overflow = children
            .iter()
            .position(|&node| node == NodeId::OverflowButton)
            .unwrap();
        assert_eq!(
            children[overflow + 1],
            NodeId::SettingsControl(SettingId::OfferReplaceTm)
        );
        assert!(children.contains(&install));
        assert_eq!(
            tree.name(install),
            Language::English.get(Key::InstallButton)
        );
        assert!(tree.help_text(install).is_some_and(|help| !help.is_empty()));
        assert_eq!(tree.toggle_state(SettingId::OfferStartMenu), Some(true));
        assert_eq!(tree.toggle_state(SettingId::OfferReplaceTm), Some(false));
        // The switches are Toggle controls and the buttons Invoke controls (providers key on this).
        assert!(matches!(
            tree.setting_kind(SettingId::OfferStartMenu),
            Some(UiaSettingKind::Toggle(true))
        ));
        assert!(matches!(
            tree.setting_kind(SettingId::OfferReplaceTm),
            Some(UiaSettingKind::Toggle(false))
        ));
        assert_eq!(
            tree.setting_kind(SettingId::OfferInstall),
            Some(&UiaSettingKind::Button)
        );
        assert_eq!(
            tree.setting_kind(SettingId::OfferDismiss),
            Some(&UiaSettingKind::Button)
        );
        // The card's controls are Tab stops, so UIA offers keyboard focus.
        assert!(tree.is_keyboard_focusable(install));
        assert!(tree.is_keyboard_focusable(NodeId::SettingsControl(SettingId::OfferStartMenu)));
        // Unfocused, the table keeps the focus; a focused control of the card takes it.
        assert_eq!(tree.focused_node(), Some(NodeId::ProcessTable));
        tree.banner[1].focused = true;
        assert_eq!(
            tree.focused_node(),
            Some(NodeId::SettingsControl(SettingId::OfferAutostart))
        );
        assert_eq!(
            diff_trees(&UiaTree::default(), &tree, true).focus_changed,
            Some(NodeId::SettingsControl(SettingId::OfferAutostart))
        );
        tree.banner[1].focused = false;
        // Gone with the card.
        let old = tree.clone();
        tree.banner.clear();
        assert!(!tree.root_children().contains(&install));
        assert!(diff_trees(&old, &tree, true).root_structure_changed);
    }

    #[test]
    fn settings_value_changes_raise_toggle_and_selection_events() {
        let old = settings_tree();
        let mut new = old.clone();
        for row in &mut new.settings.rows {
            match (&row.id, &mut row.kind) {
                (SettingId::AlwaysOnTop, UiaSettingKind::Toggle(on)) => *on = !*on,
                (SettingId::Theme, UiaSettingKind::Choice(segments)) => {
                    let chosen = segments.iter().position(|s| s.selected).unwrap();
                    segments[chosen].selected = false;
                    segments[(chosen + 1) % 3].selected = true;
                }
                _ => {}
            }
        }
        let diff = diff_trees(&old, &new, true);
        assert_eq!(diff.toggle_changes, vec![(SettingId::AlwaysOnTop, false)]);
        let chosen = new.settings.rows.iter().find(|r| r.id == SettingId::Theme);
        let Some(UiaSettingKind::Choice(segments)) = chosen.map(|r| &r.kind) else {
            panic!("theme is a choice");
        };
        let index = segments.iter().position(|s| s.selected).unwrap() as u8;
        assert_eq!(diff.segment_selected, vec![(SettingId::Theme, index)]);
        // Nothing changed: nothing raised.
        let same = diff_trees(&old, &old, true);
        assert!(same.toggle_changes.is_empty() && same.segment_selected.is_empty());
    }

    #[test]
    fn a_shifting_row_list_does_not_hide_a_toggle_change() {
        let old = settings_tree();
        let mut new = old.clone();
        // A row appears at the top (the list shifts) and a switch flips in the same sync.
        let first = new.settings.rows.remove(0);
        new.settings.rows.push(first);
        let flipped = new
            .settings
            .rows
            .iter_mut()
            .find(|row| row.id == SettingId::AlwaysOnTop)
            .unwrap();
        let UiaSettingKind::Toggle(on) = &mut flipped.kind else {
            panic!("always on top is a switch");
        };
        *on = !*on;
        let now = *on;
        assert_eq!(
            diff_trees(&old, &new, true).toggle_changes,
            vec![(SettingId::AlwaysOnTop, now)]
        );
    }

    #[test]
    fn install_card_switch_changes_raise_toggle_events() {
        use crate::{install_banner::InstallBanner, integration::install::Offer};
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(Rect::new(0.0, 60.0, 900.0, 700.0), Dpi::new(96));
        let old = UiaTree {
            banner: banner.uia(Language::English),
            ..UiaTree::default()
        };
        banner.activate_id(SettingId::OfferAutostart);
        let new = UiaTree {
            banner: banner.uia(Language::English),
            ..UiaTree::default()
        };
        let now = new.toggle_state(SettingId::OfferAutostart).unwrap();
        assert_eq!(
            diff_trees(&old, &new, true).toggle_changes,
            vec![(SettingId::OfferAutostart, now)]
        );
    }

    #[test]
    fn settings_actions_are_refused_unless_the_page_is_shown() {
        let tree = settings_tree();
        let toggle = NodeId::SettingsControl(SettingId::AlwaysOnTop);
        let segment = NodeId::SettingsSegment(SettingId::Theme, 1);
        let nav = NodeId::SettingsNavItem(SettingsSection::General);
        for node in [toggle, segment, nav] {
            assert!(tree.setting_available(node));
        }
        // Another tab (the page's rows are then not even built), or compact mode.
        let mut elsewhere = tree.clone();
        elsewhere.tab = Tab::Processes;
        let mut compact = tree.clone();
        compact.compact_mode = true;
        for hidden in [elsewhere, compact] {
            for node in [toggle, segment, nav] {
                assert!(!hidden.setting_available(node));
            }
        }
        let mut stale = tree.clone();
        stale.settings = UiaSettings::default();
        assert!(!stale.setting_available(toggle));
        // Controls of the card follow the card, not the tab.
        let offer = NodeId::SettingsControl(SettingId::OfferInstall);
        assert!(!tree.setting_available(offer));
        // Other nodes are never refused here.
        assert!(tree.setting_available(NodeId::ProcessTable));
    }

    #[test]
    fn settings_navigation_lists_every_section() {
        let tree = settings_tree();
        let items = tree.children(NodeId::SettingsNav);
        assert_eq!(items.len(), 6);
        assert_eq!(tree.control_type(items[0]), UIA_ListItemControlTypeId);
        assert!(tree.is_selected(items[0]));
        assert!(!tree.is_selected(items[1]));
        assert_eq!(tree.parent(items[2]), Some(NodeId::SettingsNav));
    }

    #[test]
    fn settings_theme_choice_exposes_three_radio_segments() {
        let tree = settings_tree();
        let theme = NodeId::SettingsControl(SettingId::Theme);
        let segments = tree.children(theme);
        assert_eq!(segments.len(), 3);
        assert_eq!(
            tree.control_type(segments[0]),
            windows::Win32::UI::Accessibility::UIA_RadioButtonControlTypeId
        );
        assert!(tree.is_selected(segments[0]));
        assert!(!tree.is_selected(segments[1]));
        assert_eq!(tree.parent(segments[1]), Some(theme));
    }

    #[test]
    fn settings_status_rows_carry_their_text_in_the_name() {
        let tree = settings_tree();
        let version = NodeId::SettingsControl(SettingId::AboutVersion);
        assert_eq!(tree.control_type(version), UIA_TextControlTypeId);
        assert!(
            tree.name(version)
                .ends_with(crate::integration::about::APP_VERSION)
        );
        assert!(tree.help_text(version).is_some());
    }

    #[test]
    fn settings_nodes_have_unique_runtime_ids() {
        let tree = settings_tree();
        let mut nodes = vec![NodeId::SettingsBack, NodeId::SettingsNav];
        nodes.extend(tree.children(NodeId::SettingsNav));
        for id in tree.root_children() {
            if matches!(id, NodeId::SettingsControl(_)) {
                nodes.push(id);
                nodes.extend(tree.children(id));
            }
        }
        let ids: HashSet<Vec<i32>> = nodes.iter().copied().map(runtime_id).collect();
        assert_eq!(ids.len(), nodes.len());
    }

    #[test]
    fn settings_hit_test_finds_back_and_controls() {
        let tree = settings_tree();
        let back = tree.settings.back;
        let centre = |r: Rect| Point {
            x: (r.left + r.right) / 2.0,
            y: (r.top + r.bottom) / 2.0,
        };
        assert_eq!(
            tree.hit_test(centre(back)),
            HitResult::Node(NodeId::SettingsBack)
        );
        let theme = NodeId::SettingsControl(SettingId::Theme);
        let segment = tree.children(theme)[1];
        assert_eq!(
            tree.hit_test(centre(tree.dip_rect(segment))),
            HitResult::Node(segment)
        );
        let toggle = NodeId::SettingsControl(SettingId::AlwaysOnTop);
        assert_eq!(
            tree.hit_test(centre(tree.dip_rect(toggle))),
            HitResult::Node(toggle)
        );
    }

    #[test]
    fn figures_and_pane_fields_expose_help_text() {
        let mut tree = UiaTree {
            perf_figures: vec![
                ("Speed: 3 GHz".to_owned(), Rect::default()),
                ("Utilization: 1%".to_owned(), Rect::default()),
            ],
            perf_figure_help: vec![Some("Explained".to_owned()), None],
            language: Language::English,
            ..UiaTree::default()
        };
        assert_eq!(
            tree.help_text(NodeId::PerfFigure(0)).as_deref(),
            Some("Explained")
        );
        assert_eq!(tree.help_text(NodeId::PerfFigure(1)), None);
        assert_eq!(tree.help_text(NodeId::PerfFigure(5)), None);
        assert!(tree.help_text(NodeId::DiagTimeline).is_some());
        tree.pane = Some(sample_pane());
        assert_eq!(tree.help_text(NodeId::PaneField(0)), None);
    }
}
