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
        IUIAutomationGridItemPattern, IUIAutomationGridPattern, IUIAutomationInvokePattern,
        IUIAutomationItemContainerPattern, IUIAutomationSelectionItemPattern,
        IUIAutomationTableItemPattern, IUIAutomationTablePattern, IUIAutomationTogglePattern,
        IUIAutomationVirtualizedItemPattern, TreeScope_Descendants, UIA_ButtonControlTypeId,
        UIA_DataGridControlTypeId, UIA_DataItemControlTypeId, UIA_EditControlTypeId,
        UIA_ExpandCollapsePatternId, UIA_GridItemPatternId, UIA_GridPatternId,
        UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId, UIA_InvokePatternId,
        UIA_ItemContainerPatternId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
        UIA_PROPERTY_ID, UIA_RadioButtonControlTypeId, UIA_SelectionItemPatternId,
        UIA_StatusBarControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
        UIA_TableItemPatternId, UIA_TablePatternId, UIA_TextControlTypeId, UIA_TogglePatternId,
        UIA_VirtualizedItemPatternId,
    },
};
use windows_core::Result;
use windows_sys::{
    Win32::UI::{
        Input::KeyboardAndMouse::VK_RETURN,
        WindowsAndMessaging::{
            FindWindowW, GetWindowRect, GetWindowThreadProcessId, IsWindow, PostMessageW, WM_CLOSE,
            WM_KEYDOWN, WM_KEYUP,
        },
    },
    w,
};

fn bstr_string(b: &windows_core::BSTR) -> String {
    String::from_utf16_lossy(b)
}

/// Whether `hwnd` is a live window that belongs to process `pid`.
fn owned_by(hwnd: windows_sys::Win32::Foundation::HWND, pid: u32) -> bool {
    let mut owner = 0_u32;
    // SAFETY: IsWindow accepts any handle; the output is a writable u32.
    unsafe {
        IsWindow(hwnd) != 0 && GetWindowThreadProcessId(hwnd, &mut owner) != 0 && owner == pid
    }
}

/// Finds the window of the child this program started; a window of any other process (for
/// example the user's own rtm) is never used.
fn wait_for_window(pid: u32, timeout: Duration) -> Option<windows_sys::Win32::Foundation::HWND> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        // SAFETY: Both pointers are valid (static class name and null window title).
        let hwnd = unsafe { FindWindowW(w!("RustTaskManagerWindow"), null()) };
        if !hwnd.is_null() && owned_by(hwnd, pid) {
            return Some(hwnd);
        }
        thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Posts a key press to the child's window after checking that it is still that window.
fn post_key(hwnd: windows_sys::Win32::Foundation::HWND, pid: u32, key: u16) {
    assert!(
        owned_by(hwnd, pid),
        "the window no longer belongs to the child"
    );
    // SAFETY: The handle was just verified; only integers are posted.
    unsafe {
        PostMessageW(hwnd, WM_KEYDOWN, key as usize, 0);
        PostMessageW(hwnd, WM_KEYUP, key as usize, 0);
    }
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
        if !self.hwnd.is_null() && owned_by(self.hwnd, self.child.id()) {
            // SAFETY: The window was just verified to belong to the child.
            unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
        } else {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn run_verification() -> Result<()> {
    let exe = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/release/rtm.exe"));

    // The child gets its own, empty %APPDATA%: the user's settings are neither read nor changed.
    let appdata = env::temp_dir().join(format!("rtm-uia-verify-{}", std::process::id()));
    std::fs::create_dir_all(&appdata).expect("create the isolated APPDATA");
    // "Not now" on the install card, so that a copy outside Program Files shows the usual tree.
    let settings_dir = appdata.join("RustTaskManager");
    std::fs::create_dir_all(&settings_dir).expect("create the isolated settings folder");
    std::fs::write(
        settings_dir.join("settings.ini"),
        format!(
            "[integration]\ninstall_dismissed={}\n",
            env!("CARGO_PKG_VERSION")
        ),
    )
    .expect("write the isolated settings");
    let child = Command::new(&exe)
        .env("APPDATA", &appdata)
        .spawn()
        .unwrap_or_else(|e| panic!("failed to launch {}: {e}", exe.display()));
    let pid = child.id();

    let Some(hwnd) = wait_for_window(pid, Duration::from_secs(10)) else {
        let mut child = child;
        let _ = child.kill();
        let _ = child.wait();
        panic!("rtm window did not appear");
    };
    // The release profile aborts on panic (no unwinding, so no Drop): close the child by its
    // PID from a panic hook, so that a failed check never leaves a window behind.
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("{info}");
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .output();
    }));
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
                "SettingsButton",
                "OverflowButton",
                "ModeSwitch",
                "ProcessTable",
                "StatusBar",
            ],
            "native Search EDIT must be positioned in tree order between TabList and SettingsButton"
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
        // The interface follows the Windows display language: expect English or Italian names.
        let italian = tab_names.contains(&"Processi");
        let pick = |english: &'static str, italian_text: &'static str| {
            if italian { italian_text } else { english }
        };
        let (processes_name, performance_name) = (
            pick("Processes", "Processi"),
            pick("Performance", "Prestazioni"),
        );
        assert!(tab_names.contains(&processes_name), "missing Processes tab");
        assert!(
            tab_names.contains(&performance_name),
            "missing Performance tab"
        );
        assert!(tab_names.contains(&"App"), "missing App mode");
        assert!(
            tab_names.contains(&pick("Tree", "Albero")),
            "missing Tree mode"
        );
        assert!(
            tab_names.contains(&pick("List", "Elenco")),
            "missing List mode"
        );

        // Verify native search EDIT is part of the tree.
        let edit_names: Vec<&str> = edits.iter().map(|(n, _, _)| n.as_str()).collect();
        println!("Edits: {edit_names:?}");
        assert!(
            !edits.is_empty(),
            "native Search EDIT not found in UIA tree"
        );
        assert!(
            edit_names
                .iter()
                .any(|n| n.contains(pick("Search", "Cerca"))),
            "expected Search edit to expose localized name, got {edit_names:?}"
        );

        // Verify overflow button and status bar.
        assert!(
            buttons
                .iter()
                .any(|(n, _)| n == pick("More options", "Altre opzioni")),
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
            .find(|(n, _, _)| n == performance_name)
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
            list_items
                .iter()
                .any(|n| n.starts_with(pick("Memory", "Memoria"))),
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
            .find(|(n, _, _)| n == processes_name)
            .map(|(_, _, el)| el.clone())
            .expect("Processes tab missing");
        // SAFETY: Valid TabItem supporting SelectionItemPattern.
        unsafe {
            let sip: IUIAutomationSelectionItemPattern =
                proc_tab.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
            sip.Select()?;
        }
        thread::sleep(Duration::from_millis(200));

        verify_details_pane(&uia, &root, hwnd, pid, &data_items)?;
        verify_settings_page(&uia, &root)?;

        println!("UIA verification PASSED!");
        Ok(())
    })();

    // SAFETY: Matches CoInitializeEx on this thread.
    unsafe { CoUninitialize() };

    result
}

/// Opens the details pane for our own rtm process and checks that its sub-tabs, General
/// fields and Modules rows are in the accessibility tree.
fn verify_details_pane(
    uia: &IUIAutomation,
    root: &IUIAutomationElement,
    hwnd: windows_sys::Win32::Foundation::HWND,
    pid: u32,
    data_items: &[(
        String,
        windows::Win32::Foundation::RECT,
        IUIAutomationElement,
    )],
) -> Result<()> {
    // Prefer our own process: its modules can always be read.
    let (name, _, row) = data_items
        .iter()
        .find(|(n, _, _)| n.contains("rtm") || n.contains("RustTaskManager"))
        .or_else(|| data_items.first())
        .expect("a process row");
    println!("Details pane target row: {name:?}");
    // SAFETY: Valid DataItem supporting SelectionItemPattern.
    unsafe {
        let sip: IUIAutomationSelectionItemPattern =
            row.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
        sip.Select()?;
    }
    thread::sleep(Duration::from_millis(200));
    post_key(hwnd, pid, VK_RETURN);
    thread::sleep(Duration::from_millis(1500));

    let find = |automation_prefix: &str| -> Result<Vec<(String, i32, IUIAutomationElement)>> {
        let mut found = Vec::new();
        for el in find_all_descendants(uia, root)? {
            // SAFETY: Valid UIA element returned by FindAll.
            let (id, name, ct) = unsafe {
                (
                    bstr_string(&el.CurrentAutomationId()?),
                    bstr_string(&el.CurrentName()?),
                    el.CurrentControlType()?.0,
                )
            };
            if id.starts_with(automation_prefix) {
                found.push((name, ct, el));
            }
        }
        Ok(found)
    };

    // The pane sits between the process table and the status bar.
    // SAFETY: Valid UIA interfaces.
    let ids: Vec<String> = unsafe {
        let walker = uia.ControlViewWalker()?;
        let mut ids = Vec::new();
        let mut cur = walker.GetFirstChildElement(root);
        while let Ok(el) = cur {
            ids.push(bstr_string(&el.CurrentAutomationId()?));
            cur = walker.GetNextSiblingElement(&el);
        }
        ids
    };
    println!("Root children with the pane open: {ids:?}");
    let table = ids.iter().position(|id| id == "ProcessTable");
    let pane = ids.iter().position(|id| id == "DetailsPane");
    let status = ids.iter().position(|id| id == "StatusBar");
    assert!(
        matches!((table, pane, status), (Some(t), Some(p), Some(s)) if t < p && p < s),
        "DetailsPane must sit between ProcessTable and StatusBar"
    );

    let tabs = find("DetailsTab_")?;
    let tab_names: Vec<&str> = tabs.iter().map(|(n, _, _)| n.as_str()).collect();
    println!("Details sub-tabs: {tab_names:?}");
    assert_eq!(tab_names.len(), 3, "General, Network and Modules sub-tabs");
    assert!(
        tabs.iter()
            .all(|(_, ct, _)| *ct == UIA_TabItemControlTypeId.0)
    );

    let fields = find("DetailsField_")?;
    let field_names: Vec<&str> = fields.iter().map(|(n, _, _)| n.as_str()).collect();
    println!("Details fields: {field_names:?}");
    assert!(
        fields
            .iter()
            .all(|(_, ct, _)| *ct == UIA_TextControlTypeId.0)
    );
    assert!(
        fields.iter().all(|(n, _, _)| n.contains(": ")),
        "every field reads \"label: value\""
    );
    // Fields 0, 1 and 2 are the image path, the command line and the working directory; a
    // child inherits this program's current directory.
    let cwd = env::current_dir().expect("current directory");
    let cwd = cwd.display().to_string();
    assert!(
        fields.len() > 3 && fields[0].0.to_lowercase().contains(".exe"),
        "image path field first"
    );
    assert!(
        fields[2].0.ends_with(cwd.trim_end_matches('\\')),
        "working directory field is {:?}, expected it to end with {cwd:?}",
        fields[2].0
    );

    // Select the Modules sub-tab through its SelectionItem pattern.
    let modules = &tabs[2];
    // SAFETY: Valid TabItem supporting SelectionItemPattern.
    unsafe {
        let sip: IUIAutomationSelectionItemPattern =
            modules.2.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
        sip.Select()?;
    }
    thread::sleep(Duration::from_millis(1500));
    let lists = find("DetailsList")?;
    assert_eq!(lists.len(), 1, "expected the Modules list");
    assert_eq!(lists[0].0, tabs[2].0, "the list is named after its sub-tab");
    assert_eq!(lists[0].1, UIA_ListControlTypeId.0);
    let rows = find("DetailsRow_")?;
    println!(
        "Modules rows: {} (first: {:?})",
        rows.len(),
        rows.first().map(|r| &r.0)
    );
    assert!(
        rows.iter()
            .all(|(_, ct, _)| *ct == UIA_ListItemControlTypeId.0)
    );
    if name.contains("rtm") || name.contains("RustTaskManager") {
        assert!(!rows.is_empty(), "expected module rows for the rtm process");
        assert!(
            rows[0].0.contains(": ") && rows[0].0.to_lowercase().contains(".exe"),
            "row names list column: value pairs"
        );
    }
    assert!(
        find("DetailsField_")?.is_empty(),
        "General fields leave the tree on the Modules tab"
    );
    Ok(())
}

/// Finds the elements whose automation id starts with `prefix`, with their name and type.
fn find_by_id(
    uia: &IUIAutomation,
    root: &IUIAutomationElement,
    prefix: &str,
) -> Result<Vec<(String, i32, IUIAutomationElement)>> {
    let mut found = Vec::new();
    for el in find_all_descendants(uia, root)? {
        // SAFETY: Valid UIA element returned by FindAll.
        let (id, name, ct) = unsafe {
            (
                bstr_string(&el.CurrentAutomationId()?),
                bstr_string(&el.CurrentName()?),
                el.CurrentControlType()?.0,
            )
        };
        if id.starts_with(prefix) {
            found.push((name, ct, el));
        }
    }
    Ok(found)
}

/// The one element with exactly this automation id.
fn find_exact(
    uia: &IUIAutomation,
    root: &IUIAutomationElement,
    automation_id: &str,
) -> Result<IUIAutomationElement> {
    for el in find_all_descendants(uia, root)? {
        // SAFETY: Valid UIA element returned by FindAll.
        if unsafe { bstr_string(&el.CurrentAutomationId()?) } == automation_id {
            return Ok(el);
        }
    }
    panic!("no element with automation id {automation_id:?}");
}

/// Opens the Settings page through the gear's Invoke pattern and checks its sections, the
/// Toggle pattern, the help text and the theme choice; then leaves through the Back button.
fn verify_settings_page(uia: &IUIAutomation, root: &IUIAutomationElement) -> Result<()> {
    let gear = find_exact(uia, root, "SettingsButton")?;
    // SAFETY: The gear supports the Invoke pattern.
    unsafe {
        let invoke: IUIAutomationInvokePattern = gear.GetCurrentPatternAs(UIA_InvokePatternId)?;
        invoke.Invoke()?;
    }
    thread::sleep(Duration::from_millis(600));

    let nav = find_by_id(uia, root, "SettingsNav_")?;
    let nav_names: Vec<&str> = nav.iter().map(|(n, _, _)| n.as_str()).collect();
    println!("Settings sections: {nav_names:?}");
    assert_eq!(nav.len(), 6, "six sections in the navigation");
    assert!(
        nav.iter()
            .all(|(_, ct, _)| *ct == UIA_ListItemControlTypeId.0)
    );
    // SAFETY: Navigation items support the SelectionItem pattern.
    unsafe {
        let item: IUIAutomationSelectionItemPattern =
            nav[0].2.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
        assert!(
            item.CurrentIsSelected()?.as_bool(),
            "first section starts selected"
        );
    }

    let toggle_el = find_exact(uia, root, "Setting_AlwaysOnTop")?;
    // SAFETY: A toggle row supports the Toggle pattern and has a help text.
    unsafe {
        assert_eq!(toggle_el.CurrentControlType()?, UIA_ButtonControlTypeId);
        let help = bstr_string(&toggle_el.CurrentHelpText()?);
        println!(
            "AlwaysOnTop: name={:?} help={help:?}",
            bstr_string(&toggle_el.CurrentName()?)
        );
        assert!(!help.trim().is_empty(), "AlwaysOnTop has a help text");
        let toggle: IUIAutomationTogglePattern =
            toggle_el.GetCurrentPatternAs(UIA_TogglePatternId)?;
        let before = toggle.CurrentToggleState()?;
        toggle.Toggle()?;
        thread::sleep(Duration::from_millis(500));
        let after = toggle.CurrentToggleState()?;
        println!("AlwaysOnTop toggle: {} -> {}", before.0, after.0);
        assert_ne!(before, after, "Toggle() changes the toggle state");
        // Put it back as it was.
        toggle.Toggle()?;
        thread::sleep(Duration::from_millis(500));
        assert_eq!(toggle.CurrentToggleState()?, before, "toggled back");
    }

    let themes = find_by_id(uia, root, "Setting_Theme_")?;
    let theme_names: Vec<&str> = themes.iter().map(|(n, _, _)| n.as_str()).collect();
    println!("Theme segments: {theme_names:?}");
    assert_eq!(themes.len(), 3, "System, Light and Dark");
    assert!(
        themes
            .iter()
            .all(|(_, ct, _)| *ct == UIA_RadioButtonControlTypeId.0)
    );
    // SAFETY: Radio segments support the SelectionItem pattern.
    unsafe {
        let selected = themes
            .iter()
            .filter(|(_, _, el)| {
                el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                    UIA_SelectionItemPatternId,
                )
                .and_then(|pattern| pattern.CurrentIsSelected())
                .is_ok_and(|selected| selected.as_bool())
            })
            .count();
        assert_eq!(selected, 1, "exactly one theme is selected");
    }

    let back = find_exact(uia, root, "SettingsBack")?;
    // SAFETY: The Back button supports the Invoke pattern.
    unsafe {
        let invoke: IUIAutomationInvokePattern = back.GetCurrentPatternAs(UIA_InvokePatternId)?;
        invoke.Invoke()?;
    }
    thread::sleep(Duration::from_millis(600));
    assert!(
        find_by_id(uia, root, "SettingsNav_")?.is_empty(),
        "Back leaves the Settings page"
    );
    Ok(())
}

fn main() {
    if let Err(err) = run_verification() {
        eprintln!("UIA verification FAILED: {err}");
        std::process::exit(1);
    }
}
