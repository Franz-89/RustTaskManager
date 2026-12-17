use std::{
    mem::size_of,
    ptr::null_mut,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HWND},
        Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
        Graphics::Gdi::{COLOR_HIGHLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor},
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SystemParametersInfoW,
            },
        },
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

    pub fn luminance(self) -> f32 {
        let [r, g, b, _] = self.channels().map(|c| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        r * 0.2126 + g * 0.7152 + b * 0.0722
    }

    pub fn contrast(self, other: Self) -> f32 {
        let a = self.luminance() + 0.05;
        let b = other.luminance() + 0.05;
        a.max(b) / a.min(b)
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
    pub transparent: bool,
    pub motion: bool,
    pub high_contrast: bool,
    pub accent_text: Color,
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

/// The theme the user picked in the settings; `System` follows Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

static PREFERENCE: AtomicU8 = AtomicU8::new(0);

pub fn set_preference(preference: ThemePreference) {
    PREFERENCE.store(preference as u8, Ordering::Relaxed);
}

pub fn preference() -> ThemePreference {
    match PREFERENCE.load(Ordering::Relaxed) {
        1 => ThemePreference::Light,
        2 => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

pub fn system_prefers_dark() -> bool {
    registry_dword(PERSONALIZE, w!("AppsUseLightTheme")) == Some(0)
}

const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

/// `RTM_THEME` wins over the user's choice, which wins over the system setting.
fn resolve_dark(env: Option<bool>, preference: ThemePreference, system_dark: bool) -> bool {
    env.unwrap_or(match preference {
        ThemePreference::System => system_dark,
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
    })
}

impl Theme {
    pub fn current() -> Self {
        static OVERRIDES: OnceLock<(Option<bool>, bool)> = OnceLock::new();
        let &(forced, opaque) = OVERRIDES.get_or_init(|| {
            (
                match std::env::var("RTM_THEME").as_deref() {
                    Ok("light") => Some(false),
                    Ok("dark") => Some(true),
                    _ => None,
                },
                std::env::var("RTM_TRANSPARENCY").as_deref() == Ok("0"),
            )
        });
        let dark = resolve_dark(forced, preference(), system_prefers_dark());
        let accent = registry_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
            .map_or(Color::rgb(0x0067c0), |abgr| {
                let [r, g, b, _] = abgr.to_le_bytes();
                Color(u32::from_be_bytes([r, g, b, 255]))
            });
        let transparent =
            !opaque && registry_dword(PERSONALIZE, w!("EnableTransparency")) != Some(0);
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let mut motion = 1_i32;
        // SAFETY: SPI writes the documented HIGHCONTRASTW and BOOL outputs synchronously.
        unsafe {
            SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0);
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut motion).cast(), 0);
        }
        let high_contrast = (hc.dwFlags & HCF_HIGHCONTRASTON != 0).then(|| {
            let system = |index| {
                // SAFETY: GetSysColor takes a system color index and returns a COLORREF.
                let [r, g, b, _] = unsafe { GetSysColor(index) }.to_le_bytes();
                Color(u32::from_be_bytes([r, g, b, 255]))
            };
            [
                system(COLOR_WINDOW),
                system(COLOR_WINDOWTEXT),
                system(COLOR_HIGHLIGHT),
            ]
        });
        Self::build(dark, accent, transparent, motion != 0, high_contrast)
    }

    /// Pure theme construction; `high_contrast` is `[window, text, highlight]` when Windows
    /// high contrast is on, and then wins over the chosen light or dark theme.
    fn build(
        dark: bool,
        accent: Color,
        transparent: bool,
        motion: bool,
        high_contrast: Option<[Color; 3]>,
    ) -> Self {
        let mut theme = Self::new(dark, accent);
        theme.transparent = transparent;
        theme.motion = motion;
        if let Some([bg, fg, highlight]) = high_contrast {
            theme = Self {
                dark: bg.luminance() < fg.luminance(),
                high_contrast: true,
                transparent: false,
                motion: false,
                background: bg,
                surface: bg,
                text: fg,
                secondary: fg,
                border: fg,
                warning: fg,
                selected: bg,
                hover: bg,
                accent: highlight,
                accent_text: fg,
                graphs: [fg; 5],
                heat_alpha: 0.0,
                heat: bg,
            };
        }
        theme
    }

    pub fn new(dark: bool, accent: Color) -> Self {
        let [background, surface, border, text, secondary, hover, warning] = if dark {
            [
                0x1b1c1f, 0x26282d, 0x3c3f46, 0xf3f4f6, 0xb9bec9, 0x34363b, 0xff99a4,
            ]
        } else {
            [
                0xf4f6fa, 0xffffff, 0xdce1e9, 0x191c23, 0x4c5360, 0xe9ecf1, 0xc42b1c,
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
        let mut accent_text = accent;
        while accent_text.contrast(surface) < 4.5 {
            accent_text = accent_text.mix(text, 0.15);
        }
        Self {
            dark,
            high_contrast: false,
            transparent: true,
            motion: true,
            accent_text,
            background,
            surface,
            border,
            text,
            secondary,
            hover,
            warning,
            accent,
            selected: background.mix(accent, if dark { 0.30 } else { 0.22 }),
            heat: Color::rgb(0xf5a623),
            heat_alpha: if dark { 0.25 } else { 0.27 },
            graphs,
        }
    }

    /// Makes Windows draw popup menus (the "..." menu, the tray menu) dark or light like the
    /// app. Uses the undocumented uxtheme ordinals; does nothing if they are unavailable.
    pub(crate) fn apply_menu_mode(self) {
        if let Some((set, flush)) = *menu_api() {
            // SAFETY: the pointers were resolved from uxtheme ordinals 135 and 136 on a Windows
            // build that exports SetPreferredAppMode and FlushMenuThemes with these signatures.
            unsafe {
                set(menu_app_mode(self.dark, self.high_contrast));
                flush();
            }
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

type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
type FlushMenuThemes = unsafe extern "system" fn();

/// First Windows 10 build (1903) where uxtheme ordinals 135 and 136 are SetPreferredAppMode
/// and FlushMenuThemes; older builds export other functions there.
const MENU_API_MIN_BUILD: u32 = 18362;

/// The uxtheme menu functions, resolved once; `None` below `MENU_API_MIN_BUILD` or on failure.
fn menu_api() -> &'static Option<(SetPreferredAppMode, FlushMenuThemes)> {
    static API: OnceLock<Option<(SetPreferredAppMode, FlushMenuThemes)>> = OnceLock::new();
    API.get_or_init(|| {
        if windows_build()? < MENU_API_MIN_BUILD {
            return None;
        }
        // SAFETY: uxtheme.dll is a system DLL; the transmutes match the signatures that the
        // checked Windows builds export at these ordinals.
        unsafe {
            let module = LoadLibraryW(w!("uxtheme.dll"));
            if module.is_null() {
                return None;
            }
            let set = GetProcAddress(module, 135 as *const u8)?;
            let flush = GetProcAddress(module, 136 as *const u8)?;
            Some((
                std::mem::transmute::<unsafe extern "system" fn() -> isize, SetPreferredAppMode>(
                    set,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, FlushMenuThemes>(flush),
            ))
        }
    })
}

/// The Windows build number from `RtlGetVersion` (not subject to manifest version lies).
fn windows_build() -> Option<u32> {
    #[repr(C)]
    struct VersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    type RtlGetVersion = unsafe extern "system" fn(*mut VersionInfo) -> i32;
    // SAFETY: ntdll.dll is always loaded; RtlGetVersion fills the RTL_OSVERSIONINFOW we pass.
    unsafe {
        let module = GetModuleHandleW(w!("ntdll.dll"));
        if module.is_null() {
            return None;
        }
        let function = GetProcAddress(module, c"RtlGetVersion".as_ptr().cast())?;
        let function =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, RtlGetVersion>(function);
        let mut info = VersionInfo {
            size: size_of::<VersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        (function(&mut info) >= 0).then_some(info.build)
    }
}

/// `PreferredAppMode` for popup menus: ForceDark (2) only for a dark theme that is not Windows
/// high contrast, otherwise Default (0).
fn menu_app_mode(dark: bool, high_contrast: bool) -> i32 {
    if dark && !high_contrast { 2 } else { 0 }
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

#[cfg(test)]
mod tests {
    use super::*;
    use ThemePreference::{Dark, Light, System};

    #[test]
    fn resolve_dark_follows_system_by_default() {
        assert!(resolve_dark(None, System, true));
        assert!(!resolve_dark(None, System, false));
    }

    #[test]
    fn explicit_preference_overrides_system() {
        assert!(resolve_dark(None, Dark, false));
        assert!(!resolve_dark(None, Light, true));
    }

    #[test]
    fn env_override_beats_preference() {
        assert!(!resolve_dark(Some(false), Dark, true));
        assert!(resolve_dark(Some(true), Light, false));
    }

    #[test]
    fn menu_mode_is_force_dark_only_for_plain_dark() {
        assert_eq!(menu_app_mode(true, false), 2);
        assert_eq!(menu_app_mode(false, false), 0);
        assert_eq!(menu_app_mode(true, true), 0);
        assert_eq!(menu_app_mode(false, true), 0);
    }

    #[test]
    fn high_contrast_wins_over_preference() {
        let colors = [
            Color::rgb(0x000000),
            Color::rgb(0xffffff),
            Color::rgb(0x1aebff),
        ];
        for preference in [System, Light, Dark] {
            let dark = resolve_dark(None, preference, false);
            let theme = Theme::build(dark, Color::rgb(0x0067c0), true, true, Some(colors));
            assert!(theme.high_contrast);
            assert_eq!(theme.background, colors[0]);
            assert_eq!(theme.text, colors[1]);
        }
    }

    #[test]
    fn preference_ids_round_trip() {
        for preference in [System, Light, Dark] {
            assert_eq!(ThemePreference::from_id(preference.id()), Some(preference));
        }
        assert_eq!(ThemePreference::from_id("sepia"), None);
    }

    #[test]
    fn light_and_dark_text_meet_contrast() {
        for dark in [false, true] {
            let theme = Theme::new(dark, Color::rgb(0x0067c0));
            for (name, fg, bg) in [
                ("text/surface", theme.text, theme.surface),
                ("text/background", theme.text, theme.background),
                ("secondary/surface", theme.secondary, theme.surface),
                ("accent_text/surface", theme.accent_text, theme.surface),
            ] {
                let ratio = fg.contrast(bg);
                assert!(ratio >= 4.5, "dark={dark} {name}: {ratio}");
            }
        }
    }
}
