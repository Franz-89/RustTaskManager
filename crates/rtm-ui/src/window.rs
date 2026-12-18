use crate::{
    actions_ui,
    app::{App, PendingDialog},
    background,
    commands::{Command, Navigation, Tab},
    integration::{
        self, about, args,
        compact::{COMPACT_HEIGHT, COMPACT_MIN_HEIGHT, COMPACT_MIN_WIDTH, COMPACT_WIDTH},
        ifeo, install, run_task, self_update,
        single_instance::{self, AcquireResult, CopyDataEvent, InstanceGuard},
        tray::{self, TrayAction},
    },
    metrics::{self as m, Dpi, Point, Rect},
    settings::{Placement, Settings},
    strings::{Key, Language, wide},
    table::{Modifiers, MouseEvent},
    theme::{self, Theme},
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_core::{Error, Result};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            LibraryLoader::GetModuleHandleW,
            SystemInformation::GetWindowsDirectoryW,
            Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL},
        },
        UI::{
            Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETSEL, WM_MOUSELEAVE},
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow},
            Input::KeyboardAndMouse::*,
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, NIN_SELECT},
            WindowsAndMessaging::*,
        },
    },
    w,
};

const SNAPSHOT: u32 = WM_APP + 1;
const GEOMETRY: u32 = WM_APP + 2;
const SEARCH_CHANGED: u32 = WM_APP + 3;
const SHOW_MENU: u32 = WM_APP + 4;
const SETTING_CHANGED: u32 = WM_APP + 5;
const CAPTURE_LOST: u32 = WM_APP + 6;
const PALETTE_CHANGED: u32 = WM_APP + 7;
const PALETTE_BLUR: u32 = WM_APP + 8;
pub const TRAY_CALLBACK: u32 = WM_APP + 10;
const HIDE_TO_TRAY: u32 = WM_APP + 11;
const SHOW_TRAY_MENU: u32 = WM_APP + 12;
const RUN_DIALOG: u32 = WM_APP + 13;
const WHO_RESULT: u32 = WM_APP + 14;
const HANDLE_CLOSED: u32 = WM_APP + 15;
/// Retries a tooltip hide that arrived while the app was borrowed.
const HIDE_TOOLTIP: u32 = WM_APP + 16;
/// Sent with `WM_DROPFILES` by Explorer; both must pass UIPI for an elevated window.
const WM_COPYGLOBALDATA: u32 = 0x0049;
pub(crate) const UIA_ACTION: u32 = WM_APP + 30;
const SAVE_TIMER: usize = 1;
const MOTION_TIMER: usize = 8;
const SEARCH_FOCUS: u32 = WM_APP + 31;
const SAVE_DELAY_MS: u32 = 600;
const SEARCH_ID: usize = 1;
const PALETTE_ID: usize = 2;
const PORT_ID: usize = 3;
const DETAILS_FILTER_ID: usize = 21;
const FIELD_ID: usize = 20;
const MAX_SEARCH: usize = 1024;
/// Files taken from one drop.
const MAX_DROPPED: usize = 32;
const WHEEL_PAGESCROLL: u32 = u32::MAX;
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
const NIN_BALLOONUSERCLICK: u32 = 0x0405;

thread_local! {
    static WINDOW_THEME: Cell<Option<Theme>> = const { Cell::new(None) };
    static WINDOW_COMPACT: Cell<bool> = const { Cell::new(false) };
    static WINDOW_MINIMIZE_TO_TRAY: Cell<bool> = const { Cell::new(false) };
    static ACTIVATE_MSG: Cell<u32> = const { Cell::new(0) };
    static TASKBAR_CREATED_MSG: Cell<u32> = const { Cell::new(0) };
    static INSTANCE_GUARD: RefCell<Option<InstanceGuard>> = const { RefCell::new(None) };
}

struct ComApartment(bool);

impl ComApartment {
    fn init() -> Self {
        // SAFETY: Standard STA COM initialization for SHAutoComplete and ShellExecuteExW on the UI thread.
        let hr = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self(hr >= 0)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances the successful CoInitializeEx call on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct MainWindow {
    hwnd: HWND,
    instance: windows_sys::Win32::Foundation::HINSTANCE,
}

impl Drop for MainWindow {
    fn drop(&mut self) {
        // SAFETY: This guard owns the registered class and any surviving top-level window.
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            UnregisterClassW(single_instance::window_class(), self.instance);
        }
    }
}

pub fn run() -> Result<()> {
    let launch_args = args::parse_os_args();
    if let Some(ifeo_mode) = launch_args.ifeo {
        let code = ifeo::run_cli_mode(ifeo_mode, launch_args.dry_run, launch_args.force);
        if code == 0 {
            return Ok(());
        }
        std::process::exit(code);
    }

    // The elevated install/uninstall helpers run before any window or instance lock.
    if launch_args.install_elevated {
        let choice = install::InstallChoice {
            replace_tm: launch_args.replace_tm,
            autostart: false,
            start_menu: launch_args.start_menu,
        };
        std::process::exit(install::run_install_elevated(
            choice,
            launch_args.force,
            launch_args.dry_run,
        ));
    }
    // `--uninstall --dry-run` only prints the steps, as `--uninstall-elevated --dry-run` does.
    if launch_args.uninstall_elevated || (launch_args.uninstall && launch_args.dry_run) {
        std::process::exit(install::run_uninstall_elevated(launch_args.dry_run));
    }
    if let Some(version) = &launch_args.update_elevated {
        std::process::exit(self_update::run_update_elevated(version));
    }
    // "Uninstall" in Installed apps: the dialogs and the helper, never the main window.
    if launch_args.uninstall {
        let _com = ComApartment::init();
        install::uninstall_from_ui(null_mut(), Language::current());
        return Ok(());
    }

    actions_ui::wait_for_elevation_handoff(launch_args.restart_from);
    // An older installed copy already running is offered an update instead of the window.
    if install::offer_update_of_peer(&launch_args, Language::current()) {
        return Ok(());
    }

    match single_instance::acquire(single_instance::window_class(), &launch_args) {
        AcquireResult::Primary(guard) => {
            INSTANCE_GUARD.with(|slot| *slot.borrow_mut() = Some(guard));
        }
        AcquireResult::Forwarded | AcquireResult::Refused => return Ok(()),
    }

    let _com = ComApartment::init();
    ACTIVATE_MSG.set(single_instance::activate_message());
    TASKBAR_CREATED_MSG.set(tray::taskbar_created_message());

    // SAFETY: The pseudo-handle refers to the current thread and is valid for SetThreadPriority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let settings = Settings::load();
    theme::set_preference(settings.theme);
    let theme = Theme::current();
    set_theme(theme);
    let language = Language::current();
    let tray_start = launch_args.tray;
    let window = show_window(language, tray_start)?;
    theme.apply_menu_mode();
    theme.apply_title_bar(window.hwnd);

    if !settings.compact_mode
        && let Some(placement) = settings.placement
    {
        restore_placement(window.hwnd, placement, tray_start);
    }
    let app = RefCell::new(App::new(
        window.hwnd,
        settings,
        launch_args,
        language,
        theme,
    )?);
    // SAFETY: The cell stays in this stack frame until the HWND has its userdata cleared.
    // The WndProc only borrows it on this window's UI thread.
    unsafe {
        SetWindowLongPtrW(
            window.hwnd,
            GWLP_USERDATA,
            (&app as *const RefCell<App>) as isize,
        )
    };
    let result = message_loop(window.hwnd, &app);
    // SAFETY: If GetMessage failed while the window was still alive, detach the pointer
    // before dropping the cell. WM_NCDESTROY already clears it on a normal close.
    unsafe {
        if IsWindow(window.hwnd) != 0 {
            SetWindowLongPtrW(window.hwnd, GWLP_USERDATA, 0);
        }
    }
    app.borrow_mut().on_destroy();
    app.borrow_mut().save_settings(true);
    INSTANCE_GUARD.with(|slot| *slot.borrow_mut() = None);
    result
}

fn show_window(language: Language, hidden: bool) -> Result<MainWindow> {
    let title = wide(language.get(Key::Title));
    // SAFETY: RegisterClassExW copies an initialized class with a static name and cursor.
    // CreateWindowExW gets the registered name and a valid terminated title.
    unsafe {
        let instance = GetModuleHandleW(null());
        if instance.is_null() {
            return Err(Error::from_thread());
        }
        let cursor = LoadCursorW(null_mut(), IDC_ARROW);
        if cursor.is_null() {
            return Err(Error::from_thread());
        }
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: cursor,
            lpszClassName: single_instance::window_class(),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(Error::from_thread());
        }
        let mut window = MainWindow {
            hwnd: null_mut(),
            instance,
        };
        let dpi = Dpi::new(GetDpiForSystem());
        window.hwnd = CreateWindowExW(
            0,
            single_instance::window_class(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            dpi.pixels(m::DEFAULT_WIDTH as f32),
            dpi.pixels(m::DEFAULT_HEIGHT as f32),
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.hwnd.is_null() {
            return Err(Error::from_thread());
        }
        // A start in the notification area never shows the window.
        if !hidden {
            ShowWindow(window.hwnd, SW_SHOWNORMAL);
            UpdateWindow(window.hwnd);
        }
        Ok(window)
    }
}

fn message_loop(hwnd: HWND, app: &RefCell<App>) -> Result<()> {
    let mut message = MSG::default();
    loop {
        // SAFETY: The initialized message buffer is writable, and null reads the full UI queue.
        match unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } {
            -1 => return Err(Error::from_thread()),
            0 => return Ok(()),
            _ => {}
        }
        if message.hwnd == hwnd && message.message == SHOW_MENU {
            let pending = app.borrow_mut().take_menu();
            if let Some(pending) = pending
                && let Some(command) = pending.menu.open(hwnd, pending.point)
            {
                app.borrow_mut().execute_menu(command, pending.selection);
            }
            continue;
        }
        if message.hwnd == hwnd && message.message == SHOW_TRAY_MENU {
            let (always_on_top, language) = {
                let borrowed = app.borrow();
                (borrowed.always_on_top(), borrowed.language())
            };
            if let Some(action) = tray::open_tray_menu(hwnd, always_on_top, language) {
                match action {
                    TrayAction::Show => app.borrow_mut().restore_from_tray(),
                    TrayAction::ToggleAlwaysOnTop => {
                        app.borrow_mut().execute(Command::ToggleAlwaysOnTop);
                    }
                    TrayAction::Exit => app.borrow_mut().execute(Command::CloseWindow),
                }
            }
            continue;
        }
        if message.hwnd == hwnd && message.message == background::REQUEST {
            run_requests(hwnd, app);
            continue;
        }
        if message.hwnd == hwnd && message.message == RUN_DIALOG {
            let pending = app.borrow_mut().take_dialog();
            if let Some(dialog) = pending {
                run_pending_dialog(hwnd, app, dialog);
            }
            continue;
        }
        if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN) && keydown(&message, app) {
            continue;
        }
        // SAFETY: GetMessageW initialized this message. Dispatch occurs on the owning UI thread.
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn keydown(message: &MSG, cell: &RefCell<App>) -> bool {
    let mut app = cell.borrow_mut();
    app.keyboard_focus = true;
    app.hide_tooltip();
    let searching = app.search_has_focus();
    let Modifiers { ctrl, shift } = modifiers();
    let key = message.wParam as u16;
    if key == VK_ESCAPE && app.finish_picker(false) {
        return true;
    }
    if message.message == WM_KEYDOWN && key == VK_K && ctrl {
        app.execute(Command::OpenCommandPalette);
        return true;
    }
    if app.who_field_has_focus() && !app.palette_is_open() {
        // The text field of the "Who uses…" bar is a plain edit: only Enter, Esc and the
        // tab keys are ours.
        match key {
            VK_RETURN => app.execute(Command::FindHandles),
            VK_ESCAPE => app.execute(Command::FocusTable),
            VK_TAB if ctrl => app.switch_tab(),
            VK_TAB => app.execute(Command::FocusTable),
            _ => return false,
        }
        return true;
    }
    if app.details_filter_has_focus() && !app.palette_is_open() {
        // The module filter of the details pane is a plain edit: only Enter, Esc and the
        // tab keys are ours.
        match key {
            VK_RETURN | VK_ESCAPE | VK_TAB if !ctrl => app.execute(Command::FocusTable),
            VK_TAB => app.switch_tab(),
            _ => return false,
        }
        return true;
    }
    if app.port_has_focus() && !app.palette_is_open() {
        // The port field of the Diagnosis tab is a plain edit: only Enter, Esc and the
        // tab keys are ours.
        match key {
            VK_RETURN => app.execute(Command::QueryPort),
            VK_ESCAPE => app.execute(Command::FocusTable),
            VK_TAB if ctrl => app.switch_tab(),
            VK_TAB => app.execute(Command::FocusTable),
            _ => return false,
        }
        return true;
    }
    if app.palette_is_open() {
        if message.message == WM_SYSKEYDOWN {
            return false;
        }
        match key {
            VK_UP => app.move_palette_selection(-1),
            VK_DOWN => app.move_palette_selection(1),
            VK_RETURN => app.accept_palette_selection(),
            VK_ESCAPE => app.dismiss_palette(true),
            _ => return false,
        }
        return true;
    }
    if message.message == WM_KEYDOWN && key == VK_OEM_COMMA && ctrl && !shift {
        app.execute(Command::OpenSettings);
        return true;
    }
    if app.is_compact() {
        if key == VK_ESCAPE && !ctrl && !shift {
            app.execute(Command::ToggleCompactMode);
            return true;
        }
        if key == VK_F5 {
            app.execute(Command::SampleNow);
            return true;
        }
        return false;
    }
    if message.message == WM_SYSKEYDOWN && key != VK_F10 {
        return false;
    }
    if app.banner_has_focus()
        && !ctrl
        && (matches!(
            key,
            VK_RETURN
                | VK_SPACE
                | VK_ESCAPE
                | VK_UP
                | VK_DOWN
                | VK_LEFT
                | VK_RIGHT
                | VK_DELETE
                | VK_HOME
                | VK_END
                | VK_PRIOR
                | VK_NEXT
                | VK_APPS
        ) || (key == VK_F10 && shift))
    {
        // The install card has the keyboard focus: Space and Enter use the control and Esc
        // leaves it. The keys that would act on the view behind the card (arrows, Delete,
        // Home/End, Page Up/Down, the context-menu key and Shift+F10) do nothing. Ctrl
        // shortcuts, Tab, F5 and F10 alone (the menu bar) are global and pass through.
        match key {
            VK_RETURN | VK_SPACE => app.banner_activate(),
            VK_ESCAPE => app.banner_leave(),
            _ => {}
        }
        return true;
    }
    if key == VK_TAB && !ctrl && app.banner_tab_step(shift) {
        return true;
    }
    let command = match key {
        VK_F if ctrl => Command::FocusSearch,
        VK_OEM_2 if !searching && !ctrl && !shift && !alt_down() && slash_key() => {
            Command::FocusSearch
        }
        VK_S if ctrl && !shift => Command::ExportSnapshot,
        VK_RETURN if !searching && app.on_settings_tab() => Command::Navigate(Navigation::Toggle),
        VK_RETURN if !searching && app.on_processes_tab() => Command::ShowDetails,
        VK_ESCAPE if !ctrl && !shift && app.on_settings_tab() => Command::CloseSettings,
        VK_ESCAPE if !ctrl && !shift => Command::ClearSearch,
        VK_TAB if ctrl => {
            app.switch_tab();
            return true;
        }
        VK_TAB if app.on_settings_tab() => {
            app.settings_focus_step(shift);
            return true;
        }
        VK_1..=VK_5 if ctrl && !shift => {
            if let Some(&tab) = Tab::ALL.get(usize::from(key - VK_1)) {
                app.execute(Command::SwitchTab(tab));
            }
            return true;
        }
        VK_RETURN if !searching && app.on_diagnosis_tab() => Command::Navigate(Navigation::Toggle),
        VK_TAB if searching => Command::FocusTable,
        VK_TAB => Command::FocusSearch,
        VK_F5 => Command::SampleNow,
        VK_F10 if !shift => {
            app.open_overflow();
            return true;
        }
        VK_APPS | VK_F10 if !searching => {
            app.context_menu(POINT { x: -1, y: -1 });
            return true;
        }
        VK_DELETE if !searching => {
            if shift {
                Command::EndTree
            } else {
                Command::EndTask
            }
        }
        VK_UP if !searching => Command::Navigate(Navigation::Up),
        VK_DOWN if !searching => Command::Navigate(Navigation::Down),
        VK_LEFT if !searching => Command::Navigate(Navigation::Left),
        VK_RIGHT if !searching => Command::Navigate(Navigation::Right),
        VK_HOME if !searching => Command::Navigate(Navigation::Home),
        VK_END if !searching => Command::Navigate(Navigation::End),
        VK_PRIOR if !searching => Command::Navigate(Navigation::PageUp),
        VK_NEXT if !searching => Command::Navigate(Navigation::PageDown),
        VK_SPACE if !searching => Command::Navigate(Navigation::Toggle),
        _ => return false,
    };
    app.execute(command);
    true
}

fn slash_key() -> bool {
    // SAFETY: These calls use the current thread's keyboard layout and a valid virtual key.
    let ch =
        unsafe { MapVirtualKeyExW(u32::from(VK_OEM_2), MAPVK_VK_TO_CHAR, GetKeyboardLayout(0)) };
    ch == u32::from('/')
}

fn alt_down() -> bool {
    // SAFETY: VK_MENU is a valid virtual key for reading the input queue state.
    unsafe { GetKeyState(i32::from(VK_MENU)) < 0 }
}

pub fn modifiers() -> Modifiers {
    // SAFETY: Both arguments are valid virtual keys.
    unsafe {
        Modifiers {
            ctrl: GetKeyState(i32::from(VK_CONTROL)) < 0,
            shift: GetKeyState(i32::from(VK_SHIFT)) < 0,
        }
    }
}

fn with_app<T>(hwnd: HWND, f: impl FnOnce(&mut App) -> T) -> Option<T> {
    // SAFETY: The only nonzero userdata value is the RefCell installed in run().
    // try_borrow_mut protects against reentrant window messages during Win32 calls.
    let cell = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>).as_ref()? };
    let mut app = cell.try_borrow_mut().ok()?;
    Some(f(&mut app))
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CREATE => {
            // Open the UIPI filter before this window can be reached: a second launch can
            // find it as soon as it exists.
            single_instance::allow_forwarded_messages(hwnd);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            paint(hwnd);
            return 0;
        }
        WM_SIZE => {
            if wparam == SIZE_MINIMIZED as usize {
                hide_tooltip(hwnd);
            }
            if wparam == SIZE_MINIMIZED as usize && WINDOW_MINIMIZE_TO_TRAY.get() {
                post(hwnd, HIDE_TO_TRAY);
            }
            post(hwnd, GEOMETRY);
            return 0;
        }
        WM_MOVE => {
            post(hwnd, GEOMETRY);
            return 0;
        }
        WM_GETMINMAXINFO => {
            // SAFETY: Windows provides a writable MINMAXINFO for the duration of this callback.
            unsafe {
                let info = &mut *(lparam as *mut MINMAXINFO);
                let dpi = Dpi::new(GetDpiForWindow(hwnd));
                if WINDOW_COMPACT.get() {
                    info.ptMinTrackSize.x = dpi.pixels(COMPACT_MIN_WIDTH);
                    info.ptMinTrackSize.y = dpi.pixels(COMPACT_MIN_HEIGHT);
                } else {
                    info.ptMinTrackSize.x = dpi.pixels(m::MIN_WIDTH as f32);
                    info.ptMinTrackSize.y = dpi.pixels(m::MIN_HEIGHT as f32);
                }
            }
            return 0;
        }
        WM_DPICHANGED => {
            // SAFETY: Windows provides a readable RECT in lparam. The flags preserve z-order
            // and activation while applying the proposed per-monitor bounds.
            unsafe {
                let rect = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            post(hwnd, GEOMETRY);
            return 0;
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            post(hwnd, SETTING_CHANGED)
        }
        WM_CTLCOLOREDIT => {
            if let Some(theme) = WINDOW_THEME.get() {
                // SAFETY: lparam is the edit control that sent this message.
                let search = unsafe { GetDlgCtrlID(lparam as HWND) } as usize == SEARCH_ID;
                return search_colors(wparam as HDC, theme, search);
            }
        }
        WM_COMMAND
            if wparam & 0xffff == SEARCH_ID
                && matches!((wparam >> 16) as u32, EN_SETFOCUS | EN_KILLFOCUS) =>
        {
            post(hwnd, SEARCH_FOCUS);
            return 0;
        }
        SEARCH_FOCUS => {
            with_app(hwnd, App::on_search_focus_change);
            return 0;
        }
        WM_COMMAND if wparam & 0xffff == SEARCH_ID && (wparam >> 16) as u32 == EN_CHANGE => {
            post(hwnd, SEARCH_CHANGED);
            return 0;
        }
        WM_COMMAND if wparam & 0xffff == DETAILS_FILTER_ID => {
            if (wparam >> 16) as u32 == EN_CHANGE {
                post(hwnd, crate::app::DETAILS_RESULT);
            }
            return 0;
        }
        WM_COMMAND if wparam & 0xffff == PALETTE_ID => {
            match (wparam >> 16) as u32 {
                EN_CHANGE => post(hwnd, PALETTE_CHANGED),
                EN_KILLFOCUS => post(hwnd, PALETTE_BLUR),
                _ => {}
            }
            return 0;
        }
        WM_CHAR if wparam >= 0x20 && wparam != 0x7f && !WINDOW_COMPACT.get() => {
            if wparam == usize::from(b'/')
                && !with_app(hwnd, |app| app.search_has_focus()).unwrap_or(false)
            {
                with_app(hwnd, |app| app.execute(Command::FocusSearch));
            } else {
                with_app(hwnd, |app| app.start_search_with_char(wparam, lparam));
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            track_mouse_leave(hwnd);
            // MK_LBUTTON | MK_RBUTTON | MK_MBUTTON
            let held = wparam & 0x13 != 0;
            with_app(hwnd, |app| app.set_buttons_held(held));
            mouse(hwnd, MouseEvent::Move(client_point(hwnd, lparam)));
            return 0;
        }
        WM_MOUSELEAVE => {
            mouse(hwnd, MouseEvent::Leave);
            return 0;
        }
        WM_LBUTTONDOWN => {
            if with_app(hwnd, |app| app.finish_picker(true)).unwrap_or(false) {
                return 0;
            }
            mouse(
                hwnd,
                MouseEvent::Down(client_point(hwnd, lparam), modifiers()),
            );
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            mouse(hwnd, MouseEvent::DoubleClick(client_point(hwnd, lparam)));
            return 0;
        }
        WM_LBUTTONUP => {
            mouse(hwnd, MouseEvent::Up(client_point(hwnd, lparam)));
            return 0;
        }
        WM_CAPTURECHANGED => {
            post(hwnd, CAPTURE_LOST);
            return 0;
        }
        WM_SETCURSOR if with_app(hwnd, |app| app.picker_active()).unwrap_or_default() => {
            actions_ui::crosshair();
            return 1;
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            on_wheel(hwnd, wparam, message == WM_MOUSEHWHEEL);
            return 0;
        }
        WM_CONTEXTMENU if wparam as HWND == hwnd => {
            with_app(hwnd, |app| app.context_menu(packed_point(lparam)));
            return 0;
        }
        WM_TIMER if wparam == background::TICK_TIMER => {
            with_app(hwnd, App::on_tick);
            return 0;
        }
        crate::app::DETAILS_RESULT => {
            if with_app(hwnd, App::on_details_result).is_none() {
                post(hwnd, crate::app::DETAILS_RESULT);
            }
            return 0;
        }
        background::BACKGROUND => {
            if with_app(hwnd, App::on_background).is_none() {
                post(hwnd, background::BACKGROUND);
            }
            return 0;
        }
        WM_TIMER if wparam == MOTION_TIMER => {
            with_app(hwnd, App::animate);
            return 0;
        }
        WM_TIMER if wparam == crate::tooltip::TOOLTIP_TIMER => {
            with_app(hwnd, App::fire_tooltip);
            return 0;
        }
        WM_TIMER if wparam == SAVE_TIMER => {
            // SAFETY: Killing a timer with this ID on its owning window is valid.
            unsafe { KillTimer(hwnd, SAVE_TIMER) };
            with_app(hwnd, |app| app.save_settings(false));
            return 0;
        }
        SNAPSHOT => {
            with_app(hwnd, App::on_snapshot);
            return 0;
        }
        GEOMETRY => {
            with_app(hwnd, App::on_geometry);
            return 0;
        }
        SEARCH_CHANGED => {
            with_app(hwnd, App::on_search_change);
            return 0;
        }
        PALETTE_CHANGED => {
            with_app(hwnd, App::on_palette_change);
            return 0;
        }
        PALETTE_BLUR => {
            with_app(hwnd, App::on_palette_blur);
            return 0;
        }
        SETTING_CHANGED => {
            with_app(hwnd, App::on_setting_change);
            return 0;
        }
        CAPTURE_LOST => {
            with_app(hwnd, App::capture_lost);
            return 0;
        }
        HIDE_TO_TRAY => {
            with_app(hwnd, App::hide_to_tray);
            return 0;
        }
        HIDE_TOOLTIP => {
            hide_tooltip(hwnd);
            return 0;
        }
        TRAY_CALLBACK => {
            let event = (lparam & 0xffff) as u32;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT | NIN_KEYSELECT => {
                    with_app(hwnd, App::restore_from_tray);
                }
                NIN_BALLOONUSERCLICK => {
                    with_app(hwnd, App::balloon_clicked);
                }
                WM_CONTEXTMENU => {
                    post(hwnd, SHOW_TRAY_MENU);
                }
                _ => {}
            }
            return 0;
        }
        WM_COPYDATA => {
            // wParam names the sender's window; a sender that is not one of our own
            // instances is ignored and, like a message that cannot be decoded, gets 0.
            let event = if single_instance::sender_is_genuine(wparam) {
                // SAFETY: lparam is the LPARAM of the WM_COPYDATA message being handled.
                unsafe { single_instance::decode_copy_data(lparam) }
            } else {
                None
            };
            let mut in_tray = false;
            match event {
                // An update replaces this exe: exit for good, as "Exit" in the
                // notification area menu does, and tell where the window was.
                Some(CopyDataEvent::QuitForUpdate) => {
                    in_tray = with_app(hwnd, |app| {
                        let in_tray = app.is_hidden_to_tray();
                        app.execute(Command::CloseWindow);
                        in_tray
                    })
                    .unwrap_or_else(|| {
                        post_close(hwnd);
                        false
                    });
                }
                Some(CopyDataEvent::SelectProcess(key)) => {
                    with_app(hwnd, |app| app.on_forwarded_select(key));
                }
                Some(CopyDataEvent::RequestedTab(tab)) => {
                    with_app(hwnd, |app| app.on_forwarded_tab(tab));
                }
                None => {}
            }
            return single_instance::copy_data_reply(event, in_tray);
        }
        WHO_RESULT => {
            with_app(hwnd, App::on_who_result);
            return 0;
        }
        HANDLE_CLOSED => {
            // The report may open dialogs: it runs after the app was released.
            if let Some((language, error)) = with_app(hwnd, App::on_handle_closed).flatten() {
                crate::app::report_close_failure(hwnd, language, &error);
            }
            return 0;
        }
        crate::app::STARTUP_RESULT => {
            // The dialogs run after the app was released: they pump messages.
            if let Some(prompts) = with_app(hwnd, App::on_startup_result) {
                for prompt in prompts {
                    prompt.show();
                }
                // A prompt may have changed the autostart entry.
                with_app(hwnd, App::refresh_settings);
            }
            return 0;
        }
        WM_DROPFILES => {
            let paths = take_dropped_files(wparam as HDROP);
            with_app(hwnd, |app| app.on_files_dropped(paths));
            return 0;
        }
        integration::SETTINGS_REFRESH => {
            with_app(hwnd, App::refresh_settings);
            return 0;
        }
        integration::ASYNC_RESULT => {
            integration::show_pending_errors(hwnd);
            return 0;
        }
        actions_ui::REQUEST => {
            if let Some(Some((ui, request, skip))) = with_app(hwnd, App::take_action_request) {
                let effect = ui.run(request, skip);
                with_app(hwnd, |app| app.apply_action_effect(effect));
            }
            return 0;
        }
        actions_ui::COMPLETED => {
            if let Some(Some((ui, report))) = with_app(hwnd, App::take_action_report) {
                let effect = ui.finish(report);
                with_app(hwnd, |app| app.apply_action_effect(effect));
            }
            return 0;
        }
        WM_GETOBJECT if lparam as i32 == windows::Win32::UI::Accessibility::UiaRootObjectId => {
            if let Some(lresult) = with_app(hwnd, |app| app.on_get_object(wparam, lparam)) {
                return lresult;
            }
        }
        WM_ACTIVATE => {
            if (wparam & 0xffff) as u32 == WA_INACTIVE {
                hide_tooltip(hwnd);
            }
        }
        WM_SETFOCUS => {
            with_app(hwnd, App::on_focus_change);
            return 0;
        }
        UIA_ACTION => {
            if with_app(hwnd, App::process_uia_actions).is_none() {
                post(hwnd, UIA_ACTION);
            }
            return 0;
        }
        WM_CLOSE => {
            // Release the single-instance mutex early so elevated relaunches (RestartAsAdmin)
            // never race against the shutting-down instance.
            INSTANCE_GUARD.with(|slot| *slot.borrow_mut() = None);
            with_app(hwnd, App::on_close);
        }
        WM_DESTROY => {
            with_app(hwnd, App::on_destroy);
            // SAFETY: The window is being destroyed on the owning message-loop thread.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        WM_NCDESTROY => {
            // SAFETY: No later message may borrow the app through a destroyed HWND.
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        }
        other if other != 0 && other == ACTIVATE_MSG.get() => {
            with_app(hwnd, App::restore_from_tray);
            return 0;
        }
        other if other != 0 && other == TASKBAR_CREATED_MSG.get() => {
            with_app(hwnd, App::on_taskbar_created);
            return 0;
        }
        _ => {}
    }
    // SAFETY: All arguments are provided by Windows for this callback.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Arms or cancels the one-shot hover delay of the tooltip.
pub fn tooltip_timer(hwnd: HWND, start: bool) {
    // SAFETY: This UI thread owns hwnd and the timer uses WM_TIMER, no callback.
    unsafe {
        if start {
            SetTimer(
                hwnd,
                crate::tooltip::TOOLTIP_TIMER,
                crate::tooltip::TOOLTIP_DELAY_MS,
                None,
            );
        } else {
            KillTimer(hwnd, crate::tooltip::TOOLTIP_TIMER);
        }
    }
}

pub fn animation_timer(hwnd: HWND, active: bool) {
    // SAFETY: This UI thread owns hwnd and the timer uses WM_TIMER, no callback.
    unsafe {
        if active {
            SetTimer(hwnd, MOTION_TIMER, 15, None);
        } else {
            KillTimer(hwnd, MOTION_TIMER);
        }
    }
}

fn paint(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let fallback = with_app(hwnd, |app| (!app.has_frame()).then(background_color))
        .unwrap_or_else(|| Some(background_color()));
    // SAFETY: BeginPaint initializes the structure. Its DC and stock brush remain valid
    // through FillRect, and EndPaint balances the call.
    unsafe {
        let dc = BeginPaint(hwnd, &mut paint);
        if !dc.is_null()
            && let Some(color) = fallback
        {
            SetDCBrushColor(dc, color);
            FillRect(dc, &paint.rcPaint, GetStockObject(DC_BRUSH));
        }
        EndPaint(hwnd, &paint);
    }
    with_app(hwnd, App::paint);
}

pub fn set_theme(theme: Theme) {
    WINDOW_THEME.set(Some(theme));
}

pub fn set_compact_flag(compact: bool) {
    WINDOW_COMPACT.set(compact);
}

pub fn set_minimize_to_tray_flag(enabled: bool) {
    WINDOW_MINIMIZE_TO_TRAY.set(enabled);
}

pub fn set_topmost(hwnd: HWND, topmost: bool) {
    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    // SAFETY: `hwnd` is live and `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE` only changes z-order.
    unsafe {
        SetWindowPos(
            hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn enter_compact_size(hwnd: HWND) {
    // SAFETY: Unmaximizes if needed and resizes the outer frame so the client area is ~300x180 DIP.
    unsafe {
        if IsZoomed(hwnd) != 0 {
            ShowWindow(hwnd, SW_SHOWNORMAL);
        }
        let dpi = dpi_for_window(hwnd);
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: dpi.pixels(COMPACT_WIDTH),
            bottom: dpi.pixels(COMPACT_HEIGHT),
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, dpi.value());
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOACTIVATE,
        );
    }
}

pub fn exit_compact_size(hwnd: HWND, placement: Option<Placement>) {
    if let Some(placement) = placement {
        restore_placement(hwnd, placement, false);
        return;
    }
    // SAFETY: Restores default window dimensions when no prior placement was recorded.
    unsafe {
        let dpi = dpi_for_window(hwnd);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            dpi.pixels(m::DEFAULT_WIDTH as f32),
            dpi.pixels(m::DEFAULT_HEIGHT as f32),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn hide_window(hwnd: HWND) {
    // SAFETY: Hides the live top-level window to the notification area.
    unsafe { ShowWindow(hwnd, SW_HIDE) };
}

pub fn restore_and_activate(hwnd: HWND) {
    // SAFETY: Restores a hidden or minimized window and brings it to the foreground.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        SetForegroundWindow(hwnd);
    }
}

/// Runs the queued phase 4 dialogs with no borrow of the application held.
fn run_requests(hwnd: HWND, app: &RefCell<App>) {
    loop {
        let pending = app.borrow_mut().take_request();
        let Some((ui, request)) = pending else {
            break;
        };
        let followup = crate::requests::run(&ui, request);
        app.borrow_mut().apply_followup(followup);
    }
    let _ = hwnd;
}

fn run_pending_dialog(hwnd: HWND, app: &RefCell<App>, dialog: PendingDialog) {
    let (language, theme, numbers, cpu) = {
        let borrowed = app.borrow();
        (
            borrowed.language(),
            borrowed.theme(),
            borrowed.numbers(),
            borrowed.self_cpu_percent(),
        )
    };
    match dialog {
        PendingDialog::NewTask => run_task::show_run_task_dialog(hwnd, language, theme),
        PendingDialog::ReplaceTaskManager => ifeo::toggle_from_ui(hwnd, language),
        PendingDialog::Install(choice) => install::install_from_ui(hwnd, language, choice),
        PendingDialog::Uninstall => install::uninstall_from_ui(hwnd, language),
        PendingDialog::RepairIntegration => ifeo::repair_from_ui(hwnd, language),
        PendingDialog::About => about::show_about_dialog(hwnd, cpu, language, &numbers),
        PendingDialog::CloseHandle(key, handle) => {
            let ui = actions_ui::Ui { hwnd, language };
            if crate::app::confirm_close_handle(&ui) {
                app.borrow_mut().start_close_handle(key, handle);
            }
        }
        PendingDialog::Export => {
            if let Some((path, format)) = App::p5_run_export_dialog(hwnd, language) {
                app.borrow_mut().start_export(path, format);
            }
        }
        PendingDialog::VirusTotal => {
            let state = app.borrow().vt_dialog_state();
            let action = App::p5_run_vt_dialog(hwnd, state);
            app.borrow_mut().on_vt_action(action);
        }
        PendingDialog::BrowseFile => {
            if let Some(path) = crate::who::pick_file(hwnd, language.get(Key::WhoBrowseTitle)) {
                app.borrow_mut().on_files_dropped(vec![path]);
            }
        }
    }
    // A dialog may have changed what the Settings page shows (a cancelled UAC changes nothing,
    // so the switch goes back to what the registry says).
    app.borrow_mut().refresh_settings();
}

fn background_color() -> u32 {
    WINDOW_THEME
        .get()
        .map_or(0xffffff, |theme| theme.background.colorref())
}

/// The top-bar search sits on a solid `surface` field; the palette edit sits on `background`.
fn search_colors(dc: HDC, theme: Theme, search: bool) -> LRESULT {
    let fill = if search {
        theme.surface
    } else {
        theme.background
    };
    // SAFETY: WM_CTLCOLOREDIT supplies the edit control's live paint DC. A stock
    // DC_BRUSH remains valid after this message and requires no deletion.
    unsafe {
        SetTextColor(dc, theme.text.colorref());
        SetBkColor(dc, fill.colorref());
        SetDCBrushColor(dc, fill.colorref());
        GetStockObject(DC_BRUSH) as LRESULT
    }
}

fn mouse(hwnd: HWND, event: MouseEvent) {
    with_app(hwnd, |app| app.mouse(event));
}

fn track_mouse_leave(hwnd: HWND) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: The initialized tracking structure names the live window.
    unsafe { TrackMouseEvent(&mut track) };
}

fn on_wheel(hwnd: HWND, wparam: WPARAM, horizontal: bool) {
    let mut lines = 3u32;
    // SAFETY: SPI_GETWHEELSCROLL* writes a UINT to the supplied buffer.
    unsafe {
        SystemParametersInfoW(
            if horizontal {
                SPI_GETWHEELSCROLLCHARS
            } else {
                SPI_GETWHEELSCROLLLINES
            },
            0,
            (&mut lines as *mut u32).cast(),
            0,
        );
    }
    let delta = (wparam >> 16) as i16;
    mouse(
        hwnd,
        MouseEvent::Wheel {
            delta: if horizontal {
                delta.saturating_neg()
            } else {
                delta
            },
            horizontal: horizontal || modifiers().shift,
            lines: (lines != WHEEL_PAGESCROLL).then_some(lines),
        },
    );
}

fn packed_point(lparam: LPARAM) -> POINT {
    POINT {
        x: i32::from(lparam as i16),
        y: i32::from((lparam >> 16) as i16),
    }
}

fn dpi_for_window(hwnd: HWND) -> Dpi {
    // SAFETY: The HWND is a live window owned by the UI thread.
    Dpi::new(unsafe { GetDpiForWindow(hwnd) })
}

fn client_point(hwnd: HWND, lparam: LPARAM) -> Point {
    let point = packed_point(lparam);
    let dpi = dpi_for_window(hwnd);
    Point {
        x: dpi.dips(point.x),
        y: dpi.dips(point.y),
    }
}

pub fn client_to_screen(hwnd: HWND, point: Point, dpi: Dpi) -> POINT {
    let mut point = POINT {
        x: dpi.pixels(point.x),
        y: dpi.pixels(point.y),
    };
    // SAFETY: The HWND is live and the point is writable.
    unsafe { ClientToScreen(hwnd, &mut point) };
    point
}

pub fn screen_to_client(hwnd: HWND, mut point: POINT, dpi: Dpi) -> Point {
    // SAFETY: The HWND is live and the point is writable.
    unsafe { ScreenToClient(hwnd, &mut point) };
    Point {
        x: dpi.dips(point.x),
        y: dpi.dips(point.y),
    }
}

/// Drops the tooltip. The delay timer is cancelled at once; when the app is borrowed (a
/// reentrant message) the rest is retried from the queue instead of being lost.
fn hide_tooltip(hwnd: HWND) {
    tooltip_timer(hwnd, false);
    if with_app(hwnd, App::hide_tooltip).is_none() {
        post(hwnd, HIDE_TOOLTIP);
    }
}

fn post(hwnd: HWND, message: u32) {
    // SAFETY: PostMessageW only queues integer parameters and fails harmlessly
    // if the HWND is being destroyed.
    unsafe { PostMessageW(hwnd, message, 0, 0) };
}

pub fn post_snapshot(hwnd: isize) {
    post(hwnd as HWND, SNAPSHOT);
}
pub fn post_menu(hwnd: HWND) {
    post(hwnd, SHOW_MENU);
}
pub fn post_dialog(hwnd: HWND) {
    post(hwnd, RUN_DIALOG);
}
pub fn post_who_result(hwnd: isize) {
    post(hwnd as HWND, WHO_RESULT);
}
pub fn post_handle_closed(hwnd: isize) {
    post(hwnd as HWND, HANDLE_CLOSED);
}
pub fn post_close(hwnd: HWND) {
    post(hwnd, WM_CLOSE);
}

/// Lets the window receive dropped files, also from a non-elevated Explorer when this
/// process is elevated.
pub fn accept_file_drops(hwnd: HWND) {
    // SAFETY: The window belongs to this process and thread; the optional filter output is
    // null. DragAcceptFiles only sets an extended style.
    unsafe {
        for message in [WM_DROPFILES, WM_COPYGLOBALDATA] {
            ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, null_mut());
        }
        DragAcceptFiles(hwnd, 1);
    }
}

/// Reads the paths of a `WM_DROPFILES` drop (at most [`MAX_DROPPED`]) and releases it.
fn take_dropped_files(drop: HDROP) -> Vec<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut paths = Vec::new();
    // SAFETY: `drop` is the HDROP of the WM_DROPFILES being handled. A null buffer asks for
    // the count; the name buffers are sized from the reported lengths plus the terminator,
    // and the drop is released once with DragFinish.
    unsafe {
        let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0) as usize;
        for index in 0..count.min(MAX_DROPPED) {
            let length = DragQueryFileW(drop, index as u32, null_mut(), 0) as usize;
            let mut buffer = vec![0_u16; length + 1];
            let copied =
                DragQueryFileW(drop, index as u32, buffer.as_mut_ptr(), buffer.len() as u32);
            if copied > 0 {
                paths.push(std::path::PathBuf::from(std::ffi::OsString::from_wide(
                    &buffer[..copied as usize],
                )));
            }
        }
        DragFinish(drop);
    }
    paths
}

pub fn invalidate(hwnd: HWND) {
    // SAFETY: Null invalidates the entire client area without erasing it.
    unsafe { InvalidateRect(hwnd, null(), 0) };
}

pub fn focus(hwnd: HWND) {
    // SAFETY: The window belongs to the calling UI thread.
    unsafe { SetFocus(hwnd) };
}

pub fn capture(hwnd: HWND) {
    // SAFETY: The caller is handling mouse input on the owning window thread.
    unsafe { SetCapture(hwnd) };
}

/// Whether `hwnd` holds the mouse capture (a drag in progress).
pub fn has_capture(hwnd: HWND) -> bool {
    // SAFETY: GetCapture reads the capture of this UI thread.
    unsafe { GetCapture() == hwnd }
}

/// Whether `hwnd` itself (not one of its child edits) holds the keyboard focus.
pub fn has_focus(hwnd: HWND) -> bool {
    // SAFETY: GetFocus reads the focus of this UI thread.
    unsafe { GetFocus() == hwnd }
}

pub fn release_capture(hwnd: HWND) {
    // SAFETY: Both calls refer to mouse capture on this UI thread.
    unsafe {
        if GetCapture() == hwnd {
            ReleaseCapture();
        }
    }
}

pub fn start_save_timer(hwnd: HWND) {
    // SAFETY: The timer is associated with a live HWND on this thread. Null uses WM_TIMER.
    unsafe { SetTimer(hwnd, SAVE_TIMER, SAVE_DELAY_MS, None) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub size: (u32, u32),
    pub dpi: Dpi,
    pub minimized: bool,
}

pub fn geometry(hwnd: HWND) -> Geometry {
    let mut rect = RECT::default();
    // SAFETY: The window is live and the RECT is writable.
    let minimized = unsafe {
        GetClientRect(hwnd, &mut rect);
        IsIconic(hwnd) != 0
    };
    Geometry {
        size: (rect.right.max(1) as u32, rect.bottom.max(1) as u32),
        dpi: dpi_for_window(hwnd),
        minimized,
    }
}

pub fn placement(hwnd: HWND, previous: Option<Placement>) -> Option<Placement> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: The window is live and the length-tagged placement structure is writable.
    if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
        return previous;
    }
    let rect = placement.rcNormalPosition;
    let maximized = if placement.showCmd == SW_SHOWMINIMIZED as u32 {
        placement.flags & WPF_RESTORETOMAXIMIZED != 0 || previous.is_some_and(|p| p.maximized)
    } else {
        placement.showCmd == SW_SHOWMAXIMIZED as u32
    };
    Some(Placement {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        maximized,
    })
}

fn restore_placement(hwnd: HWND, placement: Placement, hidden: bool) {
    let rect = RECT {
        left: placement.x,
        top: placement.y,
        right: placement.x + placement.width,
        bottom: placement.y + placement.height,
    };
    // SAFETY: Both Win32 calls receive initialized structures. Discarding placements
    // entirely outside connected monitors leaves the default visible window bounds.
    unsafe {
        if MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).is_null() {
            return;
        }
        let position = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: if hidden {
                SW_HIDE
            } else if placement.maximized {
                SW_SHOWMAXIMIZED
            } else {
                SW_SHOWNORMAL
            } as u32,
            rcNormalPosition: rect,
            ..Default::default()
        };
        SetWindowPlacement(hwnd, &position);
    }
}

pub fn windows_directory() -> String {
    let mut path = [0; 512];
    // SAFETY: The buffer is writable for the supplied character count.
    let length = unsafe { GetWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 || length >= path.len() {
        return crate::view_model::DEFAULT_WINDOWS_DIRECTORY.into();
    }
    String::from_utf16_lossy(&path[..length])
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
}

pub struct SearchEdit {
    hwnd: HWND,
    font: HFONT,
    font_dpi: Option<Dpi>,
    variable_font: bool,
    cue: String,
}

impl SearchEdit {
    pub fn new(parent: HWND, language: Language) -> Result<Self> {
        Self::with_cue(parent, SEARCH_ID, language.get(Key::Search))
    }

    pub fn palette(parent: HWND, language: Language) -> Result<Self> {
        Self::with_cue(parent, PALETTE_ID, language.get(Key::PaletteCue))
    }

    /// The text field of the "Who uses…" bar: a file path or text to find in handle names.
    pub fn free_text(parent: HWND, cue: &str) -> Result<Self> {
        let edit = Self::with_cue(parent, FIELD_ID, cue)?;
        // SAFETY: The edit was just created on this thread.
        unsafe { ShowWindow(edit.hwnd, SW_HIDE) };
        Ok(edit)
    }

    /// The module filter of the details pane (hidden until the Modules tab shows it).
    pub fn details_filter(parent: HWND, language: Language) -> Result<Self> {
        let edit = Self::with_cue(parent, DETAILS_FILTER_ID, language.get(Key::ModFilterCue))?;
        // SAFETY: The edit was just created on this thread.
        unsafe { ShowWindow(edit.hwnd, SW_HIDE) };
        Ok(edit)
    }

    /// The port field of the Diagnosis tab: digits only, at most five.
    pub fn port(parent: HWND) -> Result<Self> {
        let edit = Self::with_cue(parent, PORT_ID, "80")?;
        // SAFETY: The edit was just created on this thread; the limit is an integer.
        unsafe {
            SendMessageW(edit.hwnd, EM_SETLIMITTEXT, 5, 0);
            SetWindowLongPtrW(
                edit.hwnd,
                GWL_STYLE,
                GetWindowLongPtrW(edit.hwnd, GWL_STYLE) | ES_NUMBER as isize,
            );
            ShowWindow(edit.hwnd, SW_HIDE);
        }
        Ok(edit)
    }

    /// Changes the grey hint shown while the field is empty.
    pub fn set_cue(&mut self, cue: &str) {
        if self.cue == cue {
            return;
        }
        cue.clone_into(&mut self.cue);
        let cue = wide(cue);
        // SAFETY: The edit is live and terminated text is copied during the synchronous call.
        unsafe { SendMessageW(self.hwnd, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM) };
    }

    fn with_cue(parent: HWND, id: usize, cue: &str) -> Result<Self> {
        let text = cue.to_owned();
        let cue = wide(cue);
        // SAFETY: The parent is live, both strings are terminated, and the edit control
        // copies the cue during the synchronous SendMessageW call.
        unsafe {
            let instance = GetModuleHandleW(null());
            let hwnd = CreateWindowExW(
                0,
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                0,
                0,
                0,
                0,
                parent,
                id as HMENU,
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(Error::from_thread());
            }
            SendMessageW(hwnd, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
            SendMessageW(hwnd, EM_SETLIMITTEXT, MAX_SEARCH, 0);
            Ok(Self {
                hwnd,
                font: null_mut(),
                font_dpi: None,
                variable_font: false,
                cue: text,
            })
        }
    }

    pub fn update_font(&mut self, dpi: Dpi, variable: bool) {
        if self.font_dpi == Some(dpi) && self.variable_font == variable {
            return;
        }
        let family = if variable {
            w!("Segoe UI Variable Text")
        } else {
            w!("Segoe UI")
        };
        // SAFETY: The font name is terminated. WM_SETFONT synchronously detaches the old
        // font before we delete it.
        unsafe {
            let font = CreateFontW(
                -dpi.pixels(m::BODY_TEXT),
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
                family,
            );
            if font.is_null() {
                return;
            }
            SendMessageW(self.hwnd, WM_SETFONT, font as WPARAM, 1);
            let margin = dpi.pixels(m::CELL_PAD).max(0) as isize;
            SendMessageW(
                self.hwnd,
                EM_SETMARGINS,
                (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM,
                margin | (margin << 16),
            );
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            self.font = font;
            self.font_dpi = Some(dpi);
            self.variable_font = variable;
        }
    }

    pub fn place(&self, rect: Rect, dpi: Dpi) {
        let x = dpi.pixels(rect.left) + 1;
        let width = dpi.pixels(rect.right) - x - 1;
        let y = dpi.pixels(rect.top + (rect.height() - m::SEARCH_LINE_HEIGHT) / 2.0);
        // SAFETY: The edit HWND is a live child and the position is in client pixels.
        unsafe {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                x,
                y,
                width.max(1),
                dpi.pixels(m::SEARCH_LINE_HEIGHT),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn invalidate(&self) {
        invalidate(self.hwnd);
    }
    pub fn set_visible(&self, visible: bool) {
        // SAFETY: The child edit control HWND is live on this UI thread.
        unsafe { ShowWindow(self.hwnd, if visible { SW_SHOW } else { SW_HIDE }) };
    }
    /// Shows the edit again without activating or moving focus.
    pub fn show_no_activate(&self) {
        // SAFETY: The child edit control HWND is live on this UI thread.
        unsafe { ShowWindow(self.hwnd, SW_SHOWNA) };
    }
    pub fn focus(&self) {
        focus(self.hwnd);
    }

    pub fn has_focus(&self) -> bool {
        // SAFETY: The function returns the focus HWND for this calling UI thread.
        unsafe { GetFocus() == self.hwnd }
    }

    pub fn text(&self) -> String {
        let mut buffer = [0; MAX_SEARCH + 1];
        // SAFETY: The initialized buffer is large enough for the edit's text limit and terminator.
        let length = unsafe { GetWindowTextW(self.hwnd, buffer.as_mut_ptr(), buffer.len() as i32) }
            .max(0) as usize;
        String::from_utf16_lossy(&buffer[..length])
    }

    pub fn select_all(&self) {
        // SAFETY: EM_SETSEL takes integer offsets and -1 selects through the end.
        unsafe { SendMessageW(self.hwnd, EM_SETSEL, 0, -1) };
    }

    pub fn clear(&self) {
        // SAFETY: SetWindowTextW reads the static terminated empty string.
        unsafe { SetWindowTextW(self.hwnd, w!("")) };
    }

    pub fn set_text(&self, value: &str) {
        let value = wide(value);
        // SAFETY: Both synchronous messages use this edit HWND, and value is terminated.
        unsafe {
            SetWindowTextW(self.hwnd, value.as_ptr());
            let end = GetWindowTextLengthW(self.hwnd);
            SendMessageW(self.hwnd, EM_SETSEL, end as WPARAM, end as LPARAM);
        }
    }

    pub fn forward_char(&self, wparam: WPARAM, lparam: LPARAM) {
        // SAFETY: The parameters came from WM_CHAR and the edit belongs to this UI thread.
        unsafe { SendMessageW(self.hwnd, WM_CHAR, wparam, lparam) };
    }
}

impl Drop for SearchEdit {
    fn drop(&mut self) {
        // SAFETY: If the parent still exists, destroy the child before releasing its font.
        // Each non-null font was created and is uniquely owned by this object.
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}
