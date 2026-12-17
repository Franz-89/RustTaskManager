//! Windows UI Automation server-side provider for screen readers (Narrator, NVDA).
//!
//! Zero-cost when no UIA client is connected: [`Controller`] holds `None` and performs no
//! heap allocations until `WM_GETOBJECT` arrives with `UiaRootObjectId`.

mod providers;
pub(crate) mod tree;
mod variant;

pub(crate) use tree::{
    NodeId, RowId, UiaCell, UiaCpuToggleItem, UiaHeaderItem, UiaListButton, UiaListRow, UiaPane,
    UiaPaneItem, UiaPaneList, UiaPaneTab, UiaResourceItem, UiaRow, UiaRowSummary, UiaSegment,
    UiaSettingKind, UiaSettingNav, UiaSettingRow, UiaSettings, UiaTree, clip_rect,
};

use crate::{
    commands::Tab,
    metrics::{Dpi, Point},
    view_model::{Column, Mode},
    views::{
        diagnosis::ButtonKind,
        settings::{Section as SettingsSection, SettingId},
    },
    window,
};
use rtm_core::model::ProcessKey;
use std::{
    mem::size_of,
    ptr::null_mut,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::Win32::{
    Foundation::{HWND as WinHwnd, LPARAM as WinLparam, WPARAM as WinWparam},
    UI::Accessibility::{
        ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, IRawElementProviderSimple,
        StructureChangeType_ChildrenInvalidated, UIA_AutomationFocusChangedEventId,
        UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_NamePropertyId,
        UIA_Selection_InvalidatedEventId, UIA_SelectionItem_ElementSelectedEventId,
        UIA_ToggleToggleStatePropertyId, UiaClientsAreListening, UiaDisconnectAllProviders,
        UiaRaiseAutomationEvent, UiaRaiseAutomationPropertyChangedEvent,
        UiaRaiseStructureChangedEvent, UiaRect, UiaReturnRawElementProvider,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{ClientToScreen, ScreenToClient},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        GUITHREADINFO, GetGUIThreadInfo, GetWindowRect, PostMessageW, SMTO_ABORTIFHUNG,
        SMTO_NORMAL, SendMessageTimeoutW,
    },
};

use providers::{make_node_simple, make_root_simple};
use tree::{SelectionDiff, TreeDiff, diff_trees};
use variant::OwnedVariant;

/// User-initiated actions requested through UI Automation patterns (`Select`, `Expand`,
/// `Invoke`, `Realize`, `SetFocus`) and executed on the owning UI thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiaAction {
    SelectTab(Tab),
    SelectMode(Mode),
    SortBy(Column),
    OpenOverflow,
    OpenSettings,
    /// The Back button of the Settings page.
    CloseSettings,
    /// Go to a section of the Settings page.
    SelectSettingsSection(SettingsSection),
    /// Flip a toggle row of the Settings page.
    Toggle(SettingId),
    /// Press a button row of the Settings page.
    InvokeSetting(SettingId),
    /// Choose a segment of a choice row of the Settings page.
    SelectSettingSegment(SettingId, u8),
    /// Move the keyboard focus to a control of the Settings page or the install card.
    FocusSetting(SettingId),
    SelectRow(ProcessKey),
    AddRowSelection(ProcessKey),
    RemoveRowSelection(ProcessKey),
    SetExpanded(ProcessKey, bool),
    RealizeRow(RowId),
    SelectResource(usize),
    SetPerCore(bool),
    FocusSearch,
    FocusTable,
    SelectFinding(usize),
    InvokeFindingButton(usize, ButtonKind),
    InvokeResultButton(usize, ButtonKind),
    InvokeBrowse,
    InvokeFindPort,
    /// Select a row of the list tab that is shown (Startup, Services).
    SelectListRow(usize),
    /// Invoke a toolbar button of the list tab that is shown.
    InvokeListButton(usize),
    /// Select a sub-tab of the details pane.
    SelectPaneTab(crate::details_pane::SubTab),
}

/// Thread-safe bridge shared between [`Controller`] on the UI thread and all live COM providers.
pub(crate) struct UiaBridge {
    hwnd: isize,
    search_hwnd: isize,
    ui_thread_id: u32,
    alive: AtomicBool,
    tree: Mutex<UiaTree>,
    actions: Mutex<Vec<UiaAction>>,
}

impl UiaBridge {
    fn new(hwnd: HWND, search_hwnd: HWND, initial: UiaTree) -> Self {
        // SAFETY: `GetCurrentThreadId` has no preconditions and returns the UI thread's ID.
        let ui_thread_id = unsafe { GetCurrentThreadId() };
        Self {
            hwnd: hwnd as isize,
            search_hwnd: search_hwnd as isize,
            ui_thread_id,
            alive: AtomicBool::new(true),
            tree: Mutex::new(initial),
            actions: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn hwnd(&self) -> *mut core::ffi::c_void {
        self.hwnd as *mut core::ffi::c_void
    }

    pub(crate) fn search_hwnd(&self) -> *mut core::ffi::c_void {
        self.search_hwnd as *mut core::ffi::c_void
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn lock_tree(&self) -> MutexGuard<'_, UiaTree> {
        self.tree
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn client_origin(&self) -> (i32, i32) {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: `hwnd` is a live window while `is_alive()` is true, and `pt` is writable.
        unsafe { ClientToScreen(self.hwnd as HWND, &mut pt) };
        (pt.x, pt.y)
    }

    pub(crate) fn window_screen_rect(&self) -> UiaRect {
        rect_for_hwnd(self.hwnd as HWND)
    }

    pub(crate) fn search_screen_rect(&self) -> UiaRect {
        rect_for_hwnd(self.search_hwnd as HWND)
    }

    pub(crate) fn screen_to_client_dip(&self, x: f64, y: f64, dpi: Dpi) -> Point {
        let mut pt = POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        };
        // SAFETY: `hwnd` is live and `pt` is writable.
        unsafe { ScreenToClient(self.hwnd as HWND, &mut pt) };
        Point {
            x: dpi.dips(pt.x),
            y: dpi.dips(pt.y),
        }
    }

    /// Returns true if the main window itself (and not the child search EDIT) currently owns
    /// keyboard focus on the UI thread. Safe to call from any thread.
    pub(crate) fn main_window_has_focus(&self) -> bool {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info.cbSize` is initialized and `ui_thread_id` is the window's UI thread.
        if unsafe { GetGUIThreadInfo(self.ui_thread_id, &mut info) } == 0 {
            return false;
        }
        info.hwndFocus == self.hwnd as HWND
    }

    pub(crate) fn dispatch_action(&self, action: UiaAction) {
        if !self.is_alive() {
            return;
        }
        {
            let mut queue = self
                .actions
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            queue.push(action);
        }
        // SAFETY: `GetCurrentThreadId` has no preconditions.
        let on_ui_thread = unsafe { GetCurrentThreadId() } == self.ui_thread_id;
        if on_ui_thread {
            // SAFETY: Posting an application message avoids reentering an active `RefCell<App>` borrow.
            unsafe { PostMessageW(self.hwnd as HWND, window::UIA_ACTION, 0, 0) };
        } else {
            let mut result = 0usize;
            // SAFETY: Sends a bounded synchronous message from a UIA worker thread to the UI
            // thread so patterns like `Select()` / `Realize()` apply before returning.
            let sent = unsafe {
                SendMessageTimeoutW(
                    self.hwnd as HWND,
                    window::UIA_ACTION,
                    0,
                    0,
                    SMTO_NORMAL | SMTO_ABORTIFHUNG,
                    500,
                    &mut result,
                )
            };
            if sent == 0 {
                // SAFETY: Fallback asynchronous delivery if the UI thread was temporarily busy.
                unsafe { PostMessageW(self.hwnd as HWND, window::UIA_ACTION, 0, 0) };
            }
        }
    }

    fn take_actions(&self) -> Vec<UiaAction> {
        let mut queue = self
            .actions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        std::mem::take(&mut *queue)
    }
}

fn rect_for_hwnd(hwnd: HWND) -> UiaRect {
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is live while `is_alive()` is true and `rect` is writable.
    let ok = unsafe { GetWindowRect(hwnd, &mut rect) } != 0;
    if !ok {
        return UiaRect::default();
    }
    UiaRect {
        left: f64::from(rect.left),
        top: f64::from(rect.top),
        width: f64::from((rect.right - rect.left).max(0)),
        height: f64::from((rect.bottom - rect.top).max(0)),
    }
}

/// Returns true if any UI Automation client is actively listening for events.
pub(crate) fn clients_are_listening() -> bool {
    // SAFETY: `UiaClientsAreListening` takes no parameters and reads UIA's global listener flag.
    unsafe { UiaClientsAreListening().as_bool() }
}

/// Owned by `App`. Remains `None` (zero heap allocations) until `WM_GETOBJECT` requests
/// the UIA root provider.
#[derive(Default)]
pub(crate) struct Controller {
    bridge: Option<Arc<UiaBridge>>,
    root: Option<IRawElementProviderSimple>,
}

impl Controller {
    pub(crate) fn is_active(&self) -> bool {
        self.bridge.is_some()
    }

    /// Handles `WM_GETOBJECT` when `lparam as i32 == UiaRootObjectId`, lazily initializing
    /// the UIA bridge and returning the root fragment via `UiaReturnRawElementProvider`.
    pub(crate) fn handle_get_object(
        &mut self,
        hwnd: HWND,
        search_hwnd: HWND,
        wparam: WPARAM,
        lparam: LPARAM,
        build_tree: impl FnOnce() -> UiaTree,
    ) -> LRESULT {
        let tree = build_tree();
        if let Some(bridge) = &self.bridge {
            *bridge.lock_tree() = tree;
        } else {
            let bridge = Arc::new(UiaBridge::new(hwnd, search_hwnd, tree));
            let root = make_root_simple(Arc::clone(&bridge));
            self.bridge = Some(bridge);
            self.root = Some(root);
        }
        let Some(root) = &self.root else {
            return 0;
        };
        // SAFETY: `hwnd`, `wparam`, `lparam` come directly from `WM_GETOBJECT`, and `root`
        // is a valid `IRawElementProviderSimple` for this window.
        let lresult = unsafe {
            UiaReturnRawElementProvider(WinHwnd(hwnd), WinWparam(wparam), WinLparam(lparam), root)
        };
        lresult.0
    }

    /// Updates the UIA snapshot and emits minimal diffed events if a UIA client is listening.
    /// Does nothing and allocates nothing when UIA has not been activated.
    pub(crate) fn sync(&mut self, build_tree: impl FnOnce() -> UiaTree, force_focus_event: bool) {
        let Some(bridge) = self.bridge.as_ref().map(Arc::clone) else {
            return;
        };
        let next = build_tree();
        let listening = clients_are_listening();
        if !listening {
            *bridge.lock_tree() = next;
            return;
        }
        let main_focused = bridge.main_window_has_focus();
        let diff = {
            let mut guard = bridge.lock_tree();
            let diff = diff_trees(&guard, &next, main_focused);
            *guard = next;
            diff
        };
        let forced_focus = if force_focus_event && main_focused && diff.focus_changed.is_none() {
            bridge.lock_tree().focused_node()
        } else {
            None
        };
        self.raise_events(&bridge, diff, forced_focus);
    }

    pub(crate) fn take_actions(&self) -> Vec<UiaAction> {
        self.bridge
            .as_ref()
            .map_or_else(Vec::new, |bridge| bridge.take_actions())
    }

    /// Marks the bridge inactive and disconnects UIA providers when the window is destroyed.
    pub(crate) fn disconnect(&mut self) {
        let Some(bridge) = self.bridge.take() else {
            return;
        };
        bridge.alive.store(false, Ordering::Release);
        self.root = None;
        // SAFETY: Called on window destruction only if UIA providers were created in this process.
        let _ = unsafe { UiaDisconnectAllProviders() };
    }

    fn raise_events(&self, bridge: &Arc<UiaBridge>, diff: TreeDiff, forced_focus: Option<NodeId>) {
        if diff.root_structure_changed
            && let Some(root) = &self.root
        {
            // SAFETY: `root` is a live provider and `null_mut()`/0 is valid for `ChildrenInvalidated`.
            let _ = unsafe {
                UiaRaiseStructureChangedEvent(
                    root,
                    StructureChangeType_ChildrenInvalidated,
                    null_mut(),
                    0,
                )
            };
        }

        if let Some(tab) = diff.tab_selected {
            let item = make_node_simple(Arc::clone(bridge), NodeId::TabItem(tab));
            // SAFETY: `item` is a valid provider for the newly selected tab.
            let _ =
                unsafe { UiaRaiseAutomationEvent(&item, UIA_SelectionItem_ElementSelectedEventId) };
        }

        if let Some(mode) = diff.mode_selected {
            let item = make_node_simple(Arc::clone(bridge), NodeId::ModeItem(mode));
            // SAFETY: `item` is a valid provider for the newly selected mode tab.
            let _ =
                unsafe { UiaRaiseAutomationEvent(&item, UIA_SelectionItem_ElementSelectedEventId) };
        }

        if diff.table_structure_changed {
            let table = make_node_simple(Arc::clone(bridge), NodeId::ProcessTable);
            // SAFETY: `table` is a valid provider and `null_mut()`/0 is valid for `ChildrenInvalidated`.
            let _ = unsafe {
                UiaRaiseStructureChangedEvent(
                    &table,
                    StructureChangeType_ChildrenInvalidated,
                    null_mut(),
                    0,
                )
            };
        }

        for (row_id, open) in diff.expanded_changes {
            let row = make_node_simple(Arc::clone(bridge), NodeId::ProcessRow(row_id));
            let old_state = if open {
                ExpandCollapseState_Collapsed.0
            } else {
                ExpandCollapseState_Expanded.0
            };
            let new_state = if open {
                ExpandCollapseState_Expanded.0
            } else {
                ExpandCollapseState_Collapsed.0
            };
            let old_var = OwnedVariant::i32(old_state);
            let new_var = OwnedVariant::i32(new_state);
            // SAFETY: `row` is valid and both `OwnedVariant`s remain live for the duration of the call.
            let _ = unsafe {
                UiaRaiseAutomationPropertyChangedEvent(
                    &row,
                    UIA_ExpandCollapseExpandCollapseStatePropertyId,
                    old_var.as_raw(),
                    new_var.as_raw(),
                )
            };
        }

        match diff.row_selection_changed {
            SelectionDiff::None => {}
            SelectionDiff::Single(row_id) => {
                let row = make_node_simple(Arc::clone(bridge), NodeId::ProcessRow(row_id));
                // SAFETY: `row` is a valid provider for the selected row.
                let _ = unsafe {
                    UiaRaiseAutomationEvent(&row, UIA_SelectionItem_ElementSelectedEventId)
                };
            }
            SelectionDiff::Invalidated { focused } => {
                let table = make_node_simple(Arc::clone(bridge), NodeId::ProcessTable);
                // SAFETY: `table` is a valid provider for the process table.
                let _ =
                    unsafe { UiaRaiseAutomationEvent(&table, UIA_Selection_InvalidatedEventId) };
                if let Some(row_id) = focused {
                    let row = make_node_simple(Arc::clone(bridge), NodeId::ProcessRow(row_id));
                    // SAFETY: `row` is a valid provider for the focused selected row.
                    let _ = unsafe {
                        UiaRaiseAutomationEvent(&row, UIA_SelectionItem_ElementSelectedEventId)
                    };
                }
            }
        }

        if diff.resource_list_structure_changed {
            let list = make_node_simple(Arc::clone(bridge), NodeId::ResourceList);
            // SAFETY: `list` is a valid provider and `null_mut()`/0 is valid for `ChildrenInvalidated`.
            let _ = unsafe {
                UiaRaiseStructureChangedEvent(
                    &list,
                    StructureChangeType_ChildrenInvalidated,
                    null_mut(),
                    0,
                )
            };
        }

        if let Some(idx) = diff.resource_selected {
            let item = make_node_simple(Arc::clone(bridge), NodeId::ResourceItem(idx));
            // SAFETY: `item` is a valid provider for the selected resource list item.
            let _ =
                unsafe { UiaRaiseAutomationEvent(&item, UIA_SelectionItem_ElementSelectedEventId) };
        }

        if diff.diagnosis_structure_changed {
            for node in [NodeId::DiagFindings, NodeId::DiagResults, NodeId::ListView] {
                let list = make_node_simple(Arc::clone(bridge), node);
                // SAFETY: `list` is a valid provider and `null_mut()`/0 is valid for `ChildrenInvalidated`.
                let _ = unsafe {
                    UiaRaiseStructureChangedEvent(
                        &list,
                        StructureChangeType_ChildrenInvalidated,
                        null_mut(),
                        0,
                    )
                };
            }
        }

        if diff.pane_structure_changed {
            for node in [NodeId::PaneGroup, NodeId::PaneTabs, NodeId::PaneList] {
                let element = make_node_simple(Arc::clone(bridge), node);
                // SAFETY: `element` is a valid provider and `null_mut()`/0 is valid for
                // `ChildrenInvalidated`.
                let _ = unsafe {
                    UiaRaiseStructureChangedEvent(
                        &element,
                        StructureChangeType_ChildrenInvalidated,
                        null_mut(),
                        0,
                    )
                };
            }
        }

        if diff.perf_details_structure_changed {
            let details = make_node_simple(Arc::clone(bridge), NodeId::PerfDetails);
            // SAFETY: `details` is a valid provider and `null_mut()`/0 is valid for `ChildrenInvalidated`.
            let _ = unsafe {
                UiaRaiseStructureChangedEvent(
                    &details,
                    StructureChangeType_ChildrenInvalidated,
                    null_mut(),
                    0,
                )
            };
        }

        if let Some(per_core) = diff.cpu_toggle_selected {
            let item = make_node_simple(Arc::clone(bridge), NodeId::CpuGraphModeItem(per_core));
            // SAFETY: `item` is a valid provider for the selected CPU graph toggle item.
            let _ =
                unsafe { UiaRaiseAutomationEvent(&item, UIA_SelectionItem_ElementSelectedEventId) };
        }

        if let Some((old_text, new_text)) = diff.status_text_changed {
            let status = make_node_simple(Arc::clone(bridge), NodeId::StatusBar);
            let old_var = OwnedVariant::bstr(&old_text);
            let new_var = OwnedVariant::bstr(&new_text);
            // SAFETY: `status` is valid and both `OwnedVariant`s are freed on drop after the call.
            let _ = unsafe {
                UiaRaiseAutomationPropertyChangedEvent(
                    &status,
                    UIA_NamePropertyId,
                    old_var.as_raw(),
                    new_var.as_raw(),
                )
            };
        }

        for (id, on) in diff.toggle_changes {
            let item = make_node_simple(Arc::clone(bridge), NodeId::SettingsControl(id));
            // ToggleState: Off = 0, On = 1.
            let old_var = OwnedVariant::i32(i32::from(!on));
            let new_var = OwnedVariant::i32(i32::from(on));
            // SAFETY: `item` is valid and both `OwnedVariant`s remain live for the call.
            let _ = unsafe {
                UiaRaiseAutomationPropertyChangedEvent(
                    &item,
                    UIA_ToggleToggleStatePropertyId,
                    old_var.as_raw(),
                    new_var.as_raw(),
                )
            };
        }

        for (id, index) in diff.segment_selected {
            let item = make_node_simple(Arc::clone(bridge), NodeId::SettingsSegment(id, index));
            // SAFETY: `item` is a valid provider for the newly chosen segment.
            let _ =
                unsafe { UiaRaiseAutomationEvent(&item, UIA_SelectionItem_ElementSelectedEventId) };
        }

        if let Some(focus_node) = diff.focus_changed.or(forced_focus) {
            let item = make_node_simple(Arc::clone(bridge), focus_node);
            // SAFETY: `item` is a valid provider for the newly focused element.
            let _ = unsafe { UiaRaiseAutomationEvent(&item, UIA_AutomationFocusChangedEventId) };
        }
    }
}
