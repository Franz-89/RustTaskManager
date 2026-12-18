//! The "VirusTotal…" dialog: where the user pastes their own API key (masked), saves or
//! removes it, reads what is sent, and finds how to get a free key. A small modal window of the same kind as the
//! "Run new task" dialog.

use crate::{
    app::open_url,
    metrics::Dpi,
    strings::{Key, Language, wide},
    theme::Theme,
};
use rtm_core::security::virustotal::SIGNUP_URL;
use std::{
    cell::RefCell,
    mem::size_of,
    ptr::{null, null_mut},
    sync::Once,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET, DeleteObject,
            FW_NORMAL, HFONT, UpdateWindow,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::EM_SETLIMITTEXT,
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
    w,
};

const DIALOG_CLASS: PCWSTR = w!("RustTaskManagerVirusTotalDialog");
const ID_EDIT: usize = 201;
const ID_SAVE: usize = 202;
const ID_REMOVE: usize = 203;
const ID_GET_KEY: usize = 204;
const MAX_KEY: usize = 256;

static REGISTER_CLASS: Once = Once::new();

/// What the user chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VtAction {
    /// Closed without a change.
    None,
    Save(String),
    Remove,
}

struct DialogState {
    edit: HWND,
    save: HWND,
    font: HFONT,
    done: bool,
    action: VtAction,
}

pub(crate) fn show(owner: HWND, language: Language, theme: Theme, has_key: bool) -> VtAction {
    // SAFETY: GetModuleHandleW(null()) returns this executable's HINSTANCE.
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        return VtAction::None;
    }
    REGISTER_CLASS.call_once(|| {
        // SAFETY: Standard WNDCLASSEXW registration with a static class name and system cursor.
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(dialog_proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_BTNFACE + 1) as _,
                lpszClassName: DIALOG_CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
    });

    // SAFETY: `owner` is a live top-level HWND on this UI thread.
    let dpi = Dpi::new(unsafe { GetDpiForWindow(owner) });
    let client_w = dpi.pixels(440.0);
    let client_h = dpi.pixels(290.0);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME;
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    // SAFETY: `frame` is writable and the DPI is valid.
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, 0, ex_style, dpi.value()) };
    let (win_w, win_h) = (frame.right - frame.left, frame.bottom - frame.top);
    let mut owner_rect = RECT::default();
    // SAFETY: `owner` is live and `owner_rect` is writable.
    unsafe { GetWindowRect(owner, &mut owner_rect) };
    let x = owner_rect.left + ((owner_rect.right - owner_rect.left) - win_w) / 2;
    let y = owner_rect.top + ((owner_rect.bottom - owner_rect.top) - win_h) / 2;

    let title = wide(language.get(Key::VtTitle));
    // SAFETY: DIALOG_CLASS was registered above and `title` is terminated.
    let dialog = unsafe {
        CreateWindowExW(
            ex_style,
            DIALOG_CLASS,
            title.as_ptr(),
            style,
            x,
            y,
            win_w,
            win_h,
            owner,
            null_mut(),
            instance,
            null(),
        )
    };
    if dialog.is_null() {
        return VtAction::None;
    }
    theme.apply_title_bar(dialog);

    // SAFETY: Creates a standard UI font scaled to the owner's monitor DPI.
    let font = unsafe {
        CreateFontW(
            -dpi.pixels(12.0),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            w!("Segoe UI"),
        )
    };
    let pad = dpi.pixels(14.0);
    let inner_w = client_w - 2 * pad;

    let intro = wide(language.get(Key::VtIntro));
    child(
        dialog,
        instance,
        w!("STATIC"),
        intro.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        0,
        (pad, pad, inner_w, dpi.pixels(62.0)),
        0,
        font,
    );
    let how_to = wide(language.get(Key::VtHowTo));
    child(
        dialog,
        instance,
        w!("STATIC"),
        how_to.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        0,
        (pad, pad + dpi.pixels(66.0), inner_w, dpi.pixels(48.0)),
        0,
        font,
    );
    let get_key_text = wide(language.get(Key::VtGetKey));
    child(
        dialog,
        instance,
        w!("BUTTON"),
        get_key_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        (
            pad,
            pad + dpi.pixels(118.0),
            dpi.pixels(180.0),
            dpi.pixels(26.0),
        ),
        ID_GET_KEY,
        font,
    );
    let status = wide(language.get(if has_key {
        Key::VtKeySaved
    } else {
        Key::VtKeyNone
    }));
    child(
        dialog,
        instance,
        w!("STATIC"),
        status.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        0,
        (pad, pad + dpi.pixels(156.0), inner_w, dpi.pixels(18.0)),
        0,
        font,
    );
    let label = wide(language.get(Key::VtKeyLabel));
    let label_w = dpi.pixels(64.0);
    let edit_y = pad + dpi.pixels(182.0);
    child(
        dialog,
        instance,
        w!("STATIC"),
        label.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        0,
        (pad, edit_y + dpi.pixels(4.0), label_w, dpi.pixels(18.0)),
        0,
        font,
    );
    let edit = child(
        dialog,
        instance,
        w!("EDIT"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32,
        WS_EX_CLIENTEDGE,
        (pad + label_w, edit_y, inner_w - label_w, dpi.pixels(24.0)),
        ID_EDIT,
        font,
    );
    if !edit.is_null() {
        // SAFETY: `edit` is a live EDIT control.
        unsafe { SendMessageW(edit, EM_SETLIMITTEXT, MAX_KEY, 0) };
    }

    let (button_w, button_h, gap) = (dpi.pixels(104.0), dpi.pixels(26.0), dpi.pixels(8.0));
    let button_y = client_h - pad - button_h;
    let close_x = client_w - pad - button_w;
    let remove_x = close_x - gap - button_w;
    let save_x = remove_x - gap - button_w;
    let save_text = wide(language.get(Key::VtSave));
    let save = child(
        dialog,
        instance,
        w!("BUTTON"),
        save_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        0,
        (save_x, button_y, button_w, button_h),
        ID_SAVE,
        font,
    );
    let remove_text = wide(language.get(Key::VtRemove));
    let remove = child(
        dialog,
        instance,
        w!("BUTTON"),
        remove_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        (remove_x, button_y, button_w, button_h),
        ID_REMOVE,
        font,
    );
    let close_text = wide(language.get(Key::VtClose));
    child(
        dialog,
        instance,
        w!("BUTTON"),
        close_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        (close_x, button_y, button_w, button_h),
        IDCANCEL as usize,
        font,
    );
    // SAFETY: Both buttons are live; Save waits for text and Remove for a saved key.
    unsafe {
        EnableWindow(save, 0);
        EnableWindow(remove, i32::from(has_key));
    }

    let state = RefCell::new(DialogState {
        edit,
        save,
        font,
        done: false,
        action: VtAction::None,
    });
    // SAFETY: `state` stays on this stack frame until the user data is cleared and the
    // dialog is destroyed below.
    unsafe {
        SetWindowLongPtrW(
            dialog,
            GWLP_USERDATA,
            (&state as *const RefCell<DialogState>) as isize,
        );
        EnableWindow(owner, 0);
        ShowWindow(dialog, SW_SHOWNORMAL);
        UpdateWindow(dialog);
        if !edit.is_null() {
            SetFocus(edit);
        }
    }

    let mut message = MSG::default();
    let mut quit_code: Option<i32> = None;
    while !state.borrow().done {
        // SAFETY: Standard nested modal message loop on the UI thread.
        let status = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if status <= 0 {
            if status == 0 {
                quit_code = Some(message.wParam as i32);
            }
            break;
        }
        // SAFETY: IsDialogMessageW handles Tab, Enter and Esc for the modal dialog.
        if unsafe { IsDialogMessageW(dialog, &message) } == 0 {
            // SAFETY: Dispatches the messages that the dialog did not consume.
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    // SAFETY: Re-enable the owner before destroying the dialog so focus returns to it.
    unsafe {
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        if IsWindow(dialog) != 0 {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, 0);
            DestroyWindow(dialog);
        }
        if let Some(code) = quit_code {
            PostQuitMessage(code);
        }
    }
    let state = state.into_inner();
    if !state.font.is_null() {
        // SAFETY: The font was created above and no control uses it any more.
        unsafe { DeleteObject(state.font) };
    }
    state.action
}

#[allow(clippy::too_many_arguments)]
fn child(
    parent: HWND,
    instance: windows_sys::Win32::Foundation::HINSTANCE,
    class: PCWSTR,
    text: PCWSTR,
    style: u32,
    ex_style: u32,
    (x, y, width, height): (i32, i32, i32, i32),
    id: usize,
    font: HFONT,
) -> HWND {
    // SAFETY: `parent` is live and `class` and `text` are terminated strings.
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class,
            text,
            style,
            x,
            y,
            width,
            height,
            parent,
            id as HMENU,
            instance,
            null(),
        )
    };
    if !hwnd.is_null() && !font.is_null() {
        // SAFETY: Sets the shared dialog font on the new child control.
        unsafe { SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 0) };
    }
    hwnd
}

fn with_state<T>(hwnd: HWND, f: impl FnOnce(&mut DialogState) -> T) -> Option<T> {
    // SAFETY: The only nonzero user data on this HWND is `&RefCell<DialogState>`.
    let cell = unsafe {
        (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<DialogState>).as_ref()?
    };
    let mut state = cell.try_borrow_mut().ok()?;
    Some(f(&mut state))
}

fn edit_text(edit: HWND) -> String {
    if edit.is_null() {
        return String::new();
    }
    let mut buffer = [0u16; MAX_KEY + 1];
    // SAFETY: `edit` is live and `buffer` is writable for its whole length.
    let length =
        unsafe { GetWindowTextW(edit, buffer.as_mut_ptr(), buffer.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}

extern "system" fn dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = wparam & 0xffff;
            let code = (wparam >> 16) as u32;
            match id {
                ID_SAVE => {
                    if let Some(edit) = with_state(hwnd, |state| state.edit) {
                        // Read the control before borrowing the state mutably.
                        let text = edit_text(edit);
                        if !text.trim().is_empty() {
                            with_state(hwnd, |state| {
                                state.action = VtAction::Save(text.trim().to_owned());
                                state.done = true;
                            });
                        }
                    }
                    return 0;
                }
                ID_GET_KEY => {
                    // The dialog stays open so the user can paste the key when they come back.
                    open_url(SIGNUP_URL.to_owned());
                    return 0;
                }
                ID_REMOVE => {
                    with_state(hwnd, |state| {
                        state.action = VtAction::Remove;
                        state.done = true;
                    });
                    return 0;
                }
                x if x == IDCANCEL as usize => {
                    with_state(hwnd, |state| state.done = true);
                    return 0;
                }
                ID_EDIT if code == EN_CHANGE => {
                    if let Some((edit, save)) = with_state(hwnd, |state| (state.edit, state.save)) {
                        let filled = !edit_text(edit).trim().is_empty();
                        // SAFETY: `save` is a live button.
                        unsafe { EnableWindow(save, i32::from(filled)) };
                    }
                    return 0;
                }
                _ => {}
            }
        }
        WM_CLOSE => {
            with_state(hwnd, |state| state.done = true);
            return 0;
        }
        _ => {}
    }
    // SAFETY: Delegates unhandled messages to the default procedure.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
