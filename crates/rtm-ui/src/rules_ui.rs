//! Persistent rules in the UI: the text that describes a rule, the confirmation that
//! creates one from a running process, and the "Rules…" dialog (a list with check
//! boxes and a Remove button, built from native controls).

use crate::{
    actions_ui::Ui,
    strings::{Key, Language, wide},
};
use rtm_core::{
    actions::Priority,
    rules::{Rule, RuleSet},
};
use std::{cell::RefCell, io, ptr::null};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, WindowsAndMessaging::*},
    },
    w,
};

pub(crate) fn priority_key(priority: Priority) -> Key {
    match priority {
        Priority::Idle => Key::PriorityIdle,
        Priority::BelowNormal => Key::PriorityBelowNormal,
        Priority::Normal => Key::PriorityNormal,
        Priority::AboveNormal => Key::PriorityAboveNormal,
        Priority::High => Key::PriorityHigh,
        Priority::Realtime => Key::PriorityRealtime,
    }
}

/// The processors of a mask as ranges: `0-3, 6`.
pub(crate) fn format_mask(mask: u64) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cpu = 0;
    while cpu < 64 {
        if mask & (1 << cpu) == 0 {
            cpu += 1;
            continue;
        }
        let start = cpu;
        while cpu + 1 < 64 && mask & (1 << (cpu + 1)) != 0 {
            cpu += 1;
        }
        parts.push(if start == cpu {
            start.to_string()
        } else {
            format!("{start}-{cpu}")
        });
        cpu += 1;
    }
    parts.join(", ")
}

/// `Priority: High · Affinity: 0-3 · Efficiency mode: on`.
pub(crate) fn settings_text(rule: &Rule, language: Language) -> String {
    let mut parts = Vec::new();
    if let Some(priority) = rule.priority {
        parts.push(format!(
            "{}: {}",
            language.get(Key::RuleSettingPriority),
            language.get(priority_key(priority))
        ));
    }
    if let Some(mask) = rule.affinity {
        parts.push(format!(
            "{}: {}",
            language.get(Key::RuleSettingAffinity),
            format_mask(mask)
        ));
    }
    if let Some(on) = rule.efficiency_mode {
        parts.push(format!(
            "{}: {}",
            language.get(Key::RuleSettingEfficiency),
            language.get(if on { Key::RuleOn } else { Key::RuleOff })
        ));
    }
    parts.join(" · ")
}

/// The program a rule is for: its full path, or the image name.
pub(crate) fn target_text(rule: &Rule) -> String {
    rule.path.as_ref().map_or_else(
        || rule.image_name.to_string(),
        |path| path.display().to_string(),
    )
}

/// The body of the confirmation that creates a rule.
pub(crate) fn confirmation_body(rule: &Rule, language: Language) -> String {
    format!(
        "{}\n\n{}",
        language
            .get(Key::RuleConfirmBody)
            .replace("{name}", &rule.image_name),
        settings_text(rule, language).replace(" · ", "\n")
    )
}

/// Asks whether to remember the rule. The check box limits it to the exact path when
/// there is one. Returns the rule to store.
pub(crate) fn confirm_rule(
    ui: &Ui,
    mut rule: Rule,
    path: Option<std::path::PathBuf>,
) -> Option<Rule> {
    let language = ui.language;
    let heading = language
        .get(Key::RuleConfirmTitle)
        .replace("{name}", &rule.image_name);
    let (confirmed, only_path) = ui.dialog(
        &heading,
        &confirmation_body(&rule, language),
        Some(Key::RuleRememberButton),
        path.is_some().then_some(Key::RuleOnlyThisPath),
        false,
    );
    if !confirmed {
        return None;
    }
    rule.path = if only_path { path } else { None };
    Some(rule)
}

// --- the Rules dialog --------------------------------------------------------------------

const LIST: i32 = 100;
const REMOVE: i32 = 101;
const TEMPLATE_UNITS: usize = 80;
const TITLE_START: usize = 11;

struct RulesDialog {
    language: Language,
    rules: Vec<Rule>,
    error: Option<io::Error>,
}

/// Shows the rules. Returns the edited set when the user pressed OK.
pub(crate) fn edit_rules(ui: &Ui, set: &RuleSet) -> io::Result<Option<RuleSet>> {
    #[repr(align(4))]
    struct Aligned([u16; TEMPLATE_UNITS]);

    let state = RefCell::new(RulesDialog {
        language: ui.language,
        rules: set.rules().to_vec(),
        error: None,
    });
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_CENTER as u32 | DS_MODALFRAME as u32;
    let mut template = Aligned([0; TEMPLATE_UNITS]);
    template.0[..TITLE_START].copy_from_slice(&[
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0,
        0,
        0,
        360,
        190,
        0,
        0,
    ]);
    let title = ui.language.get(Key::RulesTitle);
    let capacity = TEMPLATE_UNITS - TITLE_START - 1;
    for (unit, character) in template.0[TITLE_START..TITLE_START + capacity]
        .iter_mut()
        .zip(title.encode_utf16())
    {
        *unit = character;
    }
    // SAFETY: The template is DWORD-aligned and terminated by its zero title end. The
    // state outlives the synchronous call and is only reached through its RefCell.
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            template.0.as_ptr().cast(),
            ui.hwnd,
            Some(rules_proc),
            (&state as *const RefCell<RulesDialog>) as LPARAM,
        )
    };
    let state = state.into_inner();
    if let Some(error) = state.error {
        return Err(error);
    }
    match result {
        -1 => Err(io::Error::last_os_error()),
        value if value == IDOK as isize => {
            let mut set = RuleSet::new();
            for rule in state.rules {
                set.upsert(rule);
            }
            Ok(Some(set))
        }
        _ => Ok(None),
    }
}

fn with_state<T>(hwnd: HWND, f: impl FnOnce(&mut RulesDialog) -> T) -> Option<T> {
    // SAFETY: The only nonzero user data of this dialog is the pointer to the
    // RefCell that outlives the modal call.
    let cell = unsafe {
        (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<RulesDialog>).as_ref()?
    };
    let mut state = cell.try_borrow_mut().ok()?;
    Some(f(&mut state))
}

unsafe extern "system" fn rules_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: No RefCell borrow is held across a Win32 call below, because each call
    // can send messages back into this procedure.
    unsafe {
        match message {
            WM_INITDIALOG => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, lparam);
                if let Some((language, rules)) =
                    with_state(hwnd, |state| (state.language, state.rules.clone()))
                    && let Err(error) = populate(hwnd, language, &rules)
                {
                    with_state(hwnd, |state| state.error = Some(error));
                    EndDialog(hwnd, -2);
                }
                1
            }
            WM_CLOSE => {
                EndDialog(hwnd, IDCANCEL as isize);
                1
            }
            WM_COMMAND => {
                let id = i32::from(wparam as u16);
                if id == IDCANCEL {
                    EndDialog(hwnd, IDCANCEL as isize);
                } else if id == IDOK {
                    sync_enabled(hwnd);
                    EndDialog(hwnd, IDOK as isize);
                } else if id == REMOVE {
                    remove_selected(hwnd);
                }
                1
            }
            _ => 0,
        }
    }
}

fn button(hwnd: HWND, text: &str, id: i32, style: i32, rect: RECT) -> io::Result<()> {
    let text = wide(text);
    let mut units = rect;
    // SAFETY: The dialog is live, the rectangle is writable and the class is standard.
    unsafe {
        MapDialogRect(hwnd, &mut units);
        let child = CreateWindowExW(
            0,
            w!("BUTTON"),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | style as u32,
            units.left,
            units.top,
            units.right,
            units.bottom,
            hwnd,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        if child.is_null() {
            return Err(io::Error::last_os_error());
        }
        SendMessageW(
            child,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
            0,
        );
    }
    Ok(())
}

fn populate(hwnd: HWND, language: Language, rules: &[Rule]) -> io::Result<()> {
    let init = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_LISTVIEW_CLASSES,
    };
    // SAFETY: The structure is initialized; the dialog and its list are live below.
    unsafe {
        InitCommonControlsEx(&init);
        let mut area = RECT {
            left: 8,
            top: 8,
            right: 344,
            bottom: 148,
        };
        MapDialogRect(hwnd, &mut area);
        let list = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            w!("SysListView32"),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS,
            area.left,
            area.top,
            area.right,
            area.bottom,
            hwnd,
            LIST as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        if list.is_null() {
            return Err(io::Error::last_os_error());
        }
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT) as LPARAM,
        );
        SendMessageW(
            list,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
            0,
        );
        let columns = [
            (language.get(Key::RuleColumnProgram), area.right * 45 / 100),
            (language.get(Key::RuleColumnSettings), area.right * 50 / 100),
        ];
        for (index, (title, width)) in columns.into_iter().enumerate() {
            let mut title = wide(title);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH,
                cx: width,
                pszText: title.as_mut_ptr(),
                ..core::mem::zeroed()
            };
            SendMessageW(
                list,
                LVM_INSERTCOLUMNW,
                index,
                (&column as *const LVCOLUMNW) as LPARAM,
            );
        }
        for (index, rule) in rules.iter().enumerate() {
            insert_row(list, index, rule, language);
        }
    }
    button(
        hwnd,
        language.get(Key::RuleRemove),
        REMOVE,
        BS_PUSHBUTTON,
        RECT {
            left: 8,
            top: 156,
            right: 60,
            bottom: 14,
        },
    )?;
    button(
        hwnd,
        language.get(Key::ConfirmAction),
        IDOK,
        BS_DEFPUSHBUTTON,
        RECT {
            left: 238,
            top: 168,
            right: 52,
            bottom: 14,
        },
    )?;
    button(
        hwnd,
        language.get(Key::CancelAction),
        IDCANCEL,
        BS_PUSHBUTTON,
        RECT {
            left: 296,
            top: 168,
            right: 52,
            bottom: 14,
        },
    )?;
    // SAFETY: IDOK is the default button created above.
    unsafe { SendMessageW(hwnd, DM_SETDEFID, IDOK as WPARAM, 0) };
    Ok(())
}

/// # Safety
/// `list` must be a live list-view window.
unsafe fn insert_row(list: HWND, index: usize, rule: &Rule, language: Language) {
    // SAFETY: The caller guarantees the list; the item and the text buffers live
    // through the synchronous messages.
    unsafe {
        let mut target = wide(&target_text(rule));
        let item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: index as i32,
            pszText: target.as_mut_ptr(),
            ..core::mem::zeroed()
        };
        SendMessageW(
            list,
            LVM_INSERTITEMW,
            0,
            (&item as *const LVITEMW) as LPARAM,
        );
        let mut settings = wide(&settings_text(rule, language));
        let sub = LVITEMW {
            mask: LVIF_TEXT,
            iItem: index as i32,
            iSubItem: 1,
            pszText: settings.as_mut_ptr(),
            ..core::mem::zeroed()
        };
        SendMessageW(
            list,
            LVM_SETITEMTEXTW,
            index,
            (&sub as *const LVITEMW) as LPARAM,
        );
        // Check state: the image index of the state is 1 for unchecked, 2 for checked.
        let state = LVITEMW {
            stateMask: LVIS_STATEIMAGEMASK,
            state: (if rule.enabled { 2 } else { 1 }) << 12,
            ..core::mem::zeroed()
        };
        SendMessageW(
            list,
            LVM_SETITEMSTATE,
            index,
            (&state as *const LVITEMW) as LPARAM,
        );
    }
}

fn sync_enabled(hwnd: HWND) {
    // SAFETY: The list is a child of the live dialog.
    unsafe {
        let list = GetDlgItem(hwnd, LIST);
        if list.is_null() {
            return;
        }
        let checked: Vec<bool> = with_state(hwnd, |state| {
            (0..state.rules.len())
                .map(|index| {
                    let state =
                        SendMessageW(list, LVM_GETITEMSTATE, index, LVIS_STATEIMAGEMASK as LPARAM);
                    (state as u32 & LVIS_STATEIMAGEMASK) >> 12 == 2
                })
                .collect()
        })
        .unwrap_or_default();
        with_state(hwnd, |state| {
            for (rule, enabled) in state.rules.iter_mut().zip(checked) {
                rule.enabled = enabled;
            }
        });
    }
}

fn remove_selected(hwnd: HWND) {
    // SAFETY: The list is a child of the live dialog.
    unsafe {
        let list = GetDlgItem(hwnd, LIST);
        if list.is_null() {
            return;
        }
        let selected = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
        if selected < 0 {
            return;
        }
        // Keep the check marks the user already changed.
        sync_enabled(hwnd);
        let index = selected as usize;
        with_state(hwnd, |state| {
            if index < state.rules.len() {
                state.rules.remove(index);
            }
        });
        SendMessageW(list, LVM_DELETEITEM, index, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_are_shown_as_ranges() {
        assert_eq!(format_mask(0b1111), "0-3");
        assert_eq!(format_mask(0b100_1111), "0-3, 6");
        assert_eq!(format_mask(0b101), "0, 2");
        assert_eq!(format_mask(1 << 63), "63");
        assert_eq!(format_mask(u64::MAX), "0-63");
        assert_eq!(format_mask(0), "");
    }

    #[test]
    fn settings_text_lists_only_what_the_rule_sets() {
        let mut rule = Rule::new("a.exe");
        assert_eq!(settings_text(&rule, Language::English), "");
        rule.priority = Some(Priority::High);
        rule.efficiency_mode = Some(true);
        assert_eq!(
            settings_text(&rule, Language::English),
            "Priority: High · Efficiency mode: on"
        );
        rule.affinity = Some(0b11);
        assert_eq!(
            settings_text(&rule, Language::English),
            "Priority: High · Affinity: 0-1 · Efficiency mode: on"
        );
    }

    #[test]
    fn the_target_is_the_path_when_the_rule_has_one() {
        let mut rule = Rule::new("a.exe");
        assert_eq!(target_text(&rule), "a.exe");
        rule.path = Some(r"C:\x\a.exe".into());
        assert_eq!(target_text(&rule), r"C:\x\a.exe");
    }

    #[test]
    fn the_confirmation_names_the_program_and_each_setting() {
        let mut rule = Rule::new("a.exe");
        rule.priority = Some(Priority::BelowNormal);
        rule.efficiency_mode = Some(false);
        let body = confirmation_body(&rule, Language::English);
        assert!(body.starts_with("They are applied every time a.exe starts"));
        assert!(body.ends_with("Priority: Below normal\nEfficiency mode: off"));
    }
}
