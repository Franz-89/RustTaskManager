use crate::{
    chrome::refresh_label,
    commands::{Command, Refresh},
    strings::{Key, wide},
    table::PaintContext,
    view_model::{Column, ColumnSetting},
};
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::WindowsAndMessaging::*,
};

pub(crate) struct Menu {
    handle: HMENU,
    commands: Vec<Command>,
}

impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: This object uniquely owns the popup and any appended submenus.
        unsafe { DestroyMenu(self.handle) };
    }
}

impl Menu {
    fn new() -> Option<Self> {
        // SAFETY: CreatePopupMenu takes no arguments and returns a newly owned handle.
        let handle = unsafe { CreatePopupMenu() };
        (!handle.is_null()).then(|| Self {
            handle,
            commands: Vec::new(),
        })
    }

    pub fn overflow(refresh: Refresh, context: &PaintContext<'_>) -> Option<Self> {
        let mut menu = Self::new()?;
        let lang = context.language;
        for (key, command) in [
            (Key::NewTask, Command::NewTask),
            (Key::RestartExplorer, Command::RestartExplorer),
            (Key::RestartAsAdmin, Command::RestartAsAdministrator),
            (Key::AlwaysOnTop, Command::ToggleAlwaysOnTop),
            (Key::CompactMode, Command::ToggleCompactMode),
        ] {
            menu.push(lang.get(key), command, MF_GRAYED);
        }
        let mut speeds = Self::new()?;
        for interval in Refresh::ALL {
            let command = if interval == Refresh::Paused {
                Command::Pause
            } else {
                Command::SetRefreshInterval(interval)
            };
            speeds.push(
                &refresh_label(interval, context),
                command,
                if interval == refresh { MF_CHECKED } else { 0 },
            );
        }
        menu.submenu(lang.get(Key::Refresh), speeds);
        menu.push(
            lang.get(Key::ReplaceTaskManager),
            Command::ToggleReplaceTaskManager,
            MF_GRAYED,
        );
        menu.push(lang.get(Key::About), Command::About, MF_GRAYED);
        Some(menu)
    }

    pub fn columns(
        settings: &[ColumnSetting],
        gpu: bool,
        context: &PaintContext<'_>,
    ) -> Option<Self> {
        let mut menu = Self::new()?;
        for setting in settings {
            if setting.column == Column::Gpu && !gpu {
                continue;
            }
            let flags = (if setting.visible { MF_CHECKED } else { 0 })
                | (if setting.column == Column::Name {
                    MF_GRAYED
                } else {
                    0
                });
            menu.push(
                context.language.get(setting.column.label()),
                Command::ToggleColumn(setting.column),
                flags,
            );
        }
        Some(menu)
    }

    fn push(&mut self, label: &str, command: Command, flags: MENU_ITEM_FLAGS) {
        let text = wide(label);
        // SAFETY: The menu is live and AppendMenuW copies the terminated label.
        if unsafe {
            AppendMenuW(
                self.handle,
                MF_STRING | flags,
                self.commands.len() + 1,
                text.as_ptr(),
            )
        } != 0
        {
            self.commands.push(command);
        }
    }

    fn submenu(&mut self, label: &str, mut submenu: Self) {
        // IDs in the child must be unique across the full native menu.
        for (index, _) in submenu.commands.iter().enumerate() {
            let item = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID,
                wID: (self.commands.len() + index + 1) as u32,
                ..Default::default()
            };
            // SAFETY: Each position is in the live submenu, and the item structure is initialized.
            if unsafe { SetMenuItemInfoW(submenu.handle, index as u32, 1, &item) } == 0 {
                return;
            }
        }
        let text = wide(label);
        // SAFETY: Both menus are live and the label is terminated. On success the
        // parent owns the submenu handle.
        if unsafe {
            AppendMenuW(
                self.handle,
                MF_POPUP | MF_STRING,
                submenu.handle as usize,
                text.as_ptr(),
            )
        } != 0
        {
            self.commands.append(&mut submenu.commands);
            submenu.handle = std::ptr::null_mut();
        }
    }

    pub fn open(&self, window: HWND, point: POINT) -> Option<Command> {
        // SAFETY: The caller owns the live menu and HWND for this modal call.
        let selected = unsafe {
            TrackPopupMenu(
                self.handle,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                window,
                null(),
            )
        };
        (selected > 0)
            .then(|| self.commands.get(selected as usize - 1).copied())
            .flatten()
    }
}
