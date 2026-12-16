use crate::{
    app::App,
    commands::{Command, Navigation},
    metrics::{self as m, Dpi, Point, Rect},
    settings::{Placement, Settings},
    strings::{Key, Language, wide},
    table::{Modifiers, MouseEvent},
    theme::Theme,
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
            LibraryLoader::GetModuleHandleW,
            SystemInformation::GetWindowsDirectoryW,
            Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL},
        },
        UI::{
            Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETSEL, WM_MOUSELEAVE},
            HiDpi::{GetDpiForSystem, GetDpiForWindow},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
    w,
};

const CLASS_NAME: PCWSTR = w!("RustTaskManagerWindow");
const SNAPSHOT: u32 = WM_APP + 1;
const GEOMETRY: u32 = WM_APP + 2;
const SEARCH_CHANGED: u32 = WM_APP + 3;
const SHOW_MENU: u32 = WM_APP + 4;
const SETTING_CHANGED: u32 = WM_APP + 5;
const CAPTURE_LOST: u32 = WM_APP + 6;
const SAVE_TIMER: usize = 1;
const SAVE_DELAY_MS: u32 = 600;
const SEARCH_ID: usize = 1;
const MAX_SEARCH: usize = 1024;
const WHEEL_PAGESCROLL: u32 = u32::MAX;

thread_local! {
    static WINDOW_THEME: Cell<Option<Theme>> = const { Cell::new(None) };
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
            UnregisterClassW(CLASS_NAME, self.instance);
        }
    }
}

pub fn run() -> Result<()> {
    // SAFETY: The pseudo-handle refers to the current thread and is valid for SetThreadPriority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let theme = Theme::current();
    set_theme(theme);
    let language = Language::current();
    let window = show_window(language)?;
    theme.apply_title_bar(window.hwnd);

    let settings = Settings::load();
    if let Some(placement) = settings.placement {
        restore_placement(window.hwnd, placement);
    }
    let app = RefCell::new(App::new(window.hwnd, settings, language, theme)?);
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
    app.borrow_mut().save_settings(true);
    result
}

fn show_window(language: Language) -> Result<MainWindow> {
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
            lpszClassName: CLASS_NAME,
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
            CLASS_NAME,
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
        ShowWindow(window.hwnd, SW_SHOWNORMAL);
        UpdateWindow(window.hwnd);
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
            if let Some((menu, point)) = pending
                && let Some(command) = menu.open(hwnd, point)
            {
                app.borrow_mut().execute(command);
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
    let searching = app.search_has_focus();
    let Modifiers { ctrl, shift } = modifiers();
    let key = message.wParam as u16;
    if message.message == WM_SYSKEYDOWN && key != VK_F10 {
        return false;
    }
    let command = match key {
        VK_F if ctrl => Command::FocusSearch,
        VK_OEM_2 if !searching && !ctrl && !shift && !alt_down() && slash_key() => {
            Command::FocusSearch
        }
        VK_ESCAPE if !ctrl && !shift => Command::ClearSearch,
        VK_K if ctrl => Command::OpenCommandPalette,
        VK_TAB if ctrl => {
            app.switch_tab();
            return true;
        }
        VK_TAB if searching => Command::FocusTable,
        VK_TAB => Command::FocusSearch,
        VK_F5 => Command::SampleNow,
        VK_F10 if !shift => {
            app.open_overflow();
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
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            paint(hwnd);
            return 0;
        }
        WM_SIZE | WM_MOVE => {
            post(hwnd, GEOMETRY);
            return 0;
        }
        WM_GETMINMAXINFO => {
            // SAFETY: Windows provides a writable MINMAXINFO for the duration of this callback.
            unsafe {
                let info = &mut *(lparam as *mut MINMAXINFO);
                let dpi = Dpi::new(GetDpiForWindow(hwnd));
                info.ptMinTrackSize.x = dpi.pixels(m::MIN_WIDTH as f32);
                info.ptMinTrackSize.y = dpi.pixels(m::MIN_HEIGHT as f32);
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
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            post(hwnd, SETTING_CHANGED)
        }
        WM_CTLCOLOREDIT => {
            if let Some(theme) = WINDOW_THEME.get() {
                return search_colors(wparam as HDC, theme);
            }
        }
        WM_COMMAND if wparam & 0xffff == SEARCH_ID && (wparam >> 16) as u32 == EN_CHANGE => {
            post(hwnd, SEARCH_CHANGED);
            return 0;
        }
        WM_CHAR if wparam >= 0x20 && wparam != 0x7f => {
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
            mouse(hwnd, MouseEvent::Move(client_point(hwnd, lparam)));
            return 0;
        }
        WM_MOUSELEAVE => {
            mouse(hwnd, MouseEvent::Leave);
            return 0;
        }
        WM_LBUTTONDOWN => {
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
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            on_wheel(hwnd, wparam, message == WM_MOUSEHWHEEL);
            return 0;
        }
        WM_CONTEXTMENU if wparam as HWND == hwnd => {
            with_app(hwnd, |app| app.context_menu(packed_point(lparam)));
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
        SETTING_CHANGED => {
            with_app(hwnd, App::on_setting_change);
            return 0;
        }
        CAPTURE_LOST => {
            mouse(hwnd, MouseEvent::CaptureLost);
            return 0;
        }
        WM_CLOSE => {
            with_app(hwnd, App::on_close);
        }
        WM_DESTROY => {
            // SAFETY: The window is being destroyed on the owning message-loop thread.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        WM_NCDESTROY => {
            // SAFETY: No later message may borrow the app through a destroyed HWND.
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        }
        _ => {}
    }
    // SAFETY: All arguments are provided by Windows for this callback.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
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

fn background_color() -> u32 {
    WINDOW_THEME
        .get()
        .map_or(0xffffff, |theme| theme.background.colorref())
}

fn search_colors(dc: HDC, theme: Theme) -> LRESULT {
    // SAFETY: WM_CTLCOLOREDIT supplies the edit control's live paint DC. A stock
    // DC_BRUSH remains valid after this message and requires no deletion.
    unsafe {
        SetTextColor(dc, theme.text.colorref());
        SetBkColor(dc, theme.background.colorref());
        SetDCBrushColor(dc, theme.background.colorref());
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
pub fn post_close(hwnd: HWND) {
    post(hwnd, WM_CLOSE);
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

fn restore_placement(hwnd: HWND, placement: Placement) {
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
            showCmd: if placement.maximized {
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
}

impl SearchEdit {
    pub fn new(parent: HWND, language: Language) -> Result<Self> {
        let cue = wide(language.get(Key::Search));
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
                SEARCH_ID as HMENU,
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

    pub fn invalidate(&self) {
        invalidate(self.hwnd);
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
