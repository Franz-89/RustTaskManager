//! System tray (notification area) icon with a live 16x16 CPU bar graph, tooltip,
//! native context menu, and `TaskbarCreated` recovery after Explorer restarts.

use crate::{
    format::NumberFormat,
    strings::{Key, Language, wide},
    theme::Color,
};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
            DeleteObject, HBITMAP,
        },
        UI::{
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO,
                NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
                NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu,
                GetCursorPos, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING, PostMessageW,
                RegisterWindowMessageW, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
                TPM_RIGHTBUTTON, TrackPopupMenu, WM_NULL,
            },
        },
    },
    w,
};

pub const ICON_SIZE: usize = 16;
/// Number of recent CPU samples displayed as 1-pixel-wide bars inside the 16x16 tray icon.
pub const TRAY_SAMPLES: usize = 12;
const TRAY_ICON_ID: u32 = 1;

const BG_RGBA: [u8; 4] = [0x1c, 0x1c, 0x1e, 0xff];
const BORDER_RGBA: [u8; 4] = [0x54, 0x56, 0x5e, 0xff];
const WARN_COLOR: Color = Color::rgb(0xf5a623);
const HIGH_COLOR: Color = Color::rgb(0xe85d4a);

/// Actions returned by the tray icon's native context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    ToggleAlwaysOnTop,
    Exit,
}

/// Returns the registered window message broadcast by Windows when Explorer recreates the taskbar.
pub fn taskbar_created_message() -> u32 {
    // SAFETY: Static NUL-terminated string.
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// Renders a 16x16 top-down 32-bit BGRA pixel buffer showing a mini CPU bar graph of the
/// most recent [`TRAY_SAMPLES`] values (right-aligned, oldest on the left, newest on the right).
pub fn render_cpu_icon_bgra(samples: &[f32], bar_color: Color) -> [u8; ICON_SIZE * ICON_SIZE * 4] {
    let mut pixels = [0u8; ICON_SIZE * ICON_SIZE * 4];

    // Fill background and 1-pixel border for contrast on both light and dark taskbars.
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let rgba = if x == 0 || y == 0 || x == ICON_SIZE - 1 || y == ICON_SIZE - 1 {
                BORDER_RGBA
            } else {
                BG_RGBA
            };
            put_bgra(&mut pixels, x, y, rgba);
        }
    }

    // Draw up to TRAY_SAMPLES vertical bars inside the 12x12 inner frame (x = 2..14, y = 2..14).
    let inner_left = 2usize;
    let inner_bottom = ICON_SIZE - 2; // exclusive (y = 2..14 -> 12 pixels tall)
    let inner_height = inner_bottom - 2;

    let count = samples.len().min(TRAY_SAMPLES);
    let tail = &samples[samples.len() - count..];
    let start_col = TRAY_SAMPLES - count;

    for (offset, &raw_pct) in tail.iter().enumerate() {
        let pct = if raw_pct.is_finite() {
            raw_pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let mut bar_h = ((pct / 100.0) * inner_height as f32).round() as usize;
        if pct >= 1.0 && bar_h == 0 {
            bar_h = 1;
        }
        bar_h = bar_h.min(inner_height);
        if bar_h == 0 {
            continue;
        }

        let color = if pct >= 90.0 {
            HIGH_COLOR
        } else if pct >= 75.0 {
            WARN_COLOR
        } else {
            bar_color
        };
        let [r, g, b, _] = color.0.to_be_bytes();
        let x = inner_left + start_col + offset;
        for y in (inner_bottom - bar_h)..inner_bottom {
            put_bgra(&mut pixels, x, y, [r, g, b, 0xff]);
        }
    }

    pixels
}

fn put_bgra(pixels: &mut [u8; ICON_SIZE * ICON_SIZE * 4], x: usize, y: usize, rgba: [u8; 4]) {
    let idx = (y * ICON_SIZE + x) * 4;
    pixels[idx] = rgba[2]; // B
    pixels[idx + 1] = rgba[1]; // G
    pixels[idx + 2] = rgba[0]; // R
    pixels[idx + 3] = rgba[3]; // A
}

/// Formats the tray icon tooltip, e.g. `"CPU 12% · Memory 61%"`.
pub fn format_tooltip(
    cpu_percent: f32,
    memory_percent: f32,
    language: Language,
    numbers: &NumberFormat,
) -> String {
    format!(
        "{} {} · {} {}",
        language.get(Key::Cpu),
        numbers.total_percent(f64::from(cpu_percent)),
        language.get(Key::Memory),
        numbers.total_percent(f64::from(memory_percent)),
    )
}

/// Manages a Win32 Shell notification area icon (version 4) owned by the main window.
pub struct TrayIcon {
    hwnd: HWND,
    callback_msg: u32,
    added: bool,
    icon: HICON,
    tip: String,
}

impl TrayIcon {
    /// Creates and registers the tray icon with an initial empty graph and default title tooltip.
    pub fn new(hwnd: HWND, callback_msg: u32, bar_color: Color, language: Language) -> Self {
        let initial_bgra = render_cpu_icon_bgra(&[], bar_color);
        let icon = create_icon_from_bgra(&initial_bgra).unwrap_or(null_mut());
        let tip = language.get(Key::Title).to_owned();
        let mut tray = Self {
            hwnd,
            callback_msg,
            added: false,
            icon,
            tip,
        };
        tray.add();
        tray
    }

    /// Updates the tray icon bitmap and tooltip from the latest CPU history and memory usage.
    pub fn update(
        &mut self,
        samples: &[f32],
        cpu_percent: f32,
        memory_percent: f32,
        bar_color: Color,
        language: Language,
        numbers: &NumberFormat,
    ) {
        self.tip = format_tooltip(cpu_percent, memory_percent, language, numbers);
        let pixels = render_cpu_icon_bgra(samples, bar_color);
        let Some(new_icon) = create_icon_from_bgra(&pixels) else {
            return;
        };

        let old_icon = self.icon;
        self.icon = new_icon;

        if !self.added {
            self.add();
        } else {
            let mut nid = self.base_data();
            nid.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP;
            nid.hIcon = self.icon;
            write_wide(&mut nid.szTip, &self.tip);
            // SAFETY: `nid` is fully initialized with valid cbSize and live HWND/HICON.
            let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
            if ok == 0 {
                // Explorer may have restarted; attempt to re-add.
                self.added = false;
                self.add();
            }
        }

        if !old_icon.is_null() {
            // SAFETY: `old_icon` was previously replaced in Shell_NotifyIconW and is owned here.
            unsafe { DestroyIcon(old_icon) };
        }
    }

    /// Displays a notification balloon attached to the tray icon. Returns `true` when the shell
    /// accepted the notification.
    pub fn show_balloon(&mut self, title: &str, text: &str) -> bool {
        if !self.added {
            self.add();
        }
        if !self.added {
            return false;
        }
        let mut nid = self.base_data();
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
        write_wide(&mut nid.szInfoTitle, title);
        write_wide(&mut nid.szInfo, text);
        // SAFETY: `nid` is initialized with valid cbSize, live HWND, and NUL-terminated UTF-16 buffers.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 }
    }

    /// Re-adds the icon after receiving `TaskbarCreated` (e.g. when Windows Explorer restarts).
    pub fn readd(&mut self) {
        self.added = false;
        self.add();
    }

    fn add(&mut self) {
        if self.icon.is_null() {
            return;
        }
        let mut nid = self.base_data();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = self.callback_msg;
        nid.hIcon = self.icon;
        write_wide(&mut nid.szTip, &self.tip);

        // SAFETY: `nid` is initialized and references the live window and owned icon.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } != 0 {
            let mut version = self.base_data();
            version.Anonymous = NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            };
            // SAFETY: Sets shell notification version 4 on the icon just added.
            unsafe { Shell_NotifyIconW(NIM_SETVERSION, &version) };
            self.added = true;
        }
    }

    fn base_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let nid = self.base_data();
            // SAFETY: Removes our registered tray icon before the window is destroyed.
            unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
            self.added = false;
        }
        if !self.icon.is_null() {
            // SAFETY: Destroys the HICON uniquely owned by this TrayIcon.
            unsafe { DestroyIcon(self.icon) };
            self.icon = null_mut();
        }
    }
}

fn write_wide(dest: &mut [u16], text: &str) {
    dest.fill(0);
    if dest.is_empty() {
        return;
    }
    let mut i = 0;
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        let encoded = ch.encode_utf16(&mut buf);
        if i + encoded.len() >= dest.len() {
            break;
        }
        dest[i..i + encoded.len()].copy_from_slice(encoded);
        i += encoded.len();
    }
    dest[i] = 0;
}

/// Creates a 16x16 Win32 `HICON` from a top-down 32-bit BGRA pixel buffer.
/// Both temporary GDI bitmaps are deleted immediately after `CreateIconIndirect` copies them.
fn create_icon_from_bgra(bgra: &[u8; ICON_SIZE * ICON_SIZE * 4]) -> Option<HICON> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ICON_SIZE as i32,
            biHeight: -(ICON_SIZE as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits = null_mut();
    // SAFETY: `bmi` is initialized; `bits` receives a writable pointer to 16*16*4 bytes.
    let color_bmp: HBITMAP =
        unsafe { CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
    if color_bmp.is_null() || bits.is_null() {
        if !color_bmp.is_null() {
            // SAFETY: Clean up the DIB handle on unexpected null bits.
            unsafe { DeleteObject(color_bmp) };
        }
        return None;
    }

    // SAFETY: `bits` points to `ICON_SIZE * ICON_SIZE * 4` bytes allocated by CreateDIBSection.
    unsafe {
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
    }

    // 1-bpp mask bitmap (all zeros = opaque; per-pixel alpha comes from the 32-bit color DIB).
    let mask_bytes = [0u8; (ICON_SIZE * ICON_SIZE) / 8];
    // SAFETY: `mask_bytes` holds 16x16 monochrome bits (32 bytes, word-aligned rows).
    let mask_bmp: HBITMAP = unsafe {
        CreateBitmap(
            ICON_SIZE as i32,
            ICON_SIZE as i32,
            1,
            1,
            mask_bytes.as_ptr().cast(),
        )
    };
    if mask_bmp.is_null() {
        // SAFETY: Free `color_bmp` before returning.
        unsafe { DeleteObject(color_bmp) };
        return None;
    }

    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    // SAFETY: CreateIconIndirect copies both bitmaps into a new HICON, so deleting them right
    // after is required to avoid GDI handle leaks.
    let icon = unsafe {
        let icon = CreateIconIndirect(&info);
        DeleteObject(mask_bmp);
        DeleteObject(color_bmp);
        icon
    };

    (!icon.is_null()).then_some(icon)
}

/// Opens the native tray context menu (Show, Always on top, Exit) at the cursor position.
pub fn open_tray_menu(hwnd: HWND, always_on_top: bool, language: Language) -> Option<TrayAction> {
    const ID_SHOW: usize = 1;
    const ID_TOPMOST: usize = 2;
    const ID_EXIT: usize = 3;

    // SAFETY: CreatePopupMenu allocates an owned menu handle; all appended strings are NUL-terminated.
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return None;
    }

    let show_label = wide(language.get(Key::TrayShow));
    let topmost_label = wide(language.get(Key::AlwaysOnTop));
    let exit_label = wide(language.get(Key::TrayExit));

    // SAFETY: `menu` is live and each label is NUL-terminated for AppendMenuW.
    unsafe {
        AppendMenuW(menu, MF_STRING, ID_SHOW, show_label.as_ptr());
        AppendMenuW(
            menu,
            MF_STRING | if always_on_top { MF_CHECKED } else { 0 },
            ID_TOPMOST,
            topmost_label.as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, ID_EXIT, exit_label.as_ptr());
    }

    let mut pt = POINT::default();
    // SAFETY: `pt` is writable; SetForegroundWindow + WM_NULL is the standard Win32 pattern
    // so clicking outside the tray popup menu closes it cleanly.
    let selected = unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        cmd
    };

    match selected as usize {
        ID_SHOW => Some(TrayAction::Show),
        ID_TOPMOST => Some(TrayAction::ToggleAlwaysOnTop),
        ID_EXIT => Some(TrayAction::Exit),
        _ => None,
    }
}

/// Renders the application icon artwork at `size` x `size` pixels as `0xAARRGGBB` words in
/// row-major, top-down order: the tray's framed CPU bar graph with a fixed rising load.
///
/// `dark` selects the tray's dark panel (for a dark taskbar); the executable icon uses the
/// light variant so it also reads on light backgrounds.
pub fn render_icon_rgba(size: u32, dark: bool) -> Vec<u32> {
    const LOAD: [f32; TRAY_SAMPLES] = [
        20.0, 35.0, 28.0, 45.0, 40.0, 58.0, 52.0, 66.0, 60.0, 78.0, 72.0, 92.0,
    ];
    let (background, border, bar) = if dark {
        (BG_RGBA, BORDER_RGBA, Color::rgb(0x2ecc71))
    } else {
        (
            [0xf3, 0xf3, 0xf5, 0xff],
            [0x7a, 0x7c, 0x86, 0xff],
            Color::rgb(0x0067c0),
        )
    };
    let pack = |[r, g, b, a]: [u8; 4]| u32::from_be_bytes([a, r, g, b]);
    let size = size.max(1) as usize;
    let mut pixels = vec![pack(background); size * size];
    // The 16 px artwork has a 1 px frame and a 1 px gap; scale both with the icon.
    let frame = (size / 16).max(1);
    let inner_left = frame * 2;
    let inner_top = frame * 2;
    let inner_bottom = size.saturating_sub(frame * 2);
    let inner_width = inner_bottom.saturating_sub(inner_left);
    let inner_height = inner_bottom.saturating_sub(inner_top);
    for y in 0..size {
        for x in 0..size {
            if x < frame || y < frame || x >= size - frame || y >= size - frame {
                pixels[y * size + x] = pack(border);
            }
        }
    }
    for (index, &pct) in LOAD.iter().enumerate() {
        let color = if pct >= 90.0 {
            HIGH_COLOR
        } else if pct >= 75.0 {
            WARN_COLOR
        } else {
            bar
        };
        let [r, g, b, _] = color.0.to_be_bytes();
        let left = inner_left + index * inner_width / TRAY_SAMPLES;
        let right = inner_left + (index + 1) * inner_width / TRAY_SAMPLES;
        let height = ((pct / 100.0) * inner_height as f32).round() as usize;
        for y in inner_bottom.saturating_sub(height)..inner_bottom {
            for x in left..right {
                pixels[y * size + x] = pack([r, g, b, 0xff]);
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel_at(buf: &[u8; ICON_SIZE * ICON_SIZE * 4], x: usize, y: usize) -> [u8; 4] {
        let i = (y * ICON_SIZE + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn renders_border_background_and_right_aligned_cpu_bars() {
        let bar = Color::rgb(0x2ecc71);
        let pixels = render_cpu_icon_bgra(&[0.0, 50.0, 100.0], bar);

        // Corner pixel is border color in BGRA order.
        assert_eq!(
            pixel_at(&pixels, 0, 0),
            [BORDER_RGBA[2], BORDER_RGBA[1], BORDER_RGBA[0], 0xff]
        );

        // Leftmost inner column (x = 2) has no sample yet -> background color.
        assert_eq!(
            pixel_at(&pixels, 2, 13),
            [BG_RGBA[2], BG_RGBA[1], BG_RGBA[0], 0xff]
        );

        // Rightmost inner column (x = 13) is 100% -> full height (y = 2..14) in HIGH_COLOR.
        let [hr, hg, hb, _] = HIGH_COLOR.0.to_be_bytes();
        assert_eq!(pixel_at(&pixels, 13, 2), [hb, hg, hr, 0xff]);
        assert_eq!(pixel_at(&pixels, 13, 13), [hb, hg, hr, 0xff]);

        // Second-from-right column (x = 12) is 50% -> half height (6px: y = 8..14) in `bar`.
        let [br, bg, bb, _] = bar.0.to_be_bytes();
        assert_eq!(
            pixel_at(&pixels, 12, 7),
            [BG_RGBA[2], BG_RGBA[1], BG_RGBA[0], 0xff]
        );
        assert_eq!(pixel_at(&pixels, 12, 8), [bb, bg, br, 0xff]);
        assert_eq!(pixel_at(&pixels, 12, 13), [bb, bg, br, 0xff]);
    }

    #[test]
    fn icon_artwork_is_framed_and_fully_opaque_at_every_size() {
        for size in [16u32, 24, 32, 48, 256] {
            let pixels = render_icon_rgba(size, false);
            assert_eq!(pixels.len(), (size * size) as usize);
            assert!(pixels.iter().all(|&p| p >> 24 == 0xff));
            let border = pixels[0];
            assert_eq!(pixels[(size * size - 1) as usize], border);
            assert_ne!(pixels[((size / 2) * size + size / 2) as usize], border);
        }
    }

    #[test]
    fn creates_and_destroys_hicon_from_dib() {
        let pixels = render_cpu_icon_bgra(&[10.0, 25.0, 60.0], Color::rgb(0x0067c0));
        let hicon = create_icon_from_bgra(&pixels).expect("HICON creation should succeed");
        // SAFETY: `hicon` was returned by create_icon_from_bgra and is owned by this test.
        let destroyed = unsafe { DestroyIcon(hicon) };
        assert_ne!(destroyed, 0);
    }

    #[test]
    fn formats_tooltip_with_cpu_and_memory() {
        let fmt = NumberFormat::current(Language::English);
        let tip = format_tooltip(12.4, 60.8, Language::English, &fmt);
        assert_eq!(tip, "CPU 12% · Memory 61%");
    }

    #[test]
    fn write_wide_truncates_and_nul_terminates() {
        let mut buf = [0xffffu16; 6];
        write_wide(&mut buf, "abcdefghi");
        assert_eq!(
            buf,
            [
                b'a' as u16,
                b'b' as u16,
                b'c' as u16,
                b'd' as u16,
                b'e' as u16,
                0
            ]
        );

        // Surrogate pair (U+1F680 takes 2 UTF-16 code units) must not be split.
        let mut emoji_buf = [0xffffu16; 4];
        write_wide(&mut emoji_buf, "ab🚀");
        assert_eq!(emoji_buf, [b'a' as u16, b'b' as u16, 0, 0]);
    }
}
