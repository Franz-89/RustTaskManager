//! The install card: a glass card on top of the current view that offers to install (or
//! update) RustTaskManager in Program Files, with the three integration toggles of
//! `InstallChoice` and the Install and Not now buttons. The view gives up its height.

use crate::{
    commands::Command,
    gfx::{Graphics, TOGGLE_HEIGHT, TOGGLE_WIDTH, TextStyle},
    integration::{
        about::APP_VERSION,
        install::{InstallChoice, Offer},
    },
    metrics::{Dpi, Point, Rect},
    strings::{Key, Language},
    table::{MouseEvent, PaintContext, Response},
    uia::{UiaSettingKind, UiaSettingRow},
    views::settings::SettingId,
};
use windows_core::Result;

const EDGE: f32 = 12.0;
const PAD: f32 = 16.0;
const CARD_MAX: f32 = 760.0;
const TITLE_HEIGHT: f32 = 28.0;
const BODY_HEIGHT: f32 = 20.0;
const GAP: f32 = 8.0;
const ROW_HEIGHT: f32 = 32.0;
const LABEL_GAP: f32 = 12.0;
const BUTTON_WIDTH: f32 = 120.0;
const BUTTON_HEIGHT: f32 = 32.0;

/// One of the three integration switches of the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerToggle {
    ReplaceTm,
    Autostart,
    StartMenu,
}

impl BannerToggle {
    pub const ALL: [Self; 3] = [Self::ReplaceTm, Self::Autostart, Self::StartMenu];

    fn label(self) -> Key {
        match self {
            Self::ReplaceTm => Key::ReplaceTaskManager,
            Self::Autostart => Key::StartWithWindows,
            Self::StartMenu => Key::InstallStartMenu,
        }
    }

    fn help(self) -> Option<Key> {
        match self {
            Self::ReplaceTm => Some(Key::SettingReplaceDesc),
            Self::Autostart => Some(Key::SettingStartWithWindowsDesc),
            Self::StartMenu => None,
        }
    }

    fn id(self) -> SettingId {
        match self {
            Self::ReplaceTm => SettingId::OfferReplaceTm,
            Self::Autostart => SettingId::OfferAutostart,
            Self::StartMenu => SettingId::OfferStartMenu,
        }
    }

    fn get(self, choice: InstallChoice) -> bool {
        match self {
            Self::ReplaceTm => choice.replace_tm,
            Self::Autostart => choice.autostart,
            Self::StartMenu => choice.start_menu,
        }
    }

    fn flip(self, choice: &mut InstallChoice) {
        match self {
            Self::ReplaceTm => choice.replace_tm = !choice.replace_tm,
            Self::Autostart => choice.autostart = !choice.autostart,
            Self::StartMenu => choice.start_menu = !choice.start_menu,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Toggle(BannerToggle),
    Install,
    Dismiss,
}

#[derive(Debug)]
pub struct InstallBanner {
    offer: Offer,
    choice: InstallChoice,
    rect: Rect,
    title: Rect,
    body: Rect,
    /// Each switch with the rectangle of its label and of the switch itself.
    toggles: [(BannerToggle, Rect, Rect); 3],
    install: Rect,
    dismiss: Rect,
    hover: Option<Hit>,
    /// The control the keyboard focus is on (a Tab stop of the main window).
    focus: Option<Hit>,
}

impl Default for InstallBanner {
    fn default() -> Self {
        Self {
            offer: Offer::None,
            choice: InstallChoice::default(),
            rect: Rect::default(),
            title: Rect::default(),
            body: Rect::default(),
            toggles: BannerToggle::ALL.map(|toggle| (toggle, Rect::default(), Rect::default())),
            install: Rect::default(),
            dismiss: Rect::default(),
            hover: None,
            focus: None,
        }
    }
}

impl InstallBanner {
    pub fn set_offer(&mut self, offer: Offer) {
        self.offer = offer;
        self.hover = None;
        self.focus = None;
    }

    pub fn is_shown(&self) -> bool {
        self.offer != Offer::None
    }

    /// The switches only belong to a first install: an update keeps IFEO, the Run value and
    /// the shortcut as they are.
    fn has_switches(&self) -> bool {
        self.offer == Offer::Install
    }

    /// What the Install (or Update) button installs.
    fn install_choice(&self) -> InstallChoice {
        if self.has_switches() {
            self.choice
        } else {
            InstallChoice::UPDATE
        }
    }

    /// The card itself (empty when it is not shown).
    pub fn rect(&self) -> Rect {
        self.rect
    }

    #[cfg(test)]
    pub fn choice(&self) -> InstallChoice {
        self.choice
    }

    #[cfg(test)]
    pub fn install_rect(&self) -> Rect {
        self.install
    }

    #[cfg(test)]
    pub fn dismiss_rect(&self) -> Rect {
        self.dismiss
    }

    #[cfg(test)]
    pub fn toggle_rect(&self, toggle: BannerToggle) -> Rect {
        self.toggles
            .iter()
            .find(|(other, _, _)| *other == toggle)
            .map_or_else(Rect::default, |(_, _, rect)| *rect)
    }

    /// "Not now": hides the card and returns the version to save, so that it stays hidden for
    /// this version only.
    pub fn dismiss(&mut self) -> String {
        self.set_offer(Offer::None);
        APP_VERSION.to_owned()
    }

    /// Places the card at the top of `bounds`; returns the height the view has to give up
    /// (0 without an offer).
    pub fn layout(&mut self, bounds: Rect, _dpi: Dpi) -> f32 {
        if !self.is_shown() {
            *self = Self {
                offer: self.offer,
                choice: self.choice,
                focus: self.focus,
                ..Self::default()
            };
            return 0.0;
        }
        let left = bounds.left + EDGE;
        let right = (left + CARD_MAX).min(bounds.right - EDGE).max(left);
        let top = bounds.top + EDGE;
        let inner_left = left + PAD;
        let inner_right = (right - PAD).max(inner_left);
        let mut y = top + PAD;
        self.title = Rect::new(inner_left, y, inner_right, y + TITLE_HEIGHT);
        y += TITLE_HEIGHT;
        self.body = Rect::new(inner_left, y, inner_right, y + BODY_HEIGHT);
        y += BODY_HEIGHT + GAP;
        let shown = if self.has_switches() {
            self.toggles.len()
        } else {
            0
        };
        for (_, label, switch) in &mut self.toggles[shown..] {
            (*label, *switch) = (Rect::default(), Rect::default());
        }
        for (_, label, switch) in &mut self.toggles[..shown] {
            let switch_top = y + (ROW_HEIGHT - TOGGLE_HEIGHT) / 2.0;
            let switch_left = (inner_right - TOGGLE_WIDTH).max(inner_left);
            *switch = Rect::new(
                switch_left,
                switch_top,
                switch_left + TOGGLE_WIDTH,
                switch_top + TOGGLE_HEIGHT,
            );
            *label = Rect::new(
                inner_left,
                y,
                (switch_left - LABEL_GAP).max(inner_left),
                y + ROW_HEIGHT,
            );
            y += ROW_HEIGHT;
        }
        y += GAP;
        let install_left = (inner_right - BUTTON_WIDTH).max(inner_left);
        self.install = Rect::new(install_left, y, inner_right, y + BUTTON_HEIGHT);
        let dismiss_left = (install_left - GAP - BUTTON_WIDTH).max(inner_left);
        self.dismiss = Rect::new(
            dismiss_left,
            y,
            (install_left - GAP).max(dismiss_left),
            y + BUTTON_HEIGHT,
        );
        y += BUTTON_HEIGHT + PAD;
        self.rect = Rect::new(left, top, right, y);
        y - bounds.top
    }

    fn hit(&self, point: Point) -> Option<Hit> {
        if !self.is_shown() || !self.rect.contains(point) {
            return None;
        }
        if self.install.contains(point) {
            return Some(Hit::Install);
        }
        if self.dismiss.contains(point) {
            return Some(Hit::Dismiss);
        }
        if !self.has_switches() {
            return None;
        }
        // The whole row of a switch (label included) flips it.
        self.toggles
            .iter()
            .find(|(_, label, switch)| switch.contains(point) || label.contains(point))
            .map(|(toggle, _, _)| Hit::Toggle(*toggle))
    }

    fn activate(&mut self, hit: Hit) -> Response {
        match hit {
            Hit::Toggle(toggle) => {
                toggle.flip(&mut self.choice);
                Response::changed()
            }
            Hit::Install => Response {
                command: Some(Command::Install(self.install_choice())),
                ..Response::default()
            },
            Hit::Dismiss => Response {
                command: Some(Command::DismissInstallOffer),
                ..Response::default()
            },
        }
    }

    /// Uses the control `id` (from UI Automation).
    pub fn activate_id(&mut self, id: SettingId) -> Response {
        let hit = match id {
            SettingId::OfferInstall => Hit::Install,
            SettingId::OfferDismiss => Hit::Dismiss,
            other => match BannerToggle::ALL.into_iter().find(|t| t.id() == other) {
                Some(toggle) if self.has_switches() => Hit::Toggle(toggle),
                _ => return Response::default(),
            },
        };
        if !self.is_shown() {
            return Response::default();
        }
        self.activate(hit)
    }

    pub fn mouse(&mut self, event: MouseEvent) -> Response {
        match event {
            MouseEvent::Down(point, _) => self
                .hit(point)
                .map_or_else(Response::default, |hit| self.activate(hit)),
            MouseEvent::Move(point) => self.set_hover(self.hit(point)),
            MouseEvent::Leave | MouseEvent::CaptureLost => self.set_hover(None),
            _ => Response::default(),
        }
    }

    /// Whether the mouse is over one of the controls (so a move elsewhere must clear it).
    pub fn has_hover(&self) -> bool {
        self.hover.is_some()
    }

    fn set_hover(&mut self, hover: Option<Hit>) -> Response {
        if hover == self.hover {
            return Response::default();
        }
        self.hover = hover;
        Response::changed()
    }

    /// The Tab stops in visual order: the switches, then Not now and Install.
    fn stops(&self) -> Vec<Hit> {
        self.shown_toggles()
            .iter()
            .map(|&(toggle, _, _)| Hit::Toggle(toggle))
            .chain([Hit::Dismiss, Hit::Install])
            .collect()
    }

    /// The focused control, if the card is shown and still has it.
    fn current_focus(&self) -> Option<Hit> {
        self.focus
            .filter(|hit| self.is_shown() && self.stops().contains(hit))
    }

    /// Whether the keyboard focus is on one of the card's controls.
    pub fn has_focus(&self) -> bool {
        self.current_focus().is_some()
    }

    /// A command was executed: the ones that put the keyboard focus elsewhere drop the card's.
    pub fn on_command(&mut self, command: &Command) {
        if command_moves_focus_off_card(command) {
            self.focus = None;
        }
    }

    pub fn clear_focus(&mut self) {
        self.focus = None;
    }

    /// Puts the focus on the first (or last) control.
    pub fn focus_edge(&mut self, last: bool) {
        let stops = self.stops();
        self.focus = if last { stops.last() } else { stops.first() }.copied();
    }

    /// Moves the focus to the next (or previous) control. `false` when it leaves the card
    /// (it is then cleared), `true` when it stays on a control.
    pub fn focus_step(&mut self, backward: bool) -> bool {
        let stops = self.stops();
        let Some(index) = self
            .current_focus()
            .and_then(|hit| stops.iter().position(|&other| other == hit))
        else {
            self.focus = None;
            return false;
        };
        let next = if backward {
            index.checked_sub(1)
        } else {
            Some(index + 1).filter(|&next| next < stops.len())
        };
        self.focus = next.map(|next| stops[next]);
        self.focus.is_some()
    }

    /// Puts the focus on the control `id` (from UI Automation).
    pub fn focus_id(&mut self, id: SettingId) -> bool {
        let found = self.stops().into_iter().find(|&hit| Self::id_of(hit) == id);
        if found.is_some() {
            self.focus = found;
        }
        found.is_some()
    }

    fn id_of(hit: Hit) -> SettingId {
        match hit {
            Hit::Toggle(toggle) => toggle.id(),
            Hit::Install => SettingId::OfferInstall,
            Hit::Dismiss => SettingId::OfferDismiss,
        }
    }

    /// Space or Enter on the focused control: flips a switch, presses a button.
    pub fn activate_focused(&mut self) -> Response {
        self.current_focus()
            .map_or_else(Response::default, |hit| self.activate(hit))
    }

    fn title_key(&self) -> (Key, Key) {
        if self.offer == Offer::Update {
            (Key::UpdateOfferTitle, Key::UpdateOfferBody)
        } else {
            (Key::InstallOfferTitle, Key::InstallOfferBody)
        }
    }

    fn install_label(&self) -> Key {
        if self.has_switches() {
            Key::InstallButton
        } else {
            Key::UpdateButton
        }
    }

    /// The switches on show.
    fn shown_toggles(&self) -> &[(BannerToggle, Rect, Rect)] {
        if self.has_switches() {
            &self.toggles
        } else {
            &[]
        }
    }

    /// `focused`: the keyboard focus is really on the card (it draws the ring).
    pub fn paint(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        focused: bool,
    ) -> Result<()> {
        if !self.is_shown() {
            return Ok(());
        }
        let theme = context.theme;
        let language = context.language;
        let (title, body) = self.title_key();
        gfx.card(self.rect);
        gfx.text(
            language.get(title),
            self.title,
            TextStyle::Section,
            theme.text,
        )?;
        gfx.text(
            language.get(body),
            self.body,
            TextStyle::Body,
            theme.secondary,
        )?;
        for &(toggle, label, switch) in self.shown_toggles() {
            let on = toggle.get(self.choice);
            gfx.text(
                language.get(toggle.label()),
                label,
                TextStyle::Body,
                theme.text,
            )?;
            let hover = self.hover == Some(Hit::Toggle(toggle));
            gfx.toggle(switch, on, if on { 1.0 } else { 0.0 }, hover, true);
            if focused && self.current_focus() == Some(Hit::Toggle(toggle)) {
                gfx.focus_ring(switch, switch.height() / 2.0);
            }
        }
        for (hit, rect, key) in [
            (Hit::Dismiss, self.dismiss, Key::InstallNotNow),
            (Hit::Install, self.install, self.install_label()),
        ] {
            gfx.button(rect, self.hover == Some(hit));
            gfx.text(language.get(key), rect, TextStyle::Center, theme.text)?;
            if focused && self.current_focus() == Some(hit) {
                gfx.focus_ring(rect, 8.0);
            }
        }
        Ok(())
    }

    /// The card's controls for UI Automation (empty when it is not shown).
    pub(crate) fn uia(&self, language: Language) -> Vec<UiaSettingRow> {
        if !self.is_shown() {
            return Vec::new();
        }
        let (_, body) = self.title_key();
        let focus = self.current_focus();
        let row = |id, name: &str, help: &str, kind, rect, hit| UiaSettingRow {
            id,
            name: name.to_owned(),
            help: help.to_owned(),
            kind,
            rect,
            enabled: true,
            focused: focus == Some(hit),
        };
        let mut rows: Vec<UiaSettingRow> = self
            .shown_toggles()
            .iter()
            .map(|&(toggle, _, switch)| {
                row(
                    toggle.id(),
                    language.get(toggle.label()),
                    toggle.help().map_or("", |key| language.get(key)),
                    UiaSettingKind::Toggle(toggle.get(self.choice)),
                    switch,
                    Hit::Toggle(toggle),
                )
            })
            .collect();
        rows.push(row(
            SettingId::OfferInstall,
            language.get(self.install_label()),
            language.get(body),
            UiaSettingKind::Button,
            self.install,
            Hit::Install,
        ));
        rows.push(row(
            SettingId::OfferDismiss,
            language.get(Key::InstallNotNow),
            "",
            UiaSettingKind::Button,
            self.dismiss,
            Hit::Dismiss,
        ));
        rows
    }
}

/// The commands that put the keyboard focus on something other than the install card.
fn command_moves_focus_off_card(command: &Command) -> bool {
    matches!(
        command,
        Command::FocusSearch
            | Command::FocusTable
            | Command::ClearSearch
            | Command::SwitchTab(_)
            | Command::OpenSettings
            | Command::CloseSettings
            | Command::ToggleCompactMode
            | Command::OpenCommandPalette
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::Command,
        integration::install::{InstallChoice, InstallStatus, Offer, offer},
        metrics::{Dpi, Point, Rect},
        table::{Modifiers, MouseEvent},
    };

    fn bounds() -> Rect {
        Rect::new(0.0, 60.0, 900.0, 700.0)
    }

    fn click(banner: &mut InstallBanner, at: Rect) -> Option<Command> {
        let point = Point {
            x: (at.left + at.right) / 2.0,
            y: (at.top + at.bottom) / 2.0,
        };
        banner
            .mouse(MouseEvent::Down(point, Modifiers::default()))
            .command
    }

    #[test]
    fn banner_reserves_height_only_with_offer() {
        let mut banner = InstallBanner::default();
        assert_eq!(banner.layout(bounds(), Dpi::new(96)), 0.0);
        assert!(!banner.is_shown());
        for shown in [Offer::Install, Offer::Update] {
            banner.set_offer(shown);
            let height = banner.layout(bounds(), Dpi::new(96));
            assert!(height > 0.0);
            assert!(banner.is_shown());
            assert!(banner.rect().top >= bounds().top);
            assert!(banner.rect().bottom <= bounds().top + height);
        }
        banner.set_offer(Offer::None);
        assert_eq!(banner.layout(bounds(), Dpi::new(96)), 0.0);
    }

    #[test]
    fn banner_buttons_emit_install_and_dismiss() {
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        let (install, dismiss) = (banner.install_rect(), banner.dismiss_rect());
        // Untouched, Install carries the defaults.
        assert_eq!(
            click(&mut banner, install),
            Some(Command::Install(InstallChoice::default()))
        );
        // Flip every toggle: Install then carries the new choice.
        for toggle in BannerToggle::ALL {
            let rect = banner.toggle_rect(toggle);
            assert_eq!(click(&mut banner, rect), None);
        }
        let flipped = InstallChoice {
            replace_tm: !InstallChoice::default().replace_tm,
            autostart: !InstallChoice::default().autostart,
            start_menu: !InstallChoice::default().start_menu,
        };
        assert_eq!(banner.choice(), flipped);
        assert_eq!(click(&mut banner, install), Some(Command::Install(flipped)));
        assert_eq!(
            click(&mut banner, dismiss),
            Some(Command::DismissInstallOffer)
        );
    }

    #[test]
    fn dismiss_saves_current_version() {
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        let saved = banner.dismiss();
        assert_eq!(saved, env!("CARGO_PKG_VERSION"));
        assert!(!banner.is_shown());
        assert_eq!(banner.layout(bounds(), Dpi::new(96)), 0.0);
        // Saved, it keeps the card away for this version only.
        let none = InstallStatus::NotInstalled;
        assert_eq!(
            offer(&saved, false, &none, Some(&saved), false, false),
            Offer::None
        );
        assert_eq!(
            offer("999.0.0", false, &none, Some(&saved), false, false),
            Offer::Install
        );
    }

    #[test]
    fn update_card_has_no_switches_and_keeps_the_integrations() {
        let mut install_card = InstallBanner::default();
        install_card.set_offer(Offer::Install);
        let install_height = install_card.layout(bounds(), Dpi::new(96));
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Update);
        let height = banner.layout(bounds(), Dpi::new(96));
        assert!(height > 0.0 && height < install_height);
        for toggle in BannerToggle::ALL {
            assert_eq!(banner.toggle_rect(toggle), Rect::default());
            assert_eq!(banner.activate_id(toggle.id()).command, None);
        }
        assert_eq!(banner.choice(), InstallChoice::default());
        // An update never recreates a shortcut that was deleted or turns anything off.
        let install = banner.install_rect();
        assert_eq!(
            click(&mut banner, install),
            Some(Command::Install(InstallChoice::UPDATE))
        );
        let rows = banner.uia(Language::English);
        assert!(rows.iter().all(|row| !matches!(
            row.id,
            SettingId::OfferReplaceTm | SettingId::OfferAutostart | SettingId::OfferStartMenu
        )));
        assert!(rows.iter().any(|row| row.id == SettingId::OfferInstall));
    }

    #[test]
    fn tab_stops_cycle_through_switches_then_buttons() {
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        assert!(!banner.has_focus());
        banner.focus_edge(false);
        let mut seen = vec![banner.current_focus().unwrap()];
        while banner.focus_step(false) {
            seen.push(banner.current_focus().unwrap());
        }
        assert_eq!(
            seen,
            vec![
                Hit::Toggle(BannerToggle::ReplaceTm),
                Hit::Toggle(BannerToggle::Autostart),
                Hit::Toggle(BannerToggle::StartMenu),
                Hit::Dismiss,
                Hit::Install,
            ]
        );
        // Past the last stop the focus leaves the card; Shift+Tab from the first does too.
        assert!(!banner.has_focus());
        banner.focus_edge(true);
        assert_eq!(banner.current_focus(), Some(Hit::Install));
        banner.focus_edge(false);
        assert!(!banner.focus_step(true));
        assert!(!banner.has_focus());
    }

    #[test]
    fn focus_moving_commands_drop_the_card_focus_and_others_keep_it() {
        use crate::commands::Navigation;
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        for command in [
            Command::FocusSearch,
            Command::FocusTable,
            Command::ClearSearch,
            Command::SwitchTab(crate::commands::Tab::Services),
            Command::OpenSettings,
            Command::CloseSettings,
            Command::ToggleCompactMode,
            Command::OpenCommandPalette,
        ] {
            banner.focus_edge(false);
            banner.on_command(&command);
            assert!(!banner.has_focus(), "{command:?}");
        }
        for command in [Command::SampleNow, Command::Navigate(Navigation::Down)] {
            banner.focus_edge(false);
            banner.on_command(&command);
            assert!(banner.has_focus(), "{command:?}");
        }
    }

    #[test]
    fn tab_cycle_is_symmetric() {
        // Forward: search -> card stops -> table. Backward is the exact reverse:
        // table -> last card stop -> ... -> first -> search.
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        banner.focus_edge(false);
        let mut forward = vec![banner.current_focus().unwrap()];
        while banner.focus_step(false) {
            forward.push(banner.current_focus().unwrap());
        }
        banner.focus_edge(true);
        let mut backward = vec![banner.current_focus().unwrap()];
        while banner.focus_step(true) {
            backward.push(banner.current_focus().unwrap());
        }
        backward.reverse();
        assert_eq!(forward, backward);
    }

    #[test]
    fn update_card_tab_stops_are_the_two_buttons() {
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Update);
        banner.layout(bounds(), Dpi::new(96));
        banner.focus_edge(false);
        assert_eq!(banner.current_focus(), Some(Hit::Dismiss));
        assert!(banner.focus_step(false));
        assert_eq!(banner.current_focus(), Some(Hit::Install));
        assert!(!banner.focus_step(false));
        assert!(!banner.focus_id(SettingId::OfferAutostart));
    }

    #[test]
    fn space_flips_a_focused_switch_and_presses_a_focused_button() {
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        assert_eq!(banner.activate_focused().command, None);
        assert!(banner.focus_id(SettingId::OfferAutostart));
        let before = banner.choice();
        assert!(banner.activate_focused().changed);
        assert_eq!(banner.choice().autostart, !before.autostart);
        assert!(banner.focus_id(SettingId::OfferInstall));
        assert_eq!(
            banner.activate_focused().command,
            Some(Command::Install(banner.choice()))
        );
        assert!(banner.focus_id(SettingId::OfferDismiss));
        assert_eq!(
            banner.activate_focused().command,
            Some(Command::DismissInstallOffer)
        );
    }

    #[test]
    fn focus_is_exposed_to_uia_and_dropped_with_the_offer() {
        let mut banner = InstallBanner::default();
        banner.set_offer(Offer::Install);
        banner.layout(bounds(), Dpi::new(96));
        assert!(banner.focus_id(SettingId::OfferStartMenu));
        let rows = banner.uia(Language::English);
        let focused: Vec<_> = rows
            .iter()
            .filter(|row| row.focused)
            .map(|row| row.id)
            .collect();
        assert_eq!(focused, vec![SettingId::OfferStartMenu]);
        // A click acts but never takes the keyboard focus.
        banner.clear_focus();
        let install = banner.install_rect();
        click(&mut banner, install);
        assert!(!banner.has_focus());
        banner.set_offer(Offer::None);
        assert!(!banner.has_focus());
        assert!(banner.uia(Language::English).is_empty());
    }
}
