use crate::{
    actions_ui::{self, Selection},
    chrome::refresh_label,
    commands::{Command, Priority, Refresh},
    integration::ifeo::IfeoStatus,
    services_model::{START_CHOICES, start_type_key},
    strings::{Key, wide},
    table::PaintContext,
    users,
    view_model::{Column, ColumnSetting},
    views::services::{ToolButton, can},
};
use rtm_core::{
    services::{ServiceInfo, StartType},
    sessions::SessionInfo,
};

pub(crate) struct OverflowState {
    pub always_on_top: bool,
    pub compact_mode: bool,
    pub minimize_to_tray: bool,
    pub cpu_per_core: bool,
    pub record_in_background: bool,
    pub check_updates: bool,
    /// The version of a known newer release.
    pub update_version: Option<String>,
    pub start_with_windows: bool,
    pub ifeo: IfeoStatus,
    /// Sessions of this machine, as last read.
    pub sessions: Vec<SessionInfo>,
}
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

    pub fn overflow(
        refresh: Refresh,
        state: &OverflowState,
        context: &PaintContext<'_>,
    ) -> Option<Self> {
        let mut menu = Self::new()?;
        let lang = context.language;
        menu.push(lang.get(Key::Settings), Command::OpenSettings, 0);
        menu.push(lang.get(Key::NewTask), Command::NewTask, 0);
        menu.push(lang.get(Key::RestartExplorer), Command::RestartExplorer, 0);
        menu.push(
            lang.get(Key::RestartAsAdmin),
            Command::RestartAsAdministrator,
            0,
        );
        menu.push(
            lang.get(Key::AlwaysOnTop),
            Command::ToggleAlwaysOnTop,
            if state.always_on_top { MF_CHECKED } else { 0 },
        );
        menu.push(
            lang.get(Key::CompactMode),
            Command::ToggleCompactMode,
            if state.compact_mode { MF_CHECKED } else { 0 },
        );
        menu.push(
            lang.get(Key::MinimizeToTray),
            Command::ToggleMinimizeToTray,
            if state.minimize_to_tray {
                MF_CHECKED
            } else {
                0
            },
        );
        menu.push(
            lang.get(Key::CpuPercentPerCore),
            Command::ToggleCpuPercentPerCore,
            if state.cpu_per_core { MF_CHECKED } else { 0 },
        );
        menu.push(
            lang.get(Key::StartWithWindows),
            Command::ToggleStartWithWindows,
            if state.start_with_windows {
                MF_CHECKED
            } else {
                0
            },
        );
        menu.push(
            lang.get(Key::RecordInBackground),
            Command::ToggleRecordInBackground,
            if state.record_in_background {
                MF_CHECKED
            } else {
                0
            },
        );
        menu.push(lang.get(Key::RulesMenu), Command::ShowRules, 0);
        menu.push(
            lang.get(Key::VirusTotalMenu),
            Command::VirusTotalSettings,
            0,
        );
        menu.push(lang.get(Key::ExportMenu), Command::ExportSnapshot, 0);
        menu.push(
            lang.get(Key::UpdateCheckMenu),
            Command::ToggleCheckUpdates,
            if state.check_updates { MF_CHECKED } else { 0 },
        );
        menu.push(lang.get(Key::UpdateCheckNow), Command::CheckUpdatesNow, 0);
        if let Some(version) = &state.update_version {
            menu.push(
                &lang.get(Key::UpdateOpenMenu).replace("{version}", version),
                Command::OpenUpdatePage,
                0,
            );
        }
        let listed: Vec<&SessionInfo> = state
            .sessions
            .iter()
            .filter(|session| users::listed(session))
            .collect();
        if !listed.is_empty() {
            let mut sessions = Self::new()?;
            for session in listed {
                let label = users::session_label(session, lang);
                sessions.push(
                    &format!("{}: {label}", lang.get(Key::SessionDisconnect)),
                    Command::SessionDisconnect(session.id),
                    0,
                );
                sessions.push(
                    &format!("{}: {label}", lang.get(Key::SessionLogoff)),
                    Command::SessionLogoff(session.id),
                    0,
                );
            }
            menu.submenu(lang.get(Key::UsersMenu), sessions);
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
        let (ifeo_key, ifeo_flags) = match state.ifeo {
            IfeoStatus::EnabledByUs => (Key::ReplaceTaskManager, MF_CHECKED),
            IfeoStatus::Disabled | IfeoStatus::Broken(_) => (Key::ReplaceTaskManager, 0),
            IfeoStatus::EnabledByOther(_) => (Key::ReplaceTaskManagerOther, 0),
        };
        menu.push(
            lang.get(ifeo_key),
            Command::ToggleReplaceTaskManager,
            ifeo_flags,
        );
        menu.push(
            lang.get(Key::CommandPalette),
            Command::OpenCommandPalette,
            0,
        );
        menu.push(lang.get(Key::About), Command::About, 0);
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

    /// The context menu of a startup entry: the primary action, then the file actions.
    /// A shield marks the primary action when it needs administrator rights.
    pub fn startup_actions(
        labels: [&str; 4],
        enabled: [bool; 4],
        commands: [Option<Command>; 4],
        shield: bool,
        manage_in_services: bool,
    ) -> Option<Self> {
        let mut menu = Self::new()?;
        for (index, ((label, enabled), command)) in
            labels.into_iter().zip(enabled).zip(commands).enumerate()
        {
            // A disabled item still needs a command to occupy its slot.
            let command = command.unwrap_or(if index == 0 {
                Command::StartupToggle
            } else {
                Command::StartupCopyCommand
            });
            let text = if index == 0 && shield && !manage_in_services {
                format!("\u{1F6E1} {label}")
            } else {
                label.to_owned()
            };
            menu.push(&text, command, if enabled { 0 } else { MF_GRAYED });
            if index == 0 {
                menu.separator();
            }
        }
        Some(menu)
    }

    pub fn process_actions(selection: &Selection, context: &PaintContext<'_>) -> Option<Self> {
        let mut menu = Self::new()?;
        let lang = context.language;
        let single = selection.single();
        let detail = single.and_then(|process| process.details.as_deref());
        let image = detail.is_some_and(|detail| detail.image_path.is_some());
        let enabled = |value| if value { 0 } else { MF_GRAYED };
        menu.push(
            lang.get(Key::DetailsMenu),
            Command::ShowDetails,
            enabled(single.is_some()),
        );
        menu.push(
            lang.get(Key::FilterSessionMenu),
            single.map_or(Command::FilterSession(0), |process| {
                Command::FilterSession(process.session_id)
            }),
            enabled(single.is_some()),
        );
        menu.push(
            lang.get(Key::FilterUserMenu),
            single.map_or(Command::FilterSession(0), |process| {
                Command::FilterUser(process.key)
            }),
            enabled(single.is_some()),
        );
        menu.separator();
        menu.push(lang.get(Key::EndTask), Command::EndTask, 0);
        menu.push(lang.get(Key::EndTree), Command::EndTree, 0);
        let label = lang
            .get(Key::EndAllInstances)
            .replace("{name}", single.map_or("…", |process| &process.name));
        menu.push(&label, Command::EndAllInstances, enabled(single.is_some()));
        menu.separator();
        let suspended = selection.all_suspended();
        menu.push(
            lang.get(if suspended { Key::Resume } else { Key::Suspend }),
            if suspended {
                Command::Resume
            } else {
                Command::Suspend
            },
            0,
        );
        menu.push(
            lang.get(Key::RestartProcess),
            Command::RestartProcess,
            enabled(detail.is_some_and(actions_ui::can_restart)),
        );
        menu.separator();
        let mut priorities = Self::new()?;
        let current = single.and_then(|process| rtm_core::actions::priority(process.key).ok());
        for (priority, label) in Priority::ALL.into_iter().zip([
            Key::PriorityIdle,
            Key::PriorityBelowNormal,
            Key::PriorityNormal,
            Key::PriorityAboveNormal,
            Key::PriorityHigh,
            Key::PriorityRealtime,
        ]) {
            priorities.push_radio(
                lang.get(label),
                Command::SetPriority(priority),
                current == Some(priority),
            );
        }
        menu.submenu_with_flags(
            lang.get(Key::Priority),
            priorities,
            enabled(single.is_some()),
        );
        menu.push(
            lang.get(Key::Affinity),
            Command::SetAffinity,
            enabled(single.is_some()),
        );
        let efficiency = single.is_some_and(|process| {
            rtm_core::actions::efficiency_mode(process.key).unwrap_or_default()
        });
        menu.push(
            lang.get(Key::EfficiencyMode),
            Command::ToggleEfficiencyMode,
            enabled(single.is_some()) | if efficiency { MF_CHECKED } else { 0 },
        );
        menu.separator();
        menu.push(
            lang.get(Key::RuleRemember),
            Command::RememberRule,
            enabled(single.is_some()),
        );
        menu.separator();
        menu.push(
            lang.get(Key::OpenFileLocation),
            Command::OpenFileLocation,
            enabled(image),
        );
        menu.push(
            lang.get(Key::FileProperties),
            Command::FileProperties,
            enabled(image),
        );
        menu.push(
            lang.get(Key::CopyCommandLine),
            Command::CopyCommandLine,
            enabled(detail.is_some_and(|detail| detail.command_line.is_some())),
        );
        menu.push(
            lang.get(Key::CreateMemoryDump),
            Command::CreateMemoryDump,
            enabled(single.is_some()),
        );
        // Only a saved API key lets a hash be sent; nothing is sent without it.
        menu.push(
            lang.get(Key::CheckVirusTotal),
            Command::CheckVirusTotal,
            enabled(image && single.is_some() && crate::app::vt_key_saved()),
        );
        menu.separator();
        menu.push(lang.get(Key::PickWindow), Command::PickWindow, 0);
        Some(menu)
    }

    /// The startup types of a service, the current one marked.
    pub fn start_types(
        current: Option<(StartType, bool)>,
        context: &PaintContext<'_>,
    ) -> Option<Self> {
        let mut menu = Self::new()?;
        Self::push_start_types(&mut menu, current, context);
        Some(menu)
    }

    fn push_start_types(
        menu: &mut Self,
        current: Option<(StartType, bool)>,
        context: &PaintContext<'_>,
    ) {
        for choice in START_CHOICES {
            menu.push_radio(
                context.language.get(start_type_key(choice, false)),
                Command::ServiceSetStart(choice),
                current.is_some_and(|(start, _)| start == choice),
            );
        }
    }

    pub fn service_actions(
        service: Option<&ServiceInfo>,
        busy: bool,
        context: &PaintContext<'_>,
    ) -> Option<Self> {
        let mut menu = Self::new()?;
        let lang = context.language;
        let enabled = |button| {
            if can(button, service, busy) {
                0
            } else {
                MF_GRAYED
            }
        };
        menu.push(
            lang.get(Key::SvcStart),
            Command::ServiceStart,
            enabled(ToolButton::Start),
        );
        menu.push(
            lang.get(Key::SvcStop),
            Command::ServiceStop,
            enabled(ToolButton::Stop),
        );
        menu.push(
            lang.get(Key::SvcRestart),
            Command::ServiceRestart,
            enabled(ToolButton::Restart),
        );
        let mut types = Self::new()?;
        Self::push_start_types(
            &mut types,
            service.map(|service| (service.start_type, service.trigger_start)),
            context,
        );
        menu.submenu_with_flags(
            lang.get(Key::SvcStartupTypeMenu),
            types,
            enabled(ToolButton::StartType),
        );
        menu.separator();
        menu.push(
            lang.get(Key::SvcGoToProcess),
            Command::ServiceGoToProcess,
            enabled(ToolButton::GoToProcess),
        );
        menu.push(
            lang.get(Key::SvcOpenConsole),
            Command::ServiceOpenConsole,
            0,
        );
        Some(menu)
    }

    fn separator(&mut self) {
        // SAFETY: The handle is live and a separator takes no label or item data.
        unsafe { AppendMenuW(self.handle, MF_SEPARATOR, 0, null()) };
    }

    fn push_radio(&mut self, label: &str, command: Command, checked: bool) {
        let id = self.commands.len() as u32 + 1;
        self.push(label, command, if checked { MF_CHECKED } else { 0 });
        if self.commands.len() == id as usize {
            let item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE,
                fType: MFT_RADIOCHECK,
                ..Default::default()
            };
            // SAFETY: The item was just appended and the structure is initialized.
            unsafe { SetMenuItemInfoW(self.handle, id, 0, &item) };
        }
    }

    fn push(&mut self, label: &str, command: Command, flags: MENU_ITEM_FLAGS) {
        let text = wide(&label.replace('&', "&&"));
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

    fn submenu(&mut self, label: &str, submenu: Self) {
        self.submenu_with_flags(label, submenu, 0);
    }

    fn submenu_with_flags(&mut self, label: &str, mut submenu: Self, flags: MENU_ITEM_FLAGS) {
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
                MF_POPUP | MF_STRING | flags,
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
            TrackPopupMenuEx(
                self.handle,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                window,
                null(),
            )
        };
        (selected > 0)
            .then(|| self.commands.get(selected as usize - 1).copied())
            .flatten()
    }
}
