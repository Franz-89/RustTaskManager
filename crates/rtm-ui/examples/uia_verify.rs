//! Live UI Automation client verifier for `rtm.exe`.
//!
//! Launches `rtm.exe`, connects via `IUIAutomation::ElementFromHandle`, walks the full
//! accessible tree with `FindAll`, verifies expected control types, localized names,
//! bounding rectangles, virtualization (`IItemContainerProvider` + `IVirtualizedItemProvider`),
//! grid/table/selection/expand-collapse patterns, and Performance view elements, then closes
//! the window with `WM_CLOSE`.

#![allow(non_upper_case_globals)]

use std::{
    env,
    path::PathBuf,
    process::Command,
    ptr::null,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        Variant::VARIANT,
    },
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
        IUIAutomationGridItemPattern, IUIAutomationGridPattern, IUIAutomationItemContainerPattern,
        IUIAutomationSelectionItemPattern, IUIAutomationTableItemPattern,
        IUIAutomationTablePattern, IUIAutomationVirtualizedItemPattern, TreeScope_Descendants,
        UIA_ButtonControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
        UIA_EditControlTypeId, UIA_ExpandCollapsePatternId, UIA_GridItemPatternId,
        UIA_GridPatternId, UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId,
        UIA_ItemContainerPatternId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
        UIA_PROPERTY_ID, UIA_SelectionItemPatternId, UIA_StatusBarControlTypeId,
        UIA_TabControlTypeId, UIA_TabItemControlTypeId, UIA_TableItemPatternId, UIA_TablePatternId,
        UIA_TextControlTypeId, UIA_VirtualizedItemPatternId,
    },
};
use windows_core::Result;
use windows_sys::{
    Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, PostMessageW, WM_CLOSE},
    w,
};

fn bstr_string(b: &windows_core::BSTR) -> String {
    String::from_utf16_lossy(b)
}

fn wait_for_window(timeout: Duration) -> Option<windows_sys::Win32::Foundation::HWND> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        // SAFETY: Both pointers are valid (static class name and null window title).
        let hwnd = unsafe { FindWindowW(w!("RustTaskManagerWindow"), null()) };
        if !hwnd.is_null() {
            return Some(hwnd);
        }
        thread::sleep(Duration::from_millis(50));
    }
    None
}

fn find_all_descendants(
    uia: &IUIAutomation,
    root: &IUIAutomationElement,
) -> Result<Vec<IUIAutomationElement>> {
    // SAFETY: Standard UIA client calls on valid COM interfaces.
    unsafe {
        let cond = uia.CreateTrueCondition()?;
        let arr = root.FindAll(TreeScope_Descendants, &cond)?;
        let len = arr.Length()?;
        let mut out = Vec::with_capacity(len.max(0) as usize);
        for i in 0..len {
            out.push(arr.GetElement(i)?);
        }
        Ok(out)
    }
}

struct WindowGuard {
    hwnd: windows_sys::Win32::Foundation::HWND,
    child: std::process::Child,
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            // SAFETY: Sending WM_CLOSE to the live window.
            unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
        }
        let _ = self.child.wait();
    }
}

fn run_verification() -> Result<()> {
    let exe = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/release/rtm.exe"));

    let child = Command::new(&exe)
        .spawn()
        .unwrap_or_else(|e| panic!("failed to launch {}: {e}", exe.display()));

    let hwnd = wait_for_window(Duration::from_secs(10)).expect("rtm window did not appear");
    let _guard = WindowGuard { hwnd, child };
    // Give the sampler time to deliver the initial snapshot and paint.
    thread::sleep(Duration::from_millis(1200));

    // SAFETY: Initialize MTA COM for UIA client queries on this test thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _ = hr.ok();

    let result = (|| -> Result<()> {
        // SAFETY: Creating the standard system CUIAutomation COM object.
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
        // SAFETY: `hwnd` is the live rtm window.
        let root = unsafe { uia.ElementFromHandle(HWND(hwnd))? };
        // SAFETY: Valid UIA root element.
        unsafe {
            println!(
                "Root: name={:?} ct={} provider={:?}",
                bstr_string(&root.CurrentName()?),
                root.CurrentControlType()?.0,
                bstr_string(&root.CurrentProviderDescription()?),
            );
        }

        let mut win_rect = windows_sys::Win32::Foundation::RECT::default();
        // SAFETY: `hwnd` is live and `win_rect` is writable.
        unsafe { GetWindowRect(hwnd, &mut win_rect) };

        // Verify ControlViewWalker direct children order: Tabs -> Search -> More options -> View mode -> Processes -> StatusBar.
        // SAFETY: Valid UIA interfaces.
        let root_children_ids: Vec<String> = unsafe {
            let walker = uia.ControlViewWalker()?;
            let mut ids = Vec::new();
            let mut cur = walker.GetFirstChildElement(&root);
            while let Ok(el) = cur {
                let aid = bstr_string(&el.CurrentAutomationId()?);
                if !aid.is_empty() {
                    ids.push(aid);
                }
                cur = walker.GetNextSiblingElement(&el);
            }
            ids
        };
        println!("Root control children order: {root_children_ids:?}");
        assert_eq!(
            root_children_ids,
            vec![
                "TabList",
                "SearchBox",
                "OverflowButton",
                "ModeSwitch",
                "ProcessTable",
                "StatusBar",
            ],
            "native Search EDIT must be positioned in tree order between TabList and OverflowButton"
        );

        let elements = find_all_descendants(&uia, &root)?;
        println!("Processes tab descendants: {}", elements.len());
        if elements.len() < 10 {
            // SAFETY: Valid UIA interfaces.
            unsafe {
                let raw_walker = uia.RawViewWalker()?;
                let mut child = raw_walker.GetFirstChildElement(&root);
                println!("RawViewWalker children of root:");
                while let Ok(el) = child {
                    println!(
                        "  raw child: ct={} name={:?} auto_id={:?} provider={:?}",
                        el.CurrentControlType()?.0,
                        bstr_string(&el.CurrentName()?),
                        bstr_string(&el.CurrentAutomationId()?),
                        bstr_string(&el.CurrentProviderDescription()?),
                    );
                    child = raw_walker.GetNextSiblingElement(&el);
                }
                let ctrl_walker = uia.ControlViewWalker()?;
                let mut child = ctrl_walker.GetFirstChildElement(&root);
                println!("ControlViewWalker children of root:");
                while let Ok(el) = child {
                    println!(
                        "  ctrl child: ct={} name={:?} auto_id={:?}",
                        el.CurrentControlType()?.0,
                        bstr_string(&el.CurrentName()?),
                        bstr_string(&el.CurrentAutomationId()?),
                    );
                    child = ctrl_walker.GetNextSiblingElement(&el);
                }
            }
        }

        let mut tabs = Vec::new();
        let mut tab_items = Vec::new();
        let mut edits = Vec::new();
        let mut buttons = Vec::new();
        let mut grids = Vec::new();
        let mut headers = Vec::new();
        let mut header_items = Vec::new();
        let mut data_items = Vec::new();
        let mut cells = Vec::new();
        let mut status_bars = Vec::new();

        for el in &elements {
            // SAFETY: Valid UIA element returned by FindAll.
            let (ct, name, rect) = unsafe {
                (
                    el.CurrentControlType()?,
                    bstr_string(&el.CurrentName()?),
                    el.CurrentBoundingRectangle()?,
                )
            };
            match ct {
                UIA_TabControlTypeId => tabs.push((name, el.clone())),
                UIA_TabItemControlTypeId => tab_items.push((name, rect, el.clone())),
                UIA_EditControlTypeId => edits.push((name, rect, el.clone())),
                UIA_ButtonControlTypeId => buttons.push((name, el.clone())),
                UIA_DataGridControlTypeId => grids.push((name, rect, el.clone())),
                UIA_HeaderControlTypeId => headers.push((name, el.clone())),
                UIA_HeaderItemControlTypeId => header_items.push((name, el.clone())),
                UIA_DataItemControlTypeId => data_items.push((name, rect, el.clone())),
                UIA_TextControlTypeId => cells.push((name, el.clone())),
                UIA_StatusBarControlTypeId => status_bars.push((name, rect, el.clone())),
                _ => {}
            }
        }

        // Verify Tab list + Mode switch.
        assert!(
            tabs.len() >= 2,
            "expected TabList and ModeSwitch, got {}",
            tabs.len()
        );
        let tab_names: Vec<&str> = tab_items.iter().map(|(n, _, _)| n.as_str()).collect();
        println!("TabItems: {tab_names:?}");
        assert!(tab_names.contains(&"Processes"), "missing Processes tab");
        assert!(
            tab_names.contains(&"Performance"),
            "missing Performance tab"
        );
        assert!(tab_names.contains(&"App"), "missing App mode");
        assert!(tab_names.contains(&"Tree"), "missing Tree mode");
        assert!(tab_names.contains(&"List"), "missing List mode");

        // Verify native search EDIT is part of the tree.
        let edit_names: Vec<&str> = edits.iter().map(|(n, _, _)| n.as_str()).collect();
        println!("Edits: {edit_names:?}");
        assert!(
            !edits.is_empty(),
            "native Search EDIT not found in UIA tree"
        );
        assert!(
            edit_names.iter().any(|n| n.contains("Search")),
            "expected Search edit to expose localized name, got {edit_names:?}"
        );

        // Verify overflow button and status bar.
        assert!(
            buttons.iter().any(|(n, _)| n == "More options"),
            "missing More options button"
        );
        assert_eq!(status_bars.len(), 1, "expected 1 StatusBar");
        let (status_name, status_rect, _) = &status_bars[0];
        println!(
            "StatusBar: {status_name:?} rect=({},{},{},{})",
            status_rect.left, status_rect.top, status_rect.right, status_rect.bottom
        );
        assert!(
            !status_name.is_empty(),
            "StatusBar text should not be empty"
        );
        assert!(status_rect.right > status_rect.left && status_rect.bottom > status_rect.top);
        assert!(status_rect.left >= win_rect.left && status_rect.right <= win_rect.right);

        // Verify DataGrid, GridPattern, TablePattern, virtualization, and cell patterns.
        assert_eq!(grids.len(), 1, "expected 1 DataGrid");
        let (_, _, grid_el) = &grids[0];
        // SAFETY: Querying supported patterns on our DataGrid element.
        let (row_count, col_count) = unsafe {
            let gp: IUIAutomationGridPattern = grid_el.GetCurrentPatternAs(UIA_GridPatternId)?;
            let tp: IUIAutomationTablePattern = grid_el.GetCurrentPatternAs(UIA_TablePatternId)?;
            let col_headers = tp.GetCurrentColumnHeaders()?;
            assert!(
                col_headers.Length()? >= 5,
                "expected at least 5 column headers"
            );
            (gp.CurrentRowCount()?, gp.CurrentColumnCount()?)
        };
        println!(
            "DataGrid: total rows={row_count}, visible DataItems={}, cols={col_count}, headers={}, cells={}",
            data_items.len(),
            header_items.len(),
            cells.len()
        );
        assert!(row_count > 0, "expected rows in process table");
        assert!(col_count >= 5, "expected at least 5 columns");
        assert!(!data_items.is_empty(), "expected visible DataItem rows");
        assert!(
            (data_items.len() as i32) <= row_count,
            "visible rows must not exceed total rows"
        );

        // Verify at least one DataItem supports SelectionItem, and check ExpandCollapse if present.
        let mut expandable_count = 0usize;
        for (_, _, row_el) in &data_items {
            // SAFETY: Valid DataItem element.
            unsafe {
                let sip: IUIAutomationSelectionItemPattern =
                    row_el.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
                let _ = sip.CurrentIsSelected()?;
                if let Ok(ecp) = row_el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                ) {
                    let _ = ecp.CurrentExpandCollapseState()?;
                    expandable_count += 1;
                }
            }
        }
        println!("Expandable visible rows: {expandable_count}");

        // Verify GridItem + TableItem on cells.
        assert!(!cells.is_empty(), "expected cell Text elements");
        let (_, cell_el) = &cells[0];
        // SAFETY: Valid cell element.
        unsafe {
            let gip: IUIAutomationGridItemPattern =
                cell_el.GetCurrentPatternAs(UIA_GridItemPatternId)?;
            let tip: IUIAutomationTableItemPattern =
                cell_el.GetCurrentPatternAs(UIA_TableItemPatternId)?;
            assert!(gip.CurrentRow()? >= 0);
            assert!(gip.CurrentColumn()? >= 0);
            assert_eq!(tip.GetCurrentColumnHeaderItems()?.Length()?, 1);
        }

        // Verify ItemContainer + VirtualizedItem on an offscreen row if row_count > visible rows.
        if row_count > data_items.len() as i32 + 2 {
            // SAFETY: Valid DataGrid supporting ItemContainerPattern.
            unsafe {
                let icp: IUIAutomationItemContainerPattern =
                    grid_el.GetCurrentPatternAs(UIA_ItemContainerPatternId)?;
                let mut cursor: Option<IUIAutomationElement> = None;
                let mut realized_any = false;
                for _ in 0..row_count {
                    let found = icp.FindItemByProperty(
                        cursor.as_ref(),
                        UIA_PROPERTY_ID(0),
                        &VARIANT::default(),
                    )?;
                    if let Ok(vp) = found
                        .GetCurrentPatternAs::<IUIAutomationVirtualizedItemPattern>(
                            UIA_VirtualizedItemPatternId,
                        )
                    {
                        let vname = bstr_string(&found.CurrentName()?);
                        println!("Found virtualized offscreen row: {vname:?} -> calling Realize()");
                        vp.Realize()?;
                        realized_any = true;
                        break;
                    }
                    cursor = Some(found);
                }
                assert!(
                    realized_any,
                    "expected at least one offscreen virtualized row"
                );
            }
        }

        // Switch to Performance tab via UIA SelectionItemPattern and verify List/ListItem + Text figures.
        let perf_tab = tab_items
            .iter()
            .find(|(n, _, _)| n == "Performance")
            .map(|(_, _, el)| el.clone())
            .expect("Performance tab missing");
        // SAFETY: Valid TabItem supporting SelectionItemPattern.
        unsafe {
            let sip: IUIAutomationSelectionItemPattern =
                perf_tab.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
            sip.Select()?;
        }
        thread::sleep(Duration::from_millis(300));

        let perf_elements = find_all_descendants(&uia, &root)?;
        let mut lists = Vec::new();
        let mut list_items = Vec::new();
        let mut perf_texts = Vec::new();
        for el in &perf_elements {
            // SAFETY: Valid UIA element.
            let (ct, name) = unsafe { (el.CurrentControlType()?, bstr_string(&el.CurrentName()?)) };
            match ct {
                UIA_ListControlTypeId => lists.push(name),
                UIA_ListItemControlTypeId => list_items.push(name),
                UIA_TextControlTypeId => perf_texts.push(name),
                _ => {}
            }
        }
        println!("Performance Lists: {lists:?}");
        println!("Performance ListItems: {list_items:?}");
        println!("Performance Text figures: {perf_texts:?}");
        assert!(!lists.is_empty(), "expected Performance resource List");
        assert!(
            list_items.len() >= 2,
            "expected at least CPU and Memory ListItems"
        );
        assert!(
            list_items.iter().any(|n| n.starts_with("CPU")),
            "expected CPU resource item"
        );
        assert!(
            list_items.iter().any(|n| n.starts_with("Memory")),
            "expected Memory resource item"
        );
        assert!(
            perf_texts.len() >= 4,
            "expected Performance detail Text figures, got {}",
            perf_texts.len()
        );

        // Switch back to Processes tab so saved settings stay on the default tab.
        let proc_tab = tab_items
            .iter()
            .find(|(n, _, _)| n == "Processes")
            .map(|(_, _, el)| el.clone())
            .expect("Processes tab missing");
        // SAFETY: Valid TabItem supporting SelectionItemPattern.
        unsafe {
            let sip: IUIAutomationSelectionItemPattern =
                proc_tab.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
            sip.Select()?;
        }
        thread::sleep(Duration::from_millis(200));

        println!("UIA verification PASSED!");
        Ok(())
    })();

    // SAFETY: Matches CoInitializeEx on this thread.
    unsafe { CoUninitialize() };

    result
}

fn main() {
    if let Err(err) = run_verification() {
        eprintln!("UIA verification FAILED: {err}");
        std::process::exit(1);
    }
}
