//! COM UI Automation provider implementations using `windows_core::implement`.
#![allow(non_upper_case_globals)]

use super::{
    UiaAction, UiaBridge,
    tree::{
        HitResult, NodeId, PropertyQuery, RowId, UiaSettingKind, dip_rect_to_screen_uia,
        row_runtime_id, runtime_id,
    },
    variant::{
        make_i32_safearray, make_unknown_safearray, variant_as_bool, variant_as_bstr, variant_bool,
        variant_bstr, variant_empty, variant_i32,
    },
};
use crate::strings::Key;
use std::{ptr::null_mut, sync::Arc};
use windows::Win32::{
    Foundation::HWND,
    System::{Com::SAFEARRAY, Variant::VARIANT},
    UI::Accessibility::{
        ExpandCollapseState, IExpandCollapseProvider, IExpandCollapseProvider_Impl,
        IGridItemProvider, IGridItemProvider_Impl, IGridProvider, IGridProvider_Impl,
        IInvokeProvider, IInvokeProvider_Impl, IItemContainerProvider, IItemContainerProvider_Impl,
        IRawElementProviderFragment, IRawElementProviderFragment_Impl,
        IRawElementProviderFragmentRoot, IRawElementProviderFragmentRoot_Impl,
        IRawElementProviderHwndOverride, IRawElementProviderHwndOverride_Impl,
        IRawElementProviderSimple, IRawElementProviderSimple_Impl, ISelectionItemProvider,
        ISelectionItemProvider_Impl, ISelectionProvider, ISelectionProvider_Impl,
        ITableItemProvider, ITableItemProvider_Impl, ITableProvider, ITableProvider_Impl,
        IToggleProvider, IToggleProvider_Impl, IValueProvider, IValueProvider_Impl,
        IVirtualizedItemProvider, IVirtualizedItemProvider_Impl, NavigateDirection,
        NavigateDirection_FirstChild, NavigateDirection_LastChild, NavigateDirection_NextSibling,
        NavigateDirection_Parent, NavigateDirection_PreviousSibling, ProviderOptions,
        ProviderOptions_OverrideProvider, ProviderOptions_ServerSideProvider, RowOrColumnMajor,
        RowOrColumnMajor_RowMajor, ToggleState, ToggleState_Off, ToggleState_On,
        UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId, UIA_DataItemControlTypeId,
        UIA_E_ELEMENTNOTAVAILABLE, UIA_E_ELEMENTNOTENABLED, UIA_E_INVALIDOPERATION,
        UIA_ExpandCollapsePatternId, UIA_FrameworkIdPropertyId, UIA_GridItemPatternId,
        UIA_GridPatternId, UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId,
        UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsContentElementPropertyId,
        UIA_IsControlElementPropertyId, UIA_IsEnabledPropertyId, UIA_IsKeyboardFocusablePropertyId,
        UIA_IsOffscreenPropertyId, UIA_ItemContainerPatternId, UIA_NamePropertyId, UIA_PATTERN_ID,
        UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_SelectionItemIsSelectedPropertyId,
        UIA_SelectionItemPatternId, UIA_SelectionPatternId, UIA_TableItemPatternId,
        UIA_TablePatternId, UIA_TogglePatternId, UIA_ValuePatternId, UIA_VirtualizedItemPatternId,
        UiaHostProviderFromHwnd, UiaRect,
    },
};
use windows_core::{
    BOOL, BSTR, ComObject, ComObjectInterface, Error, HRESULT, IUnknown, PCWSTR, Ref, Result,
    implement,
};

fn err_not_available() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn err_invalid_op() -> Error {
    Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32))
}

/// Returns `S_OK` with a `NULL` COM out-pointer.
fn ok_null<T>() -> Result<T> {
    Err(Error::empty())
}

pub(crate) fn make_root_simple(bridge: Arc<UiaBridge>) -> IRawElementProviderSimple {
    RootProvider { bridge }.into()
}

pub(crate) fn make_root_fragment(bridge: Arc<UiaBridge>) -> IRawElementProviderFragment {
    RootProvider { bridge }.into()
}

pub(crate) fn make_root_fragment_root(bridge: Arc<UiaBridge>) -> IRawElementProviderFragmentRoot {
    RootProvider { bridge }.into()
}

pub(crate) fn make_node_simple(bridge: Arc<UiaBridge>, id: NodeId) -> IRawElementProviderSimple {
    NodeProvider { bridge, id }.into()
}

pub(crate) fn make_node_fragment(
    bridge: Arc<UiaBridge>,
    id: NodeId,
) -> IRawElementProviderFragment {
    if id == NodeId::SearchBox {
        SearchHostProvider { bridge }.into()
    } else {
        NodeProvider { bridge, id }.into()
    }
}

pub(crate) fn make_node_unknown(bridge: Arc<UiaBridge>, id: NodeId) -> IUnknown {
    NodeProvider { bridge, id }.into()
}

pub(crate) fn make_virtualized_row_simple(
    bridge: Arc<UiaBridge>,
    row_id: RowId,
) -> IRawElementProviderSimple {
    VirtualizedRowProvider { bridge, row_id }.into()
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IRawElementProviderHwndOverride
)]
pub(crate) struct RootProvider {
    bridge: Arc<UiaBridge>,
}

impl IRawElementProviderSimple_Impl for RootProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, _patternid: UIA_PATTERN_ID) -> Result<IUnknown> {
        ok_null()
    }

    fn GetPropertyValue(&self, propertyid: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        Ok(match propertyid {
            UIA_NamePropertyId => variant_bstr(tree.language.get(Key::Title)),
            UIA_FrameworkIdPropertyId => variant_bstr("Win32"),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => variant_bool(true),
            _ => variant_empty(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        // SAFETY: `self.bridge.hwnd()` is a live top-level HWND while `is_alive()` is true.
        unsafe { UiaHostProviderFromHwnd(HWND(self.bridge.hwnd())) }
    }
}

impl IRawElementProviderFragment_Impl for RootProvider_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        let target = match direction {
            NavigateDirection_FirstChild => tree.root_children().into_iter().next(),
            NavigateDirection_LastChild => tree.root_children().into_iter().next_back(),
            NavigateDirection_Parent
            | NavigateDirection_NextSibling
            | NavigateDirection_PreviousSibling => None,
            _ => None,
        };
        drop(tree);
        match target {
            Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
            None => ok_null(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // Root fragments hosted by an HWND return NULL so UIA uses the HWND runtime ID.
        Ok(null_mut())
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(self.bridge.window_screen_rect())
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        self.bridge.dispatch_action(UiaAction::FocusTable);
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(make_root_fragment_root(Arc::clone(&self.bridge)))
    }
}

impl IRawElementProviderFragmentRoot_Impl for RootProvider_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        let point = self.bridge.screen_to_client_dip(x, y, tree.dpi);
        let hit = tree.hit_test(point);
        drop(tree);
        match hit {
            HitResult::SearchHwnd => ok_null(),
            HitResult::Node(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
            HitResult::Root => Ok(make_root_fragment(Arc::clone(&self.bridge))),
        }
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        if !self.bridge.main_window_has_focus() {
            return ok_null();
        }
        let focused = self.bridge.lock_tree().focused_node();
        match focused {
            Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
            None => Ok(make_root_fragment(Arc::clone(&self.bridge))),
        }
    }
}

impl IRawElementProviderHwndOverride_Impl for RootProvider_Impl {
    fn GetOverrideProviderForHwnd(&self, hwnd: HWND) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        if hwnd.0 == self.bridge.search_hwnd() {
            Ok(SearchHostProvider {
                bridge: Arc::clone(&self.bridge),
            }
            .into())
        } else {
            ok_null()
        }
    }
}

/// Repositioning fragment provider for the native Win32 search `EDIT` child window.
/// Places the native `EDIT` control into the custom fragment tree order (`TabList` ->
/// `SearchBox` -> `OverflowButton`) and supplies its localized accessible name while
/// delegating all native `Edit` patterns (`ValuePattern`, `TextPattern`, focus) to
/// `UiaHostProviderFromHwnd(search_hwnd)`.
#[implement(IRawElementProviderSimple, IRawElementProviderFragment)]
struct SearchHostProvider {
    bridge: Arc<UiaBridge>,
}

impl IRawElementProviderSimple_Impl for SearchHostProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions(
            ProviderOptions_ServerSideProvider.0 | ProviderOptions_OverrideProvider.0,
        ))
    }

    fn GetPatternProvider(&self, _patternid: UIA_PATTERN_ID) -> Result<IUnknown> {
        ok_null()
    }

    fn GetPropertyValue(&self, propertyid: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let lang = self.bridge.lock_tree().language;
        Ok(match propertyid {
            UIA_NamePropertyId => variant_bstr(lang.get(Key::Search)),
            UIA_AutomationIdPropertyId => variant_bstr("SearchBox"),
            _ => variant_empty(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        // SAFETY: `search_hwnd` is a live child window while `is_alive()` is true.
        unsafe { UiaHostProviderFromHwnd(HWND(self.bridge.search_hwnd())) }
    }
}

impl IRawElementProviderFragment_Impl for SearchHostProvider_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        match direction {
            NavigateDirection_Parent => {
                drop(tree);
                Ok(make_root_fragment(Arc::clone(&self.bridge)))
            }
            NavigateDirection_NextSibling => {
                let sibling = tree.next_sibling(NodeId::SearchBox);
                drop(tree);
                match sibling {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => ok_null(),
                }
            }
            NavigateDirection_PreviousSibling => {
                let sibling = tree.prev_sibling(NodeId::SearchBox);
                drop(tree);
                match sibling {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => ok_null(),
                }
            }
            _ => ok_null(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Ok(null_mut())
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(self.bridge.search_screen_rect())
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        self.bridge.dispatch_action(UiaAction::FocusSearch);
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(make_root_fragment_root(Arc::clone(&self.bridge)))
    }
}

/// Unified COM fragment provider for all custom-drawn UI elements inside the main window.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    ISelectionProvider,
    ISelectionItemProvider,
    IGridProvider,
    IGridItemProvider,
    ITableProvider,
    ITableItemProvider,
    IExpandCollapseProvider,
    IItemContainerProvider,
    IInvokeProvider,
    IToggleProvider,
    IValueProvider
)]
pub(crate) struct NodeProvider {
    bridge: Arc<UiaBridge>,
    id: NodeId,
}

impl NodeProvider_Impl {
    /// Refuses an action on a Settings control that is not on screen (another tab is shown).
    fn require_setting_available(&self) -> Result<()> {
        if self.bridge.lock_tree().setting_available(self.id) {
            Ok(())
        } else {
            Err(err_not_available())
        }
    }

    fn select_pane_tab(&self, index: usize) {
        let tab = self
            .bridge
            .lock_tree()
            .pane
            .as_ref()
            .and_then(|pane| pane.tabs.get(index))
            .map(|tab| tab.tab);
        if let Some(tab) = tab {
            self.bridge.dispatch_action(UiaAction::SelectPaneTab(tab));
        }
    }

    /// Whether this node is a Settings row whose control is of the kind `test` accepts.
    fn setting_kind_is(&self, test: impl Fn(&UiaSettingKind) -> bool) -> bool {
        let NodeId::SettingsControl(id) = self.id else {
            return false;
        };
        self.bridge.lock_tree().setting_kind(id).is_some_and(test)
    }

    fn supports_pattern(&self, patternid: UIA_PATTERN_ID) -> bool {
        match patternid {
            UIA_SelectionPatternId => {
                matches!(
                    self.id,
                    NodeId::TabList
                        | NodeId::ModeSwitch
                        | NodeId::ProcessTable
                        | NodeId::ResourceList
                        | NodeId::CpuGraphMode
                        | NodeId::DiagFindings
                        | NodeId::ListView
                        | NodeId::PaneTabs
                        | NodeId::SettingsNav
                ) || self.setting_kind_is(|kind| matches!(kind, UiaSettingKind::Choice(_)))
            }
            UIA_SelectionItemPatternId => matches!(
                self.id,
                NodeId::TabItem(_)
                    | NodeId::ModeItem(_)
                    | NodeId::ProcessRow(RowId::Process(_))
                    | NodeId::ResourceItem(_)
                    | NodeId::CpuGraphModeItem(_)
                    | NodeId::DiagFinding(_)
                    | NodeId::ListRow(_)
                    | NodeId::PaneTab(_)
                    | NodeId::SettingsNavItem(_)
                    | NodeId::SettingsSegment(..)
            ),
            UIA_GridPatternId | UIA_TablePatternId | UIA_ItemContainerPatternId => {
                matches!(self.id, NodeId::ProcessTable)
            }
            UIA_GridItemPatternId | UIA_TableItemPatternId => {
                matches!(self.id, NodeId::ProcessCell(_, _))
            }
            UIA_ExpandCollapsePatternId => match self.id {
                NodeId::ProcessRow(row_id) => self
                    .bridge
                    .lock_tree()
                    .visible_row(row_id)
                    .is_some_and(|r| r.expandable),
                _ => false,
            },
            UIA_TogglePatternId => {
                self.setting_kind_is(|kind| matches!(kind, UiaSettingKind::Toggle(_)))
            }
            UIA_InvokePatternId => {
                matches!(self.id, NodeId::SettingsBack)
                    || self.setting_kind_is(|kind| matches!(kind, UiaSettingKind::Button))
                    || matches!(
                        self.id,
                        NodeId::SettingsButton
                            | NodeId::OverflowButton
                            | NodeId::HeaderItem(_)
                            | NodeId::DiagFindingButton(..)
                            | NodeId::DiagResultButton(..)
                            | NodeId::DiagBrowse
                            | NodeId::DiagFind
                            | NodeId::ListButton(_)
                    )
            }
            UIA_ValuePatternId => {
                matches!(self.id, NodeId::StatusBar | NodeId::ProcessCell(_, _))
            }
            _ => false,
        }
    }
}

impl IRawElementProviderSimple_Impl for NodeProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, patternid: UIA_PATTERN_ID) -> Result<IUnknown> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        if self.supports_pattern(patternid) {
            Ok(<Self as ComObjectInterface<IUnknown>>::as_interface_ref(self).to_owned())
        } else {
            ok_null()
        }
    }

    fn GetPropertyValue(&self, propertyid: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        Ok(match propertyid {
            UIA_ControlTypePropertyId => variant_i32(tree.control_type(self.id).0),
            UIA_NamePropertyId => variant_bstr(&tree.name(self.id)),
            UIA_HelpTextPropertyId => tree
                .help_text(self.id)
                .map_or_else(variant_empty, |text| variant_bstr(&text)),
            UIA_AutomationIdPropertyId => variant_bstr(&tree.automation_id(self.id)),
            UIA_ProcessIdPropertyId => variant_i32(std::process::id() as i32),
            UIA_FrameworkIdPropertyId => variant_bstr("Win32"),
            UIA_IsControlElementPropertyId => variant_bool(true),
            UIA_IsContentElementPropertyId => variant_bool(!matches!(
                self.id,
                NodeId::TableHeader | NodeId::HeaderItem(_)
            )),
            UIA_IsEnabledPropertyId => variant_bool(tree.is_enabled(self.id)),
            UIA_IsOffscreenPropertyId => variant_bool(tree.is_offscreen(self.id)),
            UIA_IsKeyboardFocusablePropertyId => variant_bool(tree.is_keyboard_focusable(self.id)),
            UIA_HasKeyboardFocusPropertyId => {
                let focused = tree.focused_node() == Some(self.id);
                drop(tree);
                variant_bool(focused && self.bridge.main_window_has_focus())
            }
            _ => variant_empty(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        ok_null()
    }
}

impl IRawElementProviderFragment_Impl for NodeProvider_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        match direction {
            NavigateDirection_Parent => {
                let parent = tree.parent(self.id);
                drop(tree);
                match parent {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => Ok(make_root_fragment(Arc::clone(&self.bridge))),
                }
            }
            NavigateDirection_FirstChild => {
                let child = tree.first_child(self.id);
                drop(tree);
                match child {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => ok_null(),
                }
            }
            NavigateDirection_LastChild => {
                let child = tree.last_child(self.id);
                drop(tree);
                match child {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => ok_null(),
                }
            }
            NavigateDirection_NextSibling => {
                let sibling = tree.next_sibling(self.id);
                drop(tree);
                match sibling {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => ok_null(),
                }
            }
            NavigateDirection_PreviousSibling => {
                let sibling = tree.prev_sibling(self.id);
                drop(tree);
                match sibling {
                    Some(id) => Ok(make_node_fragment(Arc::clone(&self.bridge), id)),
                    None => ok_null(),
                }
            }
            _ => ok_null(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        make_i32_safearray(&runtime_id(self.id))
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        let rect = tree.dip_rect(self.id);
        let dpi = tree.dpi;
        drop(tree);
        let origin = self.bridge.client_origin();
        Ok(dip_rect_to_screen_uia(rect, dpi, origin))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        match self.id {
            NodeId::TabItem(tab) => self.bridge.dispatch_action(UiaAction::SelectTab(tab)),
            NodeId::ModeItem(mode) => self.bridge.dispatch_action(UiaAction::SelectMode(mode)),
            NodeId::ProcessRow(RowId::Process(key)) => {
                self.bridge.dispatch_action(UiaAction::SelectRow(key))
            }
            NodeId::ResourceItem(idx) => {
                self.bridge.dispatch_action(UiaAction::SelectResource(idx))
            }
            NodeId::CpuGraphModeItem(per_core) => {
                self.bridge.dispatch_action(UiaAction::SetPerCore(per_core))
            }
            NodeId::DiagFinding(idx) => self.bridge.dispatch_action(UiaAction::SelectFinding(idx)),
            NodeId::ListRow(idx) => self.bridge.dispatch_action(UiaAction::SelectListRow(idx)),
            NodeId::PaneTab(idx) => self.select_pane_tab(idx),
            NodeId::SettingsNavItem(section) => {
                self.require_setting_available()?;
                self.bridge
                    .dispatch_action(UiaAction::SelectSettingsSection(section));
            }
            NodeId::SettingsControl(id) | NodeId::SettingsSegment(id, _) => {
                self.require_setting_available()?;
                let stop = NodeId::SettingsControl(id);
                let tree = self.bridge.lock_tree();
                let focusable = tree.is_keyboard_focusable(stop);
                let enabled = tree.is_enabled(stop);
                drop(tree);
                if !focusable {
                    // A disabled or informative row is not a Tab stop.
                    return Err(if enabled {
                        err_invalid_op()
                    } else {
                        Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32))
                    });
                }
                self.bridge.dispatch_action(UiaAction::FocusSetting(id));
            }
            _ => self.bridge.dispatch_action(UiaAction::FocusTable),
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(make_root_fragment_root(Arc::clone(&self.bridge)))
    }
}

impl ISelectionProvider_Impl for NodeProvider_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        let selected_ids: Vec<NodeId> = match self.id {
            NodeId::TabList => vec![NodeId::TabItem(tree.tab)],
            NodeId::ModeSwitch => vec![NodeId::ModeItem(tree.mode)],
            NodeId::ProcessTable => tree
                .visible_rows
                .iter()
                .filter(|r| r.selected)
                .map(|r| NodeId::ProcessRow(r.id))
                .collect(),
            NodeId::ResourceList => tree
                .selected_resource
                .into_iter()
                .map(NodeId::ResourceItem)
                .collect(),
            NodeId::CpuGraphMode => tree
                .cpu_toggle
                .as_ref()
                .and_then(|t| t.iter().find(|item| item.selected))
                .map(|item| NodeId::CpuGraphModeItem(item.per_core))
                .into_iter()
                .collect(),
            NodeId::DiagFindings => tree
                .diag_findings
                .iter()
                .position(|item| item.selected)
                .map(NodeId::DiagFinding)
                .into_iter()
                .collect(),
            NodeId::ListView => tree
                .list_rows
                .iter()
                .position(|row| row.selected)
                .map(NodeId::ListRow)
                .into_iter()
                .collect(),
            NodeId::PaneTabs => tree
                .pane
                .as_ref()
                .and_then(|pane| pane.tabs.iter().position(|tab| tab.selected))
                .map(NodeId::PaneTab)
                .into_iter()
                .collect(),
            NodeId::SettingsNav => tree
                .settings
                .nav
                .iter()
                .find(|item| item.selected)
                .map(|item| NodeId::SettingsNavItem(item.section))
                .into_iter()
                .collect(),
            NodeId::SettingsControl(id) => match tree
                .settings
                .rows
                .iter()
                .find(|row| row.id == id)
                .map(|row| &row.kind)
            {
                Some(UiaSettingKind::Choice(segments)) => segments
                    .iter()
                    .position(|segment| segment.selected)
                    .map(|index| NodeId::SettingsSegment(id, index as u8))
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        drop(tree);
        let items: Vec<IUnknown> = selected_ids
            .into_iter()
            .map(|id| make_node_unknown(Arc::clone(&self.bridge), id))
            .collect();
        make_unknown_safearray(&items)
    }

    fn CanSelectMultiple(&self) -> Result<BOOL> {
        Ok(BOOL::from(matches!(self.id, NodeId::ProcessTable)))
    }

    fn IsSelectionRequired(&self) -> Result<BOOL> {
        Ok(BOOL::from(matches!(
            self.id,
            NodeId::TabList
                | NodeId::ModeSwitch
                | NodeId::ResourceList
                | NodeId::CpuGraphMode
                | NodeId::PaneTabs
                | NodeId::SettingsNav
                | NodeId::SettingsControl(_)
        )))
    }
}

impl ISelectionItemProvider_Impl for NodeProvider_Impl {
    fn Select(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        match self.id {
            NodeId::TabItem(tab) => self.bridge.dispatch_action(UiaAction::SelectTab(tab)),
            NodeId::ModeItem(mode) => self.bridge.dispatch_action(UiaAction::SelectMode(mode)),
            NodeId::ProcessRow(RowId::Process(key)) => {
                self.bridge.dispatch_action(UiaAction::SelectRow(key))
            }
            NodeId::ResourceItem(idx) => {
                self.bridge.dispatch_action(UiaAction::SelectResource(idx))
            }
            NodeId::CpuGraphModeItem(per_core) => {
                self.bridge.dispatch_action(UiaAction::SetPerCore(per_core))
            }
            NodeId::DiagFinding(idx) => self.bridge.dispatch_action(UiaAction::SelectFinding(idx)),
            NodeId::ListRow(idx) => self.bridge.dispatch_action(UiaAction::SelectListRow(idx)),
            NodeId::PaneTab(idx) => self.select_pane_tab(idx),
            NodeId::SettingsNavItem(section) => {
                self.require_setting_available()?;
                self.bridge
                    .dispatch_action(UiaAction::SelectSettingsSection(section));
            }
            NodeId::SettingsSegment(id, index) => {
                self.require_setting_available()?;
                if !self.bridge.lock_tree().is_enabled(self.id) {
                    return Err(Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32)));
                }
                self.bridge
                    .dispatch_action(UiaAction::SelectSettingSegment(id, index));
            }
            _ => return Err(err_invalid_op()),
        }
        Ok(())
    }

    fn AddToSelection(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        match self.id {
            NodeId::ProcessRow(RowId::Process(key)) => {
                self.bridge.dispatch_action(UiaAction::AddRowSelection(key));
                Ok(())
            }
            NodeId::TabItem(_)
            | NodeId::ModeItem(_)
            | NodeId::ResourceItem(_)
            | NodeId::DiagFinding(_)
            | NodeId::ListRow(_)
            | NodeId::PaneTab(_)
            | NodeId::SettingsNavItem(_)
            | NodeId::SettingsSegment(..)
            | NodeId::CpuGraphModeItem(_) => self.Select(),
            _ => Err(err_invalid_op()),
        }
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        match self.id {
            NodeId::ProcessRow(RowId::Process(key)) => {
                self.bridge
                    .dispatch_action(UiaAction::RemoveRowSelection(key));
                Ok(())
            }
            _ => Err(err_invalid_op()),
        }
    }

    fn IsSelected(&self) -> Result<BOOL> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(BOOL::from(self.bridge.lock_tree().is_selected(self.id)))
    }

    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let container = match self.id {
            NodeId::TabItem(_) => NodeId::TabList,
            NodeId::ModeItem(_) => NodeId::ModeSwitch,
            NodeId::ProcessRow(_) => NodeId::ProcessTable,
            NodeId::ResourceItem(_) => NodeId::ResourceList,
            NodeId::CpuGraphModeItem(_) => NodeId::CpuGraphMode,
            NodeId::DiagFinding(_) => NodeId::DiagFindings,
            NodeId::ListRow(_) => NodeId::ListView,
            NodeId::PaneTab(_) => NodeId::PaneTabs,
            NodeId::SettingsNavItem(_) => NodeId::SettingsNav,
            NodeId::SettingsSegment(id, _) => NodeId::SettingsControl(id),
            _ => return ok_null(),
        };
        Ok(make_node_simple(Arc::clone(&self.bridge), container))
    }
}

impl IGridProvider_Impl for NodeProvider_Impl {
    fn GetItem(&self, row: i32, column: i32) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let Ok(row_idx) = usize::try_from(row) else {
            return Err(err_invalid_op());
        };
        let Ok(col_idx) = usize::try_from(column) else {
            return Err(err_invalid_op());
        };
        let tree = self.bridge.lock_tree();
        let Some(summary) = tree.all_rows.get(row_idx) else {
            return Err(err_invalid_op());
        };
        let row_id = summary.id;
        let Some(header) = tree.headers.get(col_idx) else {
            return Err(err_invalid_op());
        };
        let col = header.column;
        let visible = tree.visible_row(row_id).is_some();
        let is_section = matches!(row_id, RowId::Section(_));
        drop(tree);
        if visible {
            if is_section {
                Ok(make_node_simple(
                    Arc::clone(&self.bridge),
                    NodeId::ProcessRow(row_id),
                ))
            } else {
                Ok(make_node_simple(
                    Arc::clone(&self.bridge),
                    NodeId::ProcessCell(row_id, col),
                ))
            }
        } else {
            Ok(make_virtualized_row_simple(
                Arc::clone(&self.bridge),
                row_id,
            ))
        }
    }

    fn RowCount(&self) -> Result<i32> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(self.bridge.lock_tree().all_rows.len() as i32)
    }

    fn ColumnCount(&self) -> Result<i32> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(self.bridge.lock_tree().headers.len() as i32)
    }
}

impl IGridItemProvider_Impl for NodeProvider_Impl {
    fn Row(&self) -> Result<i32> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::ProcessCell(row_id, _) = self.id else {
            return Err(err_invalid_op());
        };
        let tree = self.bridge.lock_tree();
        let index = tree
            .visible_row(row_id)
            .map(|r| r.row_index)
            .or_else(|| tree.row_summary(row_id).map(|r| r.row_index))
            .ok_or_else(err_not_available)?;
        Ok(index as i32)
    }

    fn Column(&self) -> Result<i32> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::ProcessCell(_, col) = self.id else {
            return Err(err_invalid_op());
        };
        let tree = self.bridge.lock_tree();
        let index = tree
            .header_by_column(col)
            .map(|h| h.col_index)
            .ok_or_else(err_not_available)?;
        Ok(index as i32)
    }

    fn RowSpan(&self) -> Result<i32> {
        Ok(1)
    }

    fn ColumnSpan(&self) -> Result<i32> {
        Ok(1)
    }

    fn ContainingGrid(&self) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(make_node_simple(
            Arc::clone(&self.bridge),
            NodeId::ProcessTable,
        ))
    }
}

impl ITableProvider_Impl for NodeProvider_Impl {
    fn GetRowHeaders(&self) -> Result<*mut SAFEARRAY> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        make_unknown_safearray(&[])
    }

    fn GetColumnHeaders(&self) -> Result<*mut SAFEARRAY> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let cols: Vec<_> = self
            .bridge
            .lock_tree()
            .headers
            .iter()
            .map(|h| h.column)
            .collect();
        let items: Vec<IUnknown> = cols
            .into_iter()
            .map(|col| make_node_unknown(Arc::clone(&self.bridge), NodeId::HeaderItem(col)))
            .collect();
        make_unknown_safearray(&items)
    }

    fn RowOrColumnMajor(&self) -> Result<RowOrColumnMajor> {
        Ok(RowOrColumnMajor_RowMajor)
    }
}

impl ITableItemProvider_Impl for NodeProvider_Impl {
    fn GetRowHeaderItems(&self) -> Result<*mut SAFEARRAY> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        make_unknown_safearray(&[])
    }

    fn GetColumnHeaderItems(&self) -> Result<*mut SAFEARRAY> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::ProcessCell(_, col) = self.id else {
            return make_unknown_safearray(&[]);
        };
        let header = make_node_unknown(Arc::clone(&self.bridge), NodeId::HeaderItem(col));
        make_unknown_safearray(&[header])
    }
}

impl IExpandCollapseProvider_Impl for NodeProvider_Impl {
    fn Expand(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::ProcessRow(RowId::Process(key)) = self.id else {
            return Err(err_invalid_op());
        };
        self.bridge
            .dispatch_action(UiaAction::SetExpanded(key, true));
        Ok(())
    }

    fn Collapse(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::ProcessRow(RowId::Process(key)) = self.id else {
            return Err(err_invalid_op());
        };
        self.bridge
            .dispatch_action(UiaAction::SetExpanded(key, false));
        Ok(())
    }

    fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::ProcessRow(row_id) = self.id else {
            return Err(err_invalid_op());
        };
        Ok(self.bridge.lock_tree().expand_collapse_state(row_id))
    }
}

impl IItemContainerProvider_Impl for NodeProvider_Impl {
    fn FindItemByProperty(
        &self,
        pstartafter: Ref<IRawElementProviderSimple>,
        propertyid: UIA_PROPERTY_ID,
        value: &VARIANT,
    ) -> Result<IRawElementProviderSimple> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let start_after = match pstartafter.as_ref() {
            Some(provider) => extract_row_id(provider),
            None => None,
        };
        let query = if propertyid.0 == 0 {
            PropertyQuery::Any
        } else {
            match propertyid {
                UIA_NamePropertyId => variant_as_bstr(value)
                    .map(PropertyQuery::Name)
                    .unwrap_or(PropertyQuery::Unsupported),
                UIA_AutomationIdPropertyId => variant_as_bstr(value)
                    .map(PropertyQuery::AutomationId)
                    .unwrap_or(PropertyQuery::Unsupported),
                UIA_SelectionItemIsSelectedPropertyId => variant_as_bool(value)
                    .map(PropertyQuery::IsSelected)
                    .unwrap_or(PropertyQuery::Unsupported),
                _ => PropertyQuery::Unsupported,
            }
        };
        let found = self
            .bridge
            .lock_tree()
            .find_row_by_property(start_after, propertyid, &query);
        match found {
            Some((row_id, true)) => Ok(make_node_simple(
                Arc::clone(&self.bridge),
                NodeId::ProcessRow(row_id),
            )),
            Some((row_id, false)) => Ok(make_virtualized_row_simple(
                Arc::clone(&self.bridge),
                row_id,
            )),
            None => ok_null(),
        }
    }
}

impl IInvokeProvider_Impl for NodeProvider_Impl {
    fn Invoke(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        match self.id {
            NodeId::SettingsButton => self.bridge.dispatch_action(UiaAction::OpenSettings),
            NodeId::SettingsBack => self.bridge.dispatch_action(UiaAction::CloseSettings),
            NodeId::SettingsControl(id) => {
                self.require_setting_available()?;
                if !self.setting_kind_is(|kind| matches!(kind, UiaSettingKind::Button)) {
                    return Err(err_invalid_op());
                }
                if !self.bridge.lock_tree().is_enabled(self.id) {
                    return Err(Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32)));
                }
                self.bridge.dispatch_action(UiaAction::InvokeSetting(id));
            }
            NodeId::OverflowButton => self.bridge.dispatch_action(UiaAction::OpenOverflow),
            NodeId::HeaderItem(col) => self.bridge.dispatch_action(UiaAction::SortBy(col)),
            NodeId::DiagFindingButton(idx, kind) => self
                .bridge
                .dispatch_action(UiaAction::InvokeFindingButton(idx, kind)),
            NodeId::DiagResultButton(idx, kind) => self
                .bridge
                .dispatch_action(UiaAction::InvokeResultButton(idx, kind)),
            NodeId::DiagBrowse => self.bridge.dispatch_action(UiaAction::InvokeBrowse),
            NodeId::DiagFind => self.bridge.dispatch_action(UiaAction::InvokeFindPort),
            NodeId::ListButton(idx) => self
                .bridge
                .dispatch_action(UiaAction::InvokeListButton(idx)),
            _ => return Err(err_invalid_op()),
        }
        Ok(())
    }
}

impl IToggleProvider_Impl for NodeProvider_Impl {
    fn Toggle(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::SettingsControl(id) = self.id else {
            return Err(err_invalid_op());
        };
        let tree = self.bridge.lock_tree();
        if !tree.setting_available(self.id) {
            return Err(err_not_available());
        }
        if tree.toggle_state(id).is_none() {
            return Err(err_invalid_op());
        }
        if !tree.is_enabled(self.id) {
            return Err(Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32)));
        }
        drop(tree);
        self.bridge.dispatch_action(UiaAction::Toggle(id));
        Ok(())
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let NodeId::SettingsControl(id) = self.id else {
            return Err(err_invalid_op());
        };
        match self.bridge.lock_tree().toggle_state(id) {
            Some(true) => Ok(ToggleState_On),
            Some(false) => Ok(ToggleState_Off),
            None => Err(err_invalid_op()),
        }
    }
}

impl IValueProvider_Impl for NodeProvider_Impl {
    fn SetValue(&self, _val: &PCWSTR) -> Result<()> {
        Err(err_invalid_op())
    }

    fn Value(&self) -> Result<BSTR> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        Ok(BSTR::from(self.bridge.lock_tree().name(self.id)))
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(BOOL::from(true))
    }
}

/// Provider for an off-viewport row returned by `IItemContainerProvider::FindItemByProperty` or
/// `IGridProvider::GetItem`. Calling `Realize()` scrolls the row into the viewport.
#[implement(IRawElementProviderSimple, IVirtualizedItemProvider)]
pub(crate) struct VirtualizedRowProvider {
    bridge: Arc<UiaBridge>,
    row_id: RowId,
}

impl IRawElementProviderSimple_Impl for VirtualizedRowProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, patternid: UIA_PATTERN_ID) -> Result<IUnknown> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        if patternid == UIA_VirtualizedItemPatternId {
            Ok(<Self as ComObjectInterface<IUnknown>>::as_interface_ref(self).to_owned())
        } else {
            ok_null()
        }
    }

    fn GetPropertyValue(&self, propertyid: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        let tree = self.bridge.lock_tree();
        let Some(summary) = tree.row_summary(self.row_id) else {
            return Err(err_not_available());
        };
        Ok(match propertyid {
            UIA_ControlTypePropertyId => variant_i32(match self.row_id {
                RowId::Process(_) => UIA_DataItemControlTypeId.0,
                RowId::Section(_) => UIA_GroupControlTypeId.0,
            }),
            UIA_NamePropertyId => variant_bstr(&summary.name),
            UIA_AutomationIdPropertyId => variant_bstr(&self.row_id.automation_id()),
            UIA_ProcessIdPropertyId => variant_i32(std::process::id() as i32),
            UIA_FrameworkIdPropertyId => variant_bstr("Win32"),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => variant_bool(true),
            UIA_IsEnabledPropertyId => variant_bool(true),
            UIA_IsOffscreenPropertyId => variant_bool(tree.visible_row(self.row_id).is_none()),
            UIA_SelectionItemIsSelectedPropertyId => variant_bool(summary.selected),
            _ => variant_empty(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        ok_null()
    }
}

impl IVirtualizedItemProvider_Impl for VirtualizedRowProvider_Impl {
    fn Realize(&self) -> Result<()> {
        if !self.bridge.is_alive() {
            return Err(err_not_available());
        }
        self.bridge
            .dispatch_action(UiaAction::RealizeRow(self.row_id));
        // Keep the helper referenced so row runtime ID stays consistent.
        let _ = row_runtime_id(self.row_id);
        Ok(())
    }
}

fn extract_row_id(provider: &IRawElementProviderSimple) -> Option<RowId> {
    if let Ok(node) = ComObject::<NodeProvider>::cast_from(provider) {
        return match node.id {
            NodeId::ProcessRow(row_id) | NodeId::ProcessCell(row_id, _) => Some(row_id),
            _ => None,
        };
    }
    if let Ok(virt) = ComObject::<VirtualizedRowProvider>::cast_from(provider) {
        return Some(virt.row_id);
    }
    None
}
