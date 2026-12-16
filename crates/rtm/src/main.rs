// Debug builds keep a console for startup errors. Release builds open only the app window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::{io, mem::size_of, ptr::null_mut};

    use windows_sys::{
        Win32::{
            Graphics::Gdi::COLOR_WINDOW,
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                CW_USEDEFAULT, CreateWindowExW, DispatchMessageW, GetMessageW, IDC_ARROW,
                LoadCursorW, MSG, RegisterClassExW, TranslateMessage, WNDCLASSEXW,
                WS_OVERLAPPEDWINDOW, WS_VISIBLE,
            },
        },
        w,
    };

    // SAFETY: Null requests the executable module. The cursor identifier is a system resource.
    let (instance, cursor) = unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err(io::Error::last_os_error());
        }
        let cursor = LoadCursorW(null_mut(), IDC_ARROW);
        if cursor.is_null() {
            return Err(io::Error::last_os_error());
        }
        (instance, cursor)
    };
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: cursor,
        hbrBackground: (COLOR_WINDOW + 1) as _,
        lpszClassName: w!("RustTaskManagerWindow"),
        ..Default::default()
    };
    // SAFETY: The class has the correct size, a static name, and a valid window callback.
    if unsafe { RegisterClassExW(&class) } == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: The class is registered for this instance, strings are terminated, and
    // the absent parent, menu, and creation parameter are valid for this window.
    let window = unsafe {
        CreateWindowExW(
            0,
            class.lpszClassName,
            w!("RustTaskManager"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            900,
            600,
            null_mut(),
            null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }

    let mut message = MSG::default();
    loop {
        // SAFETY: The buffer is writable, and a null HWND reads this thread's message queue.
        match unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } {
            -1 => return Err(io::Error::last_os_error()),
            0 => return Ok(()),
            _ => {
                // SAFETY: GetMessageW initialized the message from this thread's queue.
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn window_proc(
    window: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, PostQuitMessage, WM_DESTROY,
    };

    if message == WM_DESTROY {
        // SAFETY: The callback runs on the window thread, whose message loop should quit.
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    // SAFETY: The window manager supplied these parameters to the callback.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

#[cfg(not(windows))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::unsupported(
        "RustTaskManager requires Windows",
    ))
}
