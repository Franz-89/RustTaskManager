use std::{mem::size_of, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HWND},
        Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    },
    core::PCWSTR,
    w,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    pub const fn rgb(rgb: u32) -> Self {
        Self((rgb << 8) | 0xff)
    }

    pub fn channels(self) -> [f32; 4] {
        self.0.to_be_bytes().map(|value| f32::from(value) / 255.0)
    }

    pub fn colorref(self) -> u32 {
        let [red, green, blue, _] = self.0.to_be_bytes();
        u32::from_le_bytes([red, green, blue, 0])
    }

    pub fn mix(self, overlay: Self, fraction: f32) -> Self {
        let base = self.0.to_be_bytes();
        let overlay = overlay.0.to_be_bytes();
        Self(u32::from_be_bytes(std::array::from_fn(|i| {
            (f32::from(base[i]) + (f32::from(overlay[i]) - f32::from(base[i])) * fraction).round()
                as u8
        })))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub background: Color,
    pub surface: Color,
    pub border: Color,
    pub text: Color,
    pub secondary: Color,
    pub hover: Color,
    pub selected: Color,
    pub accent: Color,
    pub heat: Color,
    pub heat_alpha: f32,
    pub warning: Color,
    pub graphs: [Color; 5],
}

impl Theme {
    pub fn current() -> Self {
        let dark = registry_dword(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
        ) == Some(0);
        let accent = registry_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
            .map_or(Color::rgb(0x0067c0), |abgr| {
                let [r, g, b, _] = abgr.to_le_bytes();
                Color(u32::from_be_bytes([r, g, b, 255]))
            });
        Self::new(dark, accent)
    }

    pub fn new(dark: bool, accent: Color) -> Self {
        let [background, surface, border, text, secondary, hover, warning] = if dark {
            [
                0x1c1c1e, 0x232326, 0x34353a, 0xe8e8ea, 0x9a9ca3, 0x2a2b2f, 0xff99a4,
            ]
        } else {
            [
                0xffffff, 0xf7f7f8, 0xe4e5e8, 0x1b1c1f, 0x5c5f66, 0xf0f2f5, 0xc42b1c,
            ]
        }
        .map(Color::rgb);
        let mut graphs = [
            accent,
            Color::rgb(0x8e5cd9),
            Color::rgb(0x2e9e6a),
            Color::rgb(0xc27c0e),
            Color::rgb(0xd9468c),
        ];
        if dark {
            graphs = graphs.map(|color| color.mix(Color::rgb(0xffffff), 0.15));
        }
        Self {
            dark,
            background,
            surface,
            border,
            text,
            secondary,
            hover,
            warning,
            accent,
            selected: background.mix(accent, if dark { 0.28 } else { 0.16 }),
            heat: Color::rgb(0xf5a623),
            heat_alpha: if dark { 0.28 } else { 0.32 },
            graphs,
        }
    }

    pub(crate) fn apply_title_bar(self, window: HWND) {
        let enabled = i32::from(self.dark);
        // SAFETY: The caller owns a valid HWND. The value is a Win32 BOOL of the expected size.
        unsafe {
            let status = DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&enabled as *const i32).cast(),
                size_of::<i32>() as u32,
            );
            if status < 0 {
                // Older Windows 10 builds used attribute 19 for the same BOOL.
                DwmSetWindowAttribute(
                    window,
                    19,
                    (&enabled as *const i32).cast(),
                    size_of::<i32>() as u32,
                );
            }
        }
    }
}

fn registry_dword(path: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: Both strings are static and NUL terminated, and the DWORD buffer is writable.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            name,
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS && size == size_of::<u32>() as u32).then_some(value)
}
