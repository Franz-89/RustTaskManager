mod etw;
mod handles;
mod startup;

use crate::{
    actions_ui::{self, Effect, Invocation, Selection},
    chrome::{Chrome, Status},
    commands::{Command, Refresh, Tab},
    diagnosis_text,
    format::NumberFormat,
    gfx::{self, Graphics},
    history::from_centi_percent,
    install_banner::InstallBanner,
    integration::{
        args::{LaunchArgs, RequestedTab},
        autostart,
        compact::CompactView,
        explorer, ifeo,
        install::{self, InstallChoice},
        tray::{TRAY_SAMPLES, TrayIcon},
    },
    menus::{Menu, OverflowState},
    metrics::{Point, Rect},
    palette::{Action as PaletteAction, Palette},
    settings::Settings,
    strings::{Key, Language},
    table::{Capture, MouseEvent, PaintContext, Response, used_memory},
    theme::{self, Theme},
    tooltip::{self, HelpTarget, Tooltip, TooltipAction},
    uia::{
        self, RowId, UiaAction, UiaCell, UiaCpuToggleItem, UiaHeaderItem, UiaResourceItem, UiaRow,
        UiaRowSummary, UiaTree,
    },
    view_model::{Column, Mode, RowKind, Section, ViewState},
    views::{
        View,
        diagnosis::DiagnosisView,
        performance::PerformanceView,
        processes::ProcessView,
        settings::{SettingId, SettingsState, SettingsView, integration_state, replace_tm_state},
    },
    who::{self, WhoQuery, WhoState},
    window::{self, SearchEdit},
};
use rtm_core::{
    diagnostics::DiagnosticsEngine,
    model::{SamplingMode, Snapshot},
    sampler::{Sampler, SamplerConfig},
};
use startup::StartupHost;
use std::{path::PathBuf, sync::Arc, time::Duration};
use windows_core::Result;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};

const MINIMIZED_REFRESH: Duration = Duration::from_secs(5);

#[path = "app_phase4.rs"]
mod phase4;
#[path = "app_phase5a.rs"]
mod phase5a;

pub(crate) use phase5a::{RESULT as DETAILS_RESULT, open_url, vt_key_saved};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingDialog {
    NewTask,
    ReplaceTaskManager,
    About,
    BrowseFile,
    CloseHandle(rtm_core::model::ProcessKey, rtm_core::handles::HandleTarget),
    Export,
    VirusTotal,
    Install(InstallChoice),
    Uninstall,
    RepairIntegration,
}

#[derive(Default)]
struct Motion {
    lens: Option<std::time::Instant>,
    from: Rect,
    sheet: Option<std::time::Instant>,
    pane: Option<std::time::Instant>,
}

fn ease(start: &mut Option<std::time::Instant>, ms: f32, enabled: bool) -> f32 {
    let Some(time) = *start else {
        return 1.0;
    };
    let t = time.elapsed().as_secs_f32() * 1000.0 / ms;
    if !enabled || t >= 1.0 {
        *start = None;
        return 1.0;
    }
    1.0 - (1.0 - t).powi(3)
}

pub(crate) struct App {
    motion: Motion,
    pub keyboard_focus: bool,
    hwnd: HWND,
    search: SearchEdit,
    palette: Option<Palette>,
    graphics: Option<Graphics>,
    sampler: Sampler,
    processes: ProcessView,
    performance: PerformanceView,
    diagnosis: DiagnosisView,
    startup: StartupHost,
    diagnostics: DiagnosticsEngine,
    /// Active warning or high findings, for the badge on the tab.
    badge: usize,
    port_edit: SearchEdit,
    handles: handles::HandleHost,
    who_slot: who::Slot,
    who_id: u64,
    who_target: String,
    etw: crate::etw_host::EtwHost,
    record_in_background: bool,
    compact: CompactView,
    chrome: Chrome,
    tray: Option<TrayIcon>,
    language: Language,
    numbers: NumberFormat,
    theme: Theme,
    geometry: window::Geometry,
    tab: Tab,
    /// The tab the Settings page returns to.
    settings_return: Tab,
    settings_view: SettingsView,
    refresh: Refresh,
    snapshot: Option<Arc<Snapshot>>,
    dirty: bool,
    presented: bool,
    hover_overflow: bool,
    hover_gear: bool,
    tooltip: Tooltip,
    /// A mouse button is held (a press or a drag): no tooltips meanwhile.
    buttons_held: bool,
    /// Where the pointer was last seen over the window, for re-tracking after a scroll.
    hover_point: Option<Point>,
    /// A wheel scroll moved the content: hover tracking runs again once it is painted.
    retrack_hover: bool,
    pending_menu: Option<PendingMenu>,
    pending_dialog: Option<PendingDialog>,
    actions: actions_ui::State,
    settings_dirty: bool,
    placement: Option<crate::settings::Placement>,
    always_on_top: bool,
    compact_mode: bool,
    minimize_to_tray: bool,
    hidden_to_tray: bool,
    requested_tab: Option<RequestedTab>,
    uia: uia::Controller,
    p4: phase4::State,
    p5: phase5a::State,
    /// The install card above the view.
    banner: InstallBanner,
    /// The version for which "Not now" hid the install card.
    install_dismissed: Option<String>,
    /// Whether this process is the copy installed in Program Files.
    running_installed: bool,
}

pub(crate) use handles::{
    FieldInput, classify_field, confirm_close as confirm_close_handle, report_close_failure,
};
pub(crate) use startup::STARTUP_RESULT;

pub(crate) struct PendingMenu {
    pub menu: Menu,
    pub point: POINT,
    pub selection: Option<Selection>,
}

impl App {
    pub fn new(
        hwnd: HWND,
        settings: Settings,
        args: LaunchArgs,
        language: Language,
        theme: Theme,
    ) -> Result<Self> {
        let (check_updates, last_update_check, update_notified) = (
            settings.check_updates,
            settings.last_update_check,
            settings.update_notified,
        );
        let compact_mode = settings.compact_mode;
        let always_on_top = settings.always_on_top;
        let minimize_to_tray = settings.minimize_to_tray;
        window::set_compact_flag(compact_mode);
        window::set_minimize_to_tray_flag(minimize_to_tray);
        if compact_mode {
            window::enter_compact_size(hwnd);
        }
        window::set_topmost(hwnd, always_on_top || compact_mode);

        let geometry = window::geometry(hwnd);
        let graphics = if geometry.minimized {
            None
        } else {
            Some(Graphics::new(
                windows::Win32::Foundation::HWND(hwnd),
                geometry.size,
                geometry.dpi,
            )?)
        };
        let search = SearchEdit::new(hwnd, language)?;
        if compact_mode {
            search.set_visible(false);
        }
        let port_edit = SearchEdit::port(hwnd)?;
        let handles = handles::HandleHost::new(hwnd, language)?;
        window::accept_file_drops(hwnd);
        let numbers = NumberFormat::current(language);
        let state = ViewState {
            mode: settings.mode,
            sort: settings.sort,
            columns: settings.columns,
            language,
            windows_directory: window::windows_directory(),
            cpu_per_core: settings.cpu_per_core,
            ..ViewState::default()
        };
        let notify_handle = hwnd as isize;
        let sampler = Sampler::start(SamplerConfig {
            interval: settings.refresh.interval(),
            mode: if geometry.minimized {
                SamplingMode::SystemOnly
            } else {
                SamplingMode::Full
            },
            process_gpu: false,
            notify: Some(Arc::new(move |_| window::post_snapshot(notify_handle))),
        });
        if settings.refresh == Refresh::Paused {
            sampler.sample_now();
        }
        let initial_tab = args
            .requested_tab
            .map_or(settings.tab, RequestedTab::into_tab);
        let initial_placement = if compact_mode {
            settings.placement
        } else {
            window::placement(hwnd, settings.placement)
        };
        let actions = actions_ui::State::new(settings.skip_end_task_confirmation, args.select);
        let tray = Some(TrayIcon::new(
            hwnd,
            window::TRAY_CALLBACK,
            theme.graphs[0],
            language,
        ));
        let performance = PerformanceView::default();
        let diagnosis = DiagnosisView::new(performance.shared_history());
        let running_installed = is_running_installed_copy();
        let mut banner = InstallBanner::default();
        banner.set_offer(install_offer(
            &args,
            settings.install_prompt_dismissed.as_deref(),
            running_installed,
        ));
        let mut app = Self {
            motion: Motion::default(),
            keyboard_focus: false,
            hwnd,
            search,
            palette: None,
            graphics,
            sampler,
            processes: ProcessView::new(state),
            performance,
            diagnosis,
            startup: StartupHost::new(language),
            diagnostics: DiagnosticsEngine::new(),
            badge: 0,
            port_edit,
            handles,
            who_slot: Arc::default(),
            who_id: 0,
            who_target: String::new(),
            etw: crate::etw_host::EtwHost::new(crate::integration::is_elevated()),
            record_in_background: settings.record_in_background,
            compact: CompactView::default(),
            chrome: Chrome::default(),
            tray,
            language,
            numbers,
            theme,
            geometry,
            tab: initial_tab,
            settings_return: initial_tab,
            settings_view: SettingsView::default(),
            refresh: settings.refresh,
            snapshot: None,
            dirty: true,
            presented: false,
            hover_overflow: false,
            hover_gear: false,
            tooltip: Tooltip::default(),
            buttons_held: false,
            hover_point: None,
            retrack_hover: false,
            pending_menu: None,
            pending_dialog: None,
            actions,
            settings_dirty: false,
            placement: initial_placement,
            always_on_top,
            compact_mode,
            minimize_to_tray,
            hidden_to_tray: args.tray,
            requested_tab: args.requested_tab,
            uia: uia::Controller::default(),
            p4: phase4::State::new(hwnd, language, settings.services_non_microsoft),
            p5: phase5a::State::new(hwnd, SearchEdit::details_filter(hwnd, language)?),
            banner,
            install_dismissed: settings.install_prompt_dismissed,
            running_installed,
        };
        app.processes
            .pane
            .set_height(f32::from(settings.details_height));
        app.performance.set_refresh(settings.refresh);
        app.measure_controls()?;
        app.layout();
        app.update_sampling();
        app.p4_read_sessions();
        app.begin_impact_check(args.tray);
        app.p5_init_updates(check_updates, last_update_check, update_notified);
        if args.updated {
            let text = language
                .get(Key::UpdateDone)
                .replace("{version}", env!("CARGO_PKG_VERSION"));
            if args.tray
                && let Some(tray) = &mut app.tray
            {
                tray.show_balloon(language.get(Key::Title), &text);
            }
            app.p5_note_set(text);
        }
        if initial_tab == Tab::Startup {
            app.refresh_startup();
        }
        Ok(app)
    }

    fn measure_controls(&mut self) -> Result<()> {
        if let Some(graphics) = &mut self.graphics {
            self.chrome.measure(graphics, self.language)?;
            self.settings_view.measure(graphics, self.language)?;
            self.processes.measure_controls(graphics, self.language)?;
            self.performance.measure_controls(graphics, self.language)?;
            self.diagnosis.measure_controls(graphics, self.language)?;
            self.p4.services.measure_controls(graphics, self.language)?;
            self.startup
                .view
                .measure_controls(graphics, self.language)?;
            self.search
                .update_font(self.geometry.dpi, graphics.variable_font());
            self.port_edit
                .update_font(self.geometry.dpi, graphics.variable_font());
            self.p5
                .filter_edit
                .update_font(self.geometry.dpi, graphics.variable_font());
            self.handles
                .edit
                .update_font(self.geometry.dpi, graphics.variable_font());
            if let Some(palette) = &mut self.palette {
                palette
                    .edit
                    .update_font(self.geometry.dpi, graphics.variable_font());
            }
        }
        Ok(())
    }

    fn layout(&mut self) {
        let (width, height) = self.geometry.size;
        let dpi = self.geometry.dpi;
        let width_dips = dpi.dips(width as i32);
        let height_dips = dpi.dips(height as i32);
        self.chrome.layout(width_dips, height_dips);
        self.banner.layout(self.chrome.view, dpi);
        if !self.banner_visible() {
            // Hidden (compact mode, Settings): the focus must not come back with the card.
            self.banner.clear_focus();
        }
        let view = self.view_bounds();
        self.processes.layout(view, dpi);
        self.performance.layout(view, dpi);
        self.diagnosis.layout(view, dpi);
        self.p4.services.layout(view, dpi);
        self.startup.view.layout(view, dpi);
        self.settings_view.layout(self.chrome.view, dpi);
        self.compact
            .layout(Rect::new(0.0, 0.0, width_dips, height_dips), dpi);
        if !self.compact_mode {
            self.search.place(self.chrome.edit_rect(), dpi);
        }
        self.port_edit.place(self.diagnosis.port_rect(), dpi);
        self.p5_place_filter();
        self.port_edit
            .set_visible(!self.compact_mode && self.tab == Tab::Diagnosis);
        self.handles.edit.place(self.diagnosis.drop_rect(), dpi);
        self.handles.edit.set_cue(
            self.diagnosis
                .drop_cue()
                .map_or("", |key| self.language.get(key)),
        );
        self.handles
            .edit
            .set_visible(!self.compact_mode && self.tab == Tab::Diagnosis);
        if let Some(palette) = &mut self.palette {
            palette.layout(width_dips, height_dips, dpi);
        }
    }

    /// The area of the views below the top bar: the install card takes its top on every tab
    /// but the Settings page, which keeps `chrome.view`. Valid after `layout`.
    fn view_bounds(&self) -> Rect {
        let mut view = self.chrome.view;
        if self.banner.is_shown() {
            view.top = self.banner.rect().bottom.clamp(view.top, view.bottom);
        }
        view
    }

    fn view_mut(&mut self) -> &mut dyn View {
        if self.compact_mode {
            return &mut self.compact;
        }
        match self.tab {
            Tab::Processes => &mut self.processes,
            Tab::Performance => &mut self.performance,
            Tab::Diagnosis => &mut self.diagnosis,
            Tab::Services => &mut self.p4.services,
            Tab::Startup => &mut self.startup.view,
            Tab::Settings => &mut self.settings_view,
        }
    }

    /// Ends every running animation at its final state (the theme changed under it).
    fn reset_motion(&mut self) {
        self.motion = Motion::default();
        self.chrome.lens = None;
        if let Some(palette) = &mut self.palette {
            palette.opacity = 1.0;
            let dpi = self.geometry.dpi;
            let (w, h) = self.geometry.size;
            palette.layout(dpi.dips(w as i32), dpi.dips(h as i32), dpi);
        }
        self.processes.pane.reveal = 1.0;
        self.processes.relayout();
        window::animation_timer(self.hwnd, false);
    }

    pub fn animate(&mut self) {
        let enabled = self.theme.motion && !self.geometry.minimized && !self.hidden_to_tray;
        let settings_running = self.tab == Tab::Settings && self.settings_view.animate(enabled);
        let m = &mut self.motion;
        if m.lens.is_some() {
            let t = ease(&mut m.lens, 180.0, enabled);
            let dest = self.chrome.target(self.tab);
            let mix = |a, b| a + (b - a) * t;
            self.chrome.lens = m.lens.map(|_| Rect {
                left: mix(m.from.left, dest.left),
                right: mix(m.from.right, dest.right),
                ..dest
            });
        }
        if m.sheet.is_some() {
            if let Some(palette) = &mut self.palette {
                palette.opacity = ease(&mut m.sheet, 120.0, enabled);
                let dpi = self.geometry.dpi;
                let (w, h) = self.geometry.size;
                palette.layout(dpi.dips(w as i32), dpi.dips(h as i32), dpi);
            } else {
                m.sheet = None;
            }
        }
        let pane = m.pane.is_some();
        if pane {
            self.processes.pane.reveal =
                ease(&mut m.pane, 160.0, enabled && self.processes.pane.is_open());
            self.processes.relayout();
        }
        window::animation_timer(
            self.hwnd,
            m.lens.is_some() || m.sheet.is_some() || m.pane.is_some() || settings_running,
        );
        if pane {
            self.p5_place_filter();
            self.sync_uia(false);
            if self.motion.pane.is_none() {
                self.prioritize_visible();
            }
        }
        self.request_paint();
    }

    pub(crate) fn request_paint(&mut self) {
        self.dirty = true;
        if !self.geometry.minimized && !self.hidden_to_tray {
            window::invalidate(self.hwnd);
        }
    }

    pub fn has_frame(&self) -> bool {
        self.presented
    }
    pub fn search_has_focus(&self) -> bool {
        !self.compact_mode && self.search.has_focus()
    }
    pub fn is_compact(&self) -> bool {
        self.compact_mode
    }
    /// Whether the window is hidden in the notification area.
    pub fn is_hidden_to_tray(&self) -> bool {
        self.hidden_to_tray
    }
    /// Whether the install card is on screen (never on the Settings page or in compact mode).
    fn banner_visible(&self) -> bool {
        self.banner.is_shown() && !self.compact_mode && self.tab != Tab::Settings
    }
    pub fn always_on_top(&self) -> bool {
        self.always_on_top
    }
    pub fn language(&self) -> Language {
        self.language
    }
    pub fn theme(&self) -> Theme {
        self.theme
    }
    pub fn numbers(&self) -> NumberFormat {
        self.numbers.clone()
    }
    pub fn self_cpu_percent(&self) -> Option<f32> {
        let pid = std::process::id();
        self.snapshot
            .as_ref()
            .and_then(|snap| snap.process(pid))
            .map(|p| p.cpu_percent)
    }

    fn paint_context(&self) -> PaintContext<'_> {
        PaintContext {
            theme: &self.theme,
            language: self.language,
            numbers: &self.numbers,
            dpi: self.geometry.dpi,
            cpu_per_core: self.processes.state.cpu_per_core,
        }
    }

    pub fn paint(&mut self) {
        if !self.dirty
            || self.geometry.minimized
            || self.hidden_to_tray
            || (self.snapshot.is_none() && self.palette.is_none())
        {
            return;
        }
        self.dirty = false;
        let retrack = std::mem::take(&mut self.retrack_hover);
        let frame_log = frame_log_path();
        let started = frame_log.map(|_| std::time::Instant::now());
        let result = self.draw();
        if let (Some(path), Some(started)) = (frame_log, started) {
            log_frame(path, self.tab, started.elapsed());
        }
        if let Err(error) = result {
            self.graphics = None;
            self.presented = false;
            if gfx::is_device_lost(&error) {
                if self.draw().is_err() {
                    self.graphics = None;
                }
            } else {
                eprintln!("{error}");
            }
        } else if retrack && let Some(point) = self.hover_point {
            // The scrolled content (and its info badges) is on screen now: track it again.
            self.mouse(MouseEvent::Move(point));
        }
    }

    fn draw(&mut self) -> Result<()> {
        if self.graphics.is_none() {
            self.graphics = Some(Graphics::new(
                windows::Win32::Foundation::HWND(self.hwnd),
                self.geometry.size,
                self.geometry.dpi,
            )?);
            self.measure_controls()?;
            self.layout();
        }
        let context = PaintContext {
            theme: &self.theme,
            language: self.language,
            numbers: &self.numbers,
            dpi: self.geometry.dpi,
            cpu_per_core: self.processes.state.cpu_per_core,
        };
        let startup_text = self.tab_status_text(&context);
        let status = Status {
            tab: self.tab,
            refresh: self.refresh,
            snapshot: self.snapshot.as_deref(),
            matched_processes: (self.tab == Tab::Processes
                && !self.processes.state.filter.trim().is_empty())
            .then(|| self.processes.table.matched_processes()),
            hover_overflow: self.hover_overflow,
            hover_gear: self.hover_gear,
            diagnosis_badge: self.badge,
            startup_text: startup_text.as_deref(),
            note: self
                .p4
                .note()
                .or_else(|| self.etw_note())
                .or_else(|| self.p5.note())
                .or_else(|| self.p5.update_note()),
        };
        self.chrome.search_focused = self.search_has_focus();
        self.chrome.palette_search =
            (self.palette.is_some() && !self.compact_mode).then(|| self.search.text());
        let compact_mode = self.compact_mode;
        let banner_focus = self.banner_has_focus();
        let banner = self.banner_visible().then_some(&self.banner);
        let view: &dyn View = if compact_mode {
            &self.compact
        } else {
            match self.tab {
                Tab::Processes => &self.processes,
                Tab::Performance => &self.performance,
                Tab::Diagnosis => &self.diagnosis,
                Tab::Services => &self.p4.services,
                Tab::Startup => &self.startup.view,
                Tab::Settings => &self.settings_view,
            }
        };
        if let Some(graphics) = &mut self.graphics {
            graphics.keyboard_focus =
                self.keyboard_focus && !self.chrome.search_focused && self.palette.is_none();
            let banded = !compact_mode
                && self.tab == Tab::Processes
                && !self.processes.pane.is_open()
                && self.palette.is_none();
            graphics.frame(&self.theme, banded, |graphics| {
                view.paint(graphics, &context)?;
                if let Some(banner) = banner {
                    banner.paint(graphics, &context, banner_focus)?;
                }
                if !compact_mode {
                    self.chrome.paint(graphics, &context, &status)?;
                }
                if let Some(palette) = &self.palette {
                    palette.paint(graphics, &context)?;
                }
                if let Some(target) = self.tooltip.visible() {
                    let dpi = self.geometry.dpi;
                    let bounds = Rect::new(
                        0.0,
                        0.0,
                        dpi.dips(self.geometry.size.0 as i32),
                        dpi.dips(self.geometry.size.1 as i32),
                    );
                    tooltip::paint_tooltip(graphics, &context, target, bounds)?;
                }
                Ok(())
            })?;
            self.presented = true;
        }
        Ok(())
    }

    pub fn on_geometry(&mut self) {
        let next = window::geometry(self.hwnd);
        if !self.compact_mode && !self.hidden_to_tray {
            let placement = window::placement(self.hwnd, self.placement);
            if self.placement != placement {
                self.placement = placement;
                self.schedule_save();
            }
        }
        if next == self.geometry {
            return;
        }
        let restored = self.geometry.minimized && !next.minimized;
        let visibility_changed = self.geometry.minimized != next.minimized;
        let dpi_changed = self.geometry.dpi != next.dpi;
        self.geometry = next;
        if visibility_changed {
            self.update_sampling();
        }
        if restored {
            self.sampler.sample_now();
        }
        if self.geometry.minimized {
            return;
        }
        if let Some(graphics) = &mut self.graphics
            && let Err(error) = graphics.resize(self.geometry.size, self.geometry.dpi)
        {
            self.graphics = None;
            self.presented = false;
            if !gfx::is_device_lost(&error) {
                eprintln!("{error}");
            }
        }
        if dpi_changed && let Err(error) = self.measure_controls() {
            eprintln!("{error}");
        }
        self.layout();
        self.prioritize_visible();
        self.request_paint();
        self.sync_uia(false);
    }

    pub fn on_setting_change(&mut self) {
        let theme = Theme::current();
        let numbers = NumberFormat::current(self.language);
        if self.theme == theme && self.numbers == numbers {
            return;
        }
        self.numbers = numbers;
        if self.theme != theme {
            self.theme = theme;
            if self.tab == Tab::Settings {
                self.refresh_settings();
            }
            self.reset_motion();
            window::set_theme(theme);
            theme.apply_menu_mode();
            theme.apply_title_bar(self.hwnd);
            if let Some(graphics) = &mut self.graphics {
                graphics.clear_theme_cache();
            }
            self.search.invalidate();
            if let Some(palette) = &self.palette {
                palette.edit.invalidate();
            }
        }
        self.request_paint();
        self.sync_uia(false);
    }

    pub fn on_snapshot(&mut self) {
        let Some(snapshot) = self.sampler.latest() else {
            return;
        };
        if self
            .snapshot
            .as_ref()
            .is_some_and(|last| last.seq >= snapshot.seq)
        {
            return;
        }
        let gpu = self.processes.gpu_available();
        self.performance.on_snapshot(Arc::clone(&snapshot));
        self.diagnostics.update(&snapshot);
        self.diagnosis.on_snapshot(Arc::clone(&snapshot));
        self.update_findings();
        self.p4_on_snapshot(&snapshot);
        self.update_etw(&snapshot);
        self.expire_startup_busy();
        if snapshot.mode == SamplingMode::Full {
            self.observe_impact(&snapshot);
        }
        // A hidden window that keeps recording only needs the history and the diagnostics:
        // the tables are rebuilt from a fresh sample when the window comes back.
        let recording_only = snapshot.mode == SamplingMode::Full && self.is_inactive();
        if !recording_only {
            self.processes.on_snapshot(Arc::clone(&snapshot));
            self.compact.on_snapshot(Arc::clone(&snapshot));
        }
        if gpu != self.processes.gpu_available() {
            self.processes.layout(self.view_bounds(), self.geometry.dpi);
            self.update_sampling();
        }
        self.update_tray(&snapshot);
        let full = snapshot.mode == SamplingMode::Full;
        self.snapshot = Some(Arc::clone(&snapshot));
        self.p5_on_snapshot(&snapshot);
        if full && let Some(key) = self.actions.select.take() {
            self.select_key(key);
        }
        self.prioritize_visible();
        self.request_paint();
        self.sync_uia(false);
    }

    fn is_inactive(&self) -> bool {
        self.geometry.minimized || self.hidden_to_tray
    }

    /// Refreshes the badge, and the list when the Diagnosis tab shows it.
    fn update_findings(&mut self) {
        let findings = self.diagnostics.findings();
        let badge = diagnosis_text::badge_count(findings);
        if self.tab == Tab::Diagnosis && !self.compact_mode {
            self.diagnosis.set_findings(findings);
        }
        if badge != self.badge {
            self.badge = badge;
            self.request_paint();
        }
    }

    fn update_tray(&mut self, snapshot: &Snapshot) {
        let Some(tray) = &mut self.tray else {
            return;
        };
        let mut cpu_buf = [0.0_f32; TRAY_SAMPLES];
        let history = self.performance.history();
        let range = history.cpu_total().fill_window(
            history.total_samples(),
            &mut cpu_buf,
            from_centi_percent,
        );
        let fallback = [snapshot.system.cpu.total_percent];
        let samples = if range.is_empty() {
            &fallback[..]
        } else {
            &cpu_buf[range]
        };
        let used = used_memory(&snapshot.system);
        let total = snapshot.system.memory.physical_total;
        let mem_pct = if total > 0 {
            (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        tray.update(
            samples,
            snapshot.system.cpu.total_percent,
            mem_pct,
            self.theme.graphs[0],
            self.language,
            &self.numbers,
        );
    }

    fn update_sampling(&mut self) {
        let inactive = self.geometry.minimized || self.hidden_to_tray;
        let show_processes = !inactive && !self.compact_mode && self.tab == Tab::Processes;
        let show_diagnosis = !inactive && !self.compact_mode && self.tab == Tab::Diagnosis;
        self.sampler.set_signatures_enabled(
            show_processes
                && (self.processes.column_visible(Column::Signature)
                    || self.processes.column_visible(Column::Security)
                    || self.processes.pane.is_open()),
        );
        // The GPU top list of the history needs per-process GPU use while it is on screen.
        self.sampler.set_process_gpu(
            show_diagnosis || (show_processes && self.processes.column_visible(Column::Gpu)),
        );
        self.sampler
            .set_cpu_frequency(!inactive && !self.compact_mode && self.tab == Tab::Performance);
        // A hidden window records in Full mode only when the user asked for it.
        // The startup impact measurement needs processes even while the window is hidden.
        let measuring = self.startup.measuring();
        self.sampler.set_mode(
            if inactive && !self.record_in_background && !measuring && !self.p4_keep_recording() {
                SamplingMode::SystemOnly
            } else {
                SamplingMode::Full
            },
        );
        let interval = self.refresh.interval().map(|duration| {
            if inactive && !measuring {
                duration.max(MINIMIZED_REFRESH)
            } else {
                duration
            }
        });
        self.sampler.set_interval(if measuring {
            Some(
                interval.map_or(self.startup.sampling_interval(), |duration| {
                    duration.min(self.startup.sampling_interval())
                }),
            )
        } else {
            interval
        });
        self.update_etw_demand(show_processes);
        self.p5_update_services();
        self.p4_update_timer();
    }

    fn prioritize_visible(&self) {
        let inactive = self.geometry.minimized || self.hidden_to_tray;
        let mut keys = if inactive {
            Vec::new()
        } else if self.compact_mode {
            self.compact.visible_process_keys()
        } else if self.tab == Tab::Processes {
            self.processes.visible_process_keys()
        } else {
            Vec::new()
        };
        if !inactive
            && self.tab == Tab::Processes
            && !self.compact_mode
            && let Some(key) = self.p5_pane_key()
        {
            keys.insert(0, key);
        }
        self.sampler.prioritize_details(&keys);
    }

    fn schedule_save(&mut self) {
        self.settings_dirty = true;
        window::start_save_timer(self.hwnd);
    }

    pub fn save_settings(&mut self, closing: bool) {
        if !closing && !self.settings_dirty {
            return;
        }
        self.settings_dirty = false;
        let settings = Settings {
            placement: self.placement,
            tab: if self.tab == Tab::Settings {
                self.settings_return
            } else {
                self.tab
            },
            theme: theme::preference(),
            mode: self.processes.state.mode,
            sort: self.processes.state.sort,
            columns: self.processes.state.columns.clone(),
            refresh: self.refresh,
            cpu_per_core: self.processes.state.cpu_per_core,
            skip_end_task_confirmation: self.actions.skip_confirmation,
            always_on_top: self.always_on_top,
            compact_mode: self.compact_mode,
            minimize_to_tray: self.minimize_to_tray,
            record_in_background: self.record_in_background,
            services_non_microsoft: self.p4_non_microsoft(),
            details_height: self.processes.pane.height().round() as u16,
            check_updates: self.p5.check_updates(),
            last_update_check: self.p5.last_update_check(),
            update_notified: self.p5.update_notified().to_owned(),
            install_prompt_dismissed: self.install_dismissed.clone(),
        };
        if let Err(error) = settings.save() {
            eprintln!("{error}");
        }
    }

    pub fn on_close(&mut self) {
        if !self.compact_mode && !self.hidden_to_tray {
            self.placement = window::placement(self.hwnd, self.placement);
        }
    }

    pub fn on_destroy(&mut self) {
        self.uia.disconnect();
        self.tray = None;
    }

    pub fn on_taskbar_created(&mut self) {
        if let Some(tray) = &mut self.tray {
            tray.readd();
        }
    }

    pub fn hide_to_tray(&mut self) {
        if !self.minimize_to_tray || self.hidden_to_tray {
            return;
        }
        self.hide_tooltip();
        self.hidden_to_tray = true;
        window::hide_window(self.hwnd);
        self.update_sampling();
    }

    pub fn restore_from_tray(&mut self) {
        let was_hidden = self.hidden_to_tray || self.geometry.minimized;
        self.hidden_to_tray = false;
        window::restore_and_activate(self.hwnd);
        self.geometry = window::geometry(self.hwnd);
        if was_hidden {
            self.update_sampling();
            self.sampler.sample_now();
        }
        self.request_paint();
    }

    pub fn balloon_clicked(&mut self) {
        if self.p5.update_known() {
            let command =
                phase5a::update_click_command(self.running_installed, self.p5.update_failed());
            self.execute(command);
        }
    }

    pub fn on_forwarded_select(&mut self, key: rtm_core::model::ProcessKey) {
        if self.compact_mode {
            self.toggle_compact_mode();
        }
        if !self.select_key(key) {
            self.actions.select = Some(key);
            self.sampler.sample_now();
        }
    }

    pub fn on_forwarded_tab(&mut self, tab: RequestedTab) {
        self.requested_tab = Some(tab);
        self.execute(Command::SwitchTab(tab.into_tab()));
    }

    #[allow(dead_code)]
    pub fn requested_tab(&self) -> Option<RequestedTab> {
        self.requested_tab
    }

    pub fn on_search_change(&mut self) {
        if self.startup_tab_visible() {
            if self.apply_startup_filter() {
                self.request_paint();
                self.sync_uia(false);
            }
            return;
        }
        if self.processes.set_filter(self.search.text()) {
            self.prioritize_visible();
            self.request_paint();
            self.sync_uia(false);
        }
        self.p4_search_changed();
    }

    /// Replaces the text of the search box and filters by it.
    fn set_search_text(&mut self, text: &str) {
        self.search.set_text(text);
        self.on_search_change();
    }

    pub fn palette_is_open(&self) -> bool {
        self.palette.is_some()
    }

    fn open_palette(&mut self, input: Option<&str>) {
        if self.actions.picking {
            return;
        }
        self.drop_banner_focus();
        if self.palette.is_none() {
            let mut palette = match Palette::new(self.hwnd, self.language, self.search_has_focus())
            {
                Ok(palette) => palette,
                Err(error) => {
                    eprintln!("{error}");
                    return;
                }
            };
            let (width, height) = self.geometry.size;
            let dpi = self.geometry.dpi;
            palette.edit.update_font(
                dpi,
                self.graphics.as_ref().is_some_and(Graphics::variable_font),
            );
            palette.layout(dpi.dips(width as i32), dpi.dips(height as i32), dpi);
            self.palette = Some(palette);
            // The native search edit would show through the dim layer: hide it while the
            // palette is open (the chrome draws its text instead).
            if !self.compact_mode {
                self.search.set_visible(false);
            }
            if self.theme.motion {
                self.motion.sheet = Some(std::time::Instant::now());
                self.animate();
            }
        }
        if let Some(palette) = &self.palette {
            if let Some(input) = input {
                palette.edit.set_text(input);
            }
            palette.edit.focus();
        }
        self.on_palette_change();
    }

    pub fn dismiss_palette(&mut self, restore_focus: bool) {
        if let Some(palette) = self.palette.take() {
            let restore_search = palette.restore_search_focus && !self.compact_mode;
            drop(palette);
            if !self.compact_mode {
                self.search.show_no_activate();
            }
            if restore_focus {
                if restore_search {
                    self.search.focus();
                } else {
                    window::focus(self.hwnd);
                }
            }
            self.request_paint();
        }
    }

    pub fn on_palette_blur(&mut self) {
        if self
            .palette
            .as_ref()
            .is_some_and(|palette| !palette.edit.has_focus())
        {
            self.dismiss_palette(false);
        }
    }

    pub fn on_palette_change(&mut self) {
        let context = PaintContext {
            theme: &self.theme,
            language: self.language,
            numbers: &self.numbers,
            dpi: self.geometry.dpi,
            cpu_per_core: self.processes.state.cpu_per_core,
        };
        if let Some(palette) = &mut self.palette
            && palette.refresh(self.processes.snapshot().map(Arc::as_ref), &context)
        {
            let dpi = self.geometry.dpi;
            let (w, h) = self.geometry.size;
            palette.layout(dpi.dips(w as i32), dpi.dips(h as i32), dpi);
            self.request_paint();
        }
    }

    pub fn move_palette_selection(&mut self, delta: isize) {
        if let Some(palette) = &mut self.palette {
            palette.move_selection(delta);
            self.request_paint();
        }
    }

    pub fn accept_palette_selection(&mut self) {
        self.on_palette_change();
        if let Some(action) = self.palette.as_mut().and_then(Palette::take_selection) {
            self.run_palette_action(action);
        }
    }

    fn run_palette_action(&mut self, action: PaletteAction) {
        if matches!(action, PaletteAction::PromptPort) {
            self.open_palette(Some("port "));
            return;
        }
        self.dismiss_palette(true);
        match action {
            PaletteAction::Command(command) => {
                let tab = match command {
                    Command::SwitchTab(tab) => Some(tab),
                    Command::TogglePerCoreCpu => Some(Tab::Performance),
                    Command::SetMode(_)
                    | Command::FocusTable
                    | Command::FocusSearch
                    | Command::ClearSearch => Some(Tab::Processes),
                    command
                        if command.is_process_action()
                            && command != Command::RestartAsAdministrator =>
                    {
                        Some(Tab::Processes)
                    }
                    _ => None,
                };
                if let Some(tab) = tab {
                    if self.compact_mode {
                        self.toggle_compact_mode();
                    }
                    self.execute(Command::SwitchTab(tab));
                }
                self.execute(command);
            }
            PaletteAction::Select(key) => {
                if self
                    .processes
                    .snapshot()
                    .and_then(|snapshot| snapshot.process(key.pid))
                    .is_some_and(|process| process.key == key)
                {
                    self.select_key(key);
                }
            }
            PaletteAction::SelectOwner(pid) => {
                let key = self
                    .processes
                    .snapshot()
                    .and_then(|snapshot| snapshot.process(pid))
                    .map(|process| process.key);
                if let Some(key) = key {
                    self.on_forwarded_select(key);
                }
            }
            PaletteAction::EndMatches(keys) => {
                if let Some(selection) = self
                    .processes
                    .snapshot()
                    .and_then(|snapshot| Selection::from_keys(Arc::clone(snapshot), &keys))
                {
                    self.execute_menu(Command::EndTask, Some(selection));
                }
            }
            PaletteAction::PromptPort => {}
        }
    }

    pub fn start_search_with_char(&mut self, wparam: WPARAM, lparam: LPARAM) {
        if !self.search_has_focus() && self.handle_performance_char(wparam) {
            return;
        }
        if !self.search_has_focus() {
            self.execute(Command::FocusSearch);
            self.search.select_all();
        }
        self.search.forward_char(wparam, lparam);
    }

    fn handle_performance_char(&mut self, wparam: WPARAM) -> bool {
        if self.tab == Tab::Performance
            && matches!(wparam, 0x43 | 0x63)
            && self.performance.is_cpu_selected()
        {
            self.execute(Command::TogglePerCoreCpu);
            return true;
        }
        false
    }

    /// What the current view (or the details pane under the pointer) explains at `point`.
    fn help_at(&self, point: Point) -> Option<HelpTarget> {
        if self.palette.is_some() || self.compact_mode {
            return None;
        }
        if self.tab == Tab::Processes && self.processes.pane.contains(point) {
            return self.processes.pane.help_at(point);
        }
        let view: &dyn View = match self.tab {
            Tab::Processes => &self.processes,
            Tab::Performance => &self.performance,
            Tab::Diagnosis => &self.diagnosis,
            Tab::Services => &self.p4.services,
            Tab::Startup => &self.startup.view,
            Tab::Settings => &self.settings_view,
        };
        view.help_at(point)
    }

    /// Drops a pending or visible tooltip.
    pub(crate) fn hide_tooltip(&mut self) {
        window::tooltip_timer(self.hwnd, false);
        if self.tooltip.hide() {
            self.request_paint();
        }
    }

    /// The hover delay elapsed.
    pub(crate) fn fire_tooltip(&mut self) {
        window::tooltip_timer(self.hwnd, false);
        if self.geometry.minimized || self.hidden_to_tray {
            self.hide_tooltip();
            return;
        }
        if self.tooltip.fire() {
            self.request_paint();
        }
    }

    /// Records whether a mouse button is down, from the `wParam` of a mouse move.
    pub(crate) fn set_buttons_held(&mut self, held: bool) {
        self.buttons_held = held;
    }

    fn track_tooltip(&mut self, event: MouseEvent) {
        let MouseEvent::Move(point) = event else {
            self.hover_point = match event {
                MouseEvent::Leave => None,
                _ => self.hover_point,
            };
            self.hide_tooltip();
            return;
        };
        self.hover_point = Some(point);
        let target = tooltip::hover_target(self.help_at(point), self.buttons_held);
        let was_visible = self.tooltip.visible().is_some();
        match self.tooltip.hover(target) {
            TooltipAction::None => {}
            TooltipAction::StartTimer => {
                window::tooltip_timer(self.hwnd, true);
                if was_visible {
                    self.request_paint();
                }
            }
            TooltipAction::Hide => self.hide_tooltip(),
        }
    }

    pub fn mouse(&mut self, event: MouseEvent) {
        // A click never leaves the keyboard focus on the card: it acts and lets go.
        let had_card_focus = matches!(event, MouseEvent::Down(..)) && self.banner.has_focus();
        if had_card_focus {
            self.banner.clear_focus();
        }
        self.mouse_event(event);
        if had_card_focus {
            self.request_paint();
            self.sync_uia(false);
        }
    }

    fn mouse_event(&mut self, event: MouseEvent) {
        if self.actions.picking {
            return;
        }
        self.track_tooltip(event);
        if matches!(event, MouseEvent::Down(..)) && self.keyboard_focus {
            self.keyboard_focus = false;
            self.request_paint();
        }
        if let Some(palette) = &mut self.palette {
            if let MouseEvent::Down(point, _) = event {
                if let Some(action) = palette.take_clicked(point) {
                    self.run_palette_action(action);
                } else if !palette.panel_bounds().contains(point) {
                    self.dismiss_palette(true);
                }
            }
            return;
        }
        if self.compact_mode {
            if matches!(event, MouseEvent::Down(_, _)) {
                window::focus(self.hwnd);
            }
            let response = self.compact.mouse(event);
            self.apply_response(response);
            return;
        }
        if let MouseEvent::Down(point, _) = event {
            window::focus(self.hwnd);
            if let Some(tab) = self.chrome.tab_at(point) {
                self.execute(Command::SwitchTab(tab));
                return;
            }
            if self.chrome.search.contains(point) {
                self.search.focus();
                return;
            }
            if self.chrome.gear.contains(point) {
                self.execute(if self.tab == Tab::Settings {
                    Command::CloseSettings
                } else {
                    Command::OpenSettings
                });
                return;
            }
            if self.chrome.overflow.contains(point) {
                self.open_overflow();
                return;
            }
            if self.chrome.status_rect().contains(point) && self.p5.update_note().is_some() {
                let command =
                    phase5a::update_click_command(self.running_installed, self.p5.update_failed());
                self.execute(command);
                return;
            }
        }
        let hovering = match event {
            MouseEvent::Move(point) => self.chrome.overflow.contains(point),
            MouseEvent::Leave => false,
            _ => self.hover_overflow,
        };
        if hovering != self.hover_overflow {
            self.hover_overflow = hovering;
            self.request_paint();
        }
        let hovering_gear = match event {
            MouseEvent::Move(point) => self.chrome.gear.contains(point),
            MouseEvent::Leave => false,
            _ => self.hover_gear,
        };
        if hovering_gear != self.hover_gear {
            self.hover_gear = hovering_gear;
            self.request_paint();
        }
        // A drag of the view (a column, a scroll bar) keeps its events while it crosses the card.
        if self.banner_visible() && !window::has_capture(self.hwnd) {
            let point = match event {
                MouseEvent::Down(point, _) | MouseEvent::Move(point) => Some(point),
                _ => None,
            };
            if point.is_some_and(|point| self.banner.rect().contains(point)) {
                let response = self.banner.mouse(event);
                self.apply_response(response);
                return;
            }
            if self.banner.has_hover() {
                let response = self.banner.mouse(MouseEvent::Leave);
                self.apply_response(response);
            }
        }
        let response = self.view_mut().mouse(event);
        // Only a wheel that moved the content leaves the hover target to be found again.
        if matches!(event, MouseEvent::Wheel { .. }) && response.changed {
            self.retrack_hover = true;
        }
        self.apply_response(response);
        if self.tab == Tab::Startup {
            self.flush_startup_settings();
        }
    }

    fn apply_response(&mut self, response: Response) {
        match response.capture {
            Capture::Start => window::capture(self.hwnd),
            Capture::Release => window::release_capture(self.hwnd),
            Capture::Keep => {}
        }
        if response.visible_changed {
            self.prioritize_visible();
        }
        if response.changed {
            self.request_paint();
        }
        if response.changed || response.visible_changed {
            self.sync_uia(false);
        }
        self.p4_after_response();
        self.p5_after_response();
        if let Some(command) = response.command {
            self.execute(command);
        }
    }

    fn overflow_state(&self) -> OverflowState {
        OverflowState {
            always_on_top: self.always_on_top,
            compact_mode: self.compact_mode,
            minimize_to_tray: self.minimize_to_tray,
            cpu_per_core: self.processes.state.cpu_per_core,
            record_in_background: self.record_in_background,
            check_updates: self.p5.check_updates(),
            update_version: self.p5.update_version(),
            start_with_windows: autostart::is_enabled(),
            ifeo: ifeo::query_status(),
            sessions: self.p4_sessions(),
        }
    }

    pub fn open_overflow(&mut self) {
        let point = Point {
            x: self.chrome.overflow.right,
            y: self.chrome.overflow.bottom,
        };
        // The sessions in the menu come from the last read; read them again for the next time.
        self.p4_read_sessions();
        let state = self.overflow_state();
        if let Some(menu) = Menu::overflow(self.refresh, &state, &self.paint_context()) {
            self.queue_menu(
                menu,
                window::client_to_screen(self.hwnd, point, self.geometry.dpi),
            );
        }
    }

    pub fn context_menu(&mut self, screen: POINT) {
        if self.palette_is_open() {
            return;
        }
        if self.compact_mode {
            let state = self.overflow_state();
            if let Some(menu) = Menu::overflow(self.refresh, &state, &self.paint_context()) {
                self.queue_menu(menu, screen);
            }
            return;
        }
        if self.tab == Tab::Startup && !self.actions.picking {
            self.startup_context_menu(screen);
            return;
        }
        if self.tab == Tab::Services && !self.actions.picking {
            self.p4_context_menu(screen);
            return;
        }
        if self.tab != Tab::Processes || self.actions.picking {
            return;
        }
        let mouse = (screen.x != -1 || screen.y != -1)
            .then(|| window::screen_to_client(self.hwnd, screen, self.geometry.dpi));
        if mouse.is_some_and(|point| self.processes.header_contains(point)) {
            if let Some(menu) = Menu::columns(
                &self.processes.state.columns,
                self.processes.gpu_available(),
                &self.paint_context(),
            ) {
                self.queue_menu(menu, screen);
            }
        } else if let Some(point) = self.processes.context_target(mouse) {
            window::focus(self.hwnd);
            self.request_paint();
            if let Some(selection) = Selection::from_view(&self.processes)
                && let Some(menu) = Menu::process_actions(&selection, &self.paint_context())
            {
                self.pending_menu = Some(PendingMenu {
                    menu,
                    point: window::client_to_screen(self.hwnd, point, self.geometry.dpi),
                    selection: Some(selection),
                });
                window::post_menu(self.hwnd);
            }
        }
    }

    fn queue_menu(&mut self, menu: Menu, screen: POINT) {
        self.pending_menu = Some(PendingMenu {
            menu,
            point: screen,
            selection: None,
        });
        window::post_menu(self.hwnd);
    }

    pub fn take_menu(&mut self) -> Option<PendingMenu> {
        self.pending_menu.take()
    }

    fn queue_dialog(&mut self, dialog: PendingDialog) {
        self.pending_dialog = Some(dialog);
        window::post_dialog(self.hwnd);
    }

    pub fn take_dialog(&mut self) -> Option<PendingDialog> {
        self.pending_dialog.take()
    }

    fn toggle_compact_mode(&mut self) {
        if !self.compact_mode {
            self.placement = window::placement(self.hwnd, self.placement);
            self.compact_mode = true;
            window::set_compact_flag(true);
            self.search.set_visible(false);
            window::enter_compact_size(self.hwnd);
            window::set_topmost(self.hwnd, true);
            self.port_edit.set_visible(false);
            self.handles.edit.set_visible(false);
        } else {
            self.compact_mode = false;
            window::set_compact_flag(false);
            window::set_topmost(self.hwnd, self.always_on_top);
            window::exit_compact_size(self.hwnd, self.placement);
            self.search.set_visible(true);
            self.port_edit.set_visible(self.tab == Tab::Diagnosis);
            self.handles.edit.set_visible(self.tab == Tab::Diagnosis);
        }
        self.geometry = window::geometry(self.hwnd);
        if let Some(graphics) = &mut self.graphics
            && let Err(error) = graphics.resize(self.geometry.size, self.geometry.dpi)
        {
            self.graphics = None;
            self.presented = false;
            if !gfx::is_device_lost(&error) {
                eprintln!("{error}");
            }
        }
        self.layout();
        self.update_sampling();
    }

    pub fn execute_menu(&mut self, command: Command, selection: Option<Selection>) {
        if let Some(selection) = selection
            && command.is_process_action()
            && command != Command::PickWindow
        {
            self.actions.queue(
                self.hwnd,
                Invocation {
                    command,
                    selection: Some(selection),
                },
            );
        } else {
            self.execute(command);
        }
    }

    pub fn take_action_request(&mut self) -> Option<(actions_ui::Ui, Invocation, bool)> {
        Some((
            actions_ui::Ui {
                hwnd: self.hwnd,
                language: self.language,
            },
            self.actions.take_request()?,
            self.actions.skip_confirmation,
        ))
    }

    pub fn take_action_report(&mut self) -> Option<(actions_ui::Ui, actions_ui::Report)> {
        Some((
            actions_ui::Ui {
                hwnd: self.hwnd,
                language: self.language,
            },
            self.actions.take_report()?,
        ))
    }

    pub fn apply_action_effect(&mut self, effect: Effect) {
        if effect.skip_confirmation {
            self.actions.skip_confirmation = true;
            self.schedule_save();
        }
        if let Some(job) = effect.job {
            self.actions.start(self.hwnd, job);
        } else {
            self.sampler.sample_now();
        }
    }

    pub fn picker_active(&self) -> bool {
        self.actions.picking
    }

    fn start_picker(&mut self) {
        self.mouse(MouseEvent::Leave);
        window::focus(self.hwnd);
        window::capture(self.hwnd);
        self.actions.picking = actions_ui::has_capture(self.hwnd);
        if self.actions.picking {
            actions_ui::crosshair();
        }
    }

    pub fn finish_picker(&mut self, pick: bool) -> bool {
        if !self.actions.picking {
            return false;
        }
        let picked = pick.then(actions_ui::picked_key).flatten();
        self.actions.picking = false;
        window::release_capture(self.hwnd);
        actions_ui::reset_cursor();
        if let Some(key) = picked
            && !self.select_key(key)
        {
            self.actions.select = Some(key);
            self.sampler.sample_now();
        }
        true
    }

    pub fn capture_lost(&mut self) {
        if !actions_ui::has_capture(self.hwnd) {
            self.finish_picker(false);
            self.mouse(MouseEvent::CaptureLost);
        }
    }

    /// Select exactly this process: a different process that reuses the PID is not it.
    fn select_key(&mut self, key: rtm_core::model::ProcessKey) -> bool {
        let known = self
            .processes
            .snapshot()
            .and_then(|snapshot| snapshot.process(key.pid))
            .is_some_and(|process| process.key == key);
        if !known {
            return false;
        }
        if self.compact_mode {
            self.toggle_compact_mode();
        }
        self.execute(Command::SwitchTab(Tab::Processes));
        if self.processes.state.mode != Mode::List
            && !self
                .processes
                .table
                .rows()
                .iter()
                .any(|row| row.key == Some(key))
        {
            self.execute(Command::SetMode(Mode::List));
        }
        let response = self.processes.table.select_process(key).or_else(|| {
            self.search.clear();
            self.processes.set_filter(String::new());
            self.execute(Command::SetMode(Mode::List));
            self.processes.table.select_process(key)
        });
        if let Some(response) = response {
            self.apply_response(response);
            window::focus(self.hwnd);
            return true;
        }
        false
    }

    pub fn on_settings_tab(&self) -> bool {
        self.tab == Tab::Settings
    }

    pub fn switch_tab(&mut self) {
        self.execute(Command::SwitchTab(self.tab.next()));
    }

    pub fn execute(&mut self, command: Command) {
        self.run_command(command);
        if self.tab == Tab::Settings {
            self.refresh_settings();
        }
    }

    /// What the Settings page shows, read from the app and, for the integrations, the registry.
    fn settings_state(&self) -> SettingsState {
        // Nothing installed (and no safe running copy): the switches can only be turned off.
        let available = install::integration_exe().is_some();
        let replace_tm = replace_tm_state(available, &ifeo::query_status());
        let start_with_windows = integration_state(available, autostart::is_enabled());
        SettingsState {
            refresh: self.refresh,
            confirm_end_task: !self.actions.skip_confirmation,
            always_on_top: self.always_on_top,
            compact_mode: self.compact_mode,
            minimize_to_tray: self.minimize_to_tray,
            cpu_per_core: self.processes.state.cpu_per_core,
            theme: theme::preference(),
            effective_dark: self.theme.dark,
            replace_tm,
            start_with_windows,
            record_in_background: self.record_in_background,
            check_updates: self.p5.check_updates(),
            vt_key_saved: phase5a::vt_key_path().is_some_and(|path| path.exists()),
            install: install::status(),
            update_busy: self.p5.update_busy(),
            update_installing: self.p5.update_installing(),
            update_available: self.p5.update_known(),
            update_in_place: self.running_installed,
            update_failed: self.p5.update_failed(),
            update_version: self.p5.update_version(),
            feedback: self.p5.settings_feedback(self.language),
        }
    }

    /// Reads the settings again into the Settings page and redraws it.
    pub(crate) fn refresh_settings(&mut self) {
        if let Some(outcome) = crate::integration::self_update::take_ui_outcome() {
            self.p5_finish_update_install(outcome);
        }
        if self.tab != Tab::Settings {
            return;
        }
        let state = self.settings_state();
        self.settings_view.set_state(state);
        if self.settings_view.needs_measure()
            && let Some(graphics) = &mut self.graphics
            && let Err(error) = self.settings_view.measure(graphics, self.language)
        {
            eprintln!("{error}");
        }
        if self.settings_view.animating() {
            self.animate();
        }
        self.request_paint();
        self.sync_uia(false);
    }

    /// UI Automation `SetFocus` on a control of the Settings page or of the install card:
    /// moves the keyboard focus (and its ring) there, as Tab would.
    fn focus_setting(&mut self, id: SettingId) -> bool {
        let moved = if id.is_offer() {
            self.banner_visible() && self.banner.focus_id(id)
        } else {
            self.tab == Tab::Settings && self.settings_view.focus_control(id)
        };
        if moved {
            if id.is_offer() {
                self.settings_view.clear_focus();
            } else {
                self.banner.clear_focus();
            }
            self.keyboard_focus = true;
            window::focus(self.hwnd);
        }
        moved
    }

    /// Whether the keyboard focus is on a control of the install card.
    /// It must be the real focus target: the main window itself (not the search box or another
    /// field) and no palette on top.
    pub fn banner_has_focus(&self) -> bool {
        self.banner_visible()
            && self.banner.has_focus()
            && self.palette.is_none()
            && window::has_focus(self.hwnd)
    }

    /// The focus moved to something that is not the card (the search box, the table, another tab).
    fn drop_banner_focus(&mut self) {
        if self.banner.has_focus() {
            self.banner.clear_focus();
            self.request_paint();
            self.sync_uia(false);
        }
    }

    /// The search box got or lost the keyboard focus.
    pub fn on_search_focus_change(&mut self) {
        if self.search_has_focus() {
            self.drop_banner_focus();
        }
        self.request_paint();
    }

    /// Tab / Shift+Tab with the install card on screen. The card's controls sit between the
    /// search box and the view: search, then the card, then the view. `true` when the key moved
    /// the focus in or out of the card; `false` leaves it to the usual Tab handling.
    pub fn banner_tab_step(&mut self, backward: bool) -> bool {
        if !self.banner_visible() {
            self.banner.clear_focus();
            return false;
        }
        if self.banner.has_focus() && !self.banner_has_focus() {
            // Stale: the focus is elsewhere now.
            self.banner.clear_focus();
        }
        let handled = if self.banner.has_focus() {
            if self.banner.focus_step(backward) {
                true
            } else if backward {
                self.search.focus();
                true
            } else {
                window::focus(self.hwnd);
                true
            }
        } else if self.search_has_focus() && !backward {
            self.banner.focus_edge(false);
            window::focus(self.hwnd);
            true
        } else if !self.search_has_focus() && backward {
            self.banner.focus_edge(true);
            window::focus(self.hwnd);
            true
        } else {
            false
        };
        if handled {
            self.keyboard_focus = true;
            self.request_paint();
            self.sync_uia(false);
        }
        handled
    }

    /// Space or Enter on the focused control of the install card.
    pub fn banner_activate(&mut self) {
        let response = self.banner.activate_focused();
        self.apply_response(response);
        self.request_paint();
        self.sync_uia(false);
    }

    /// Escape on the install card: the focus goes back to the view.
    pub fn banner_leave(&mut self) {
        self.banner.clear_focus();
        window::focus(self.hwnd);
        self.request_paint();
        self.sync_uia(false);
    }

    /// Tab / Shift+Tab on the Settings page.
    pub fn settings_focus_step(&mut self, backward: bool) {
        let response = self.settings_view.focus_step(backward);
        self.apply_response(response);
    }

    fn run_command(&mut self, command: Command) {
        let had_card_focus = self.banner.has_focus();
        self.banner.on_command(&command);
        if had_card_focus && !self.banner.has_focus() {
            self.request_paint();
            self.sync_uia(false);
        }
        match command {
            Command::OpenSettings => {
                if self.compact_mode {
                    self.toggle_compact_mode();
                }
                if self.tab != Tab::Settings {
                    self.settings_view.reopen();
                    self.p5.reset_settings_feedback();
                    self.settings_return = self.tab;
                    self.execute(Command::SwitchTab(Tab::Settings));
                }
            }
            Command::CloseSettings => {
                if self.tab == Tab::Settings {
                    self.execute(Command::SwitchTab(self.settings_return));
                }
            }
            Command::OpenCommandPalette => {
                if self.palette_is_open() {
                    self.dismiss_palette(true);
                } else {
                    self.open_palette(None);
                }
                return;
            }
            Command::FindPortOwner(port) => {
                self.open_palette(Some(&format!("port {port}")));
                return;
            }
            Command::PickWindow => {
                self.start_picker();
                return;
            }
            Command::EndTask if self.tab == Tab::Diagnosis && !self.compact_mode => {
                if let Some(key) = self.diagnosis.selected_process() {
                    self.end_process(key);
                }
                return;
            }
            Command::ShowProcess(key) => {
                self.on_forwarded_select(key);
                return;
            }
            Command::EndProcessTask(key) => {
                self.end_process(key);
                return;
            }
            Command::BrowseFile => {
                self.queue_dialog(PendingDialog::BrowseFile);
                return;
            }
            Command::QueryPort => {
                self.query_port_field();
                return;
            }
            Command::FindHandles => {
                self.find_handles_field();
                return;
            }
            Command::CloseHandle(key, handle) => {
                self.queue_dialog(PendingDialog::CloseHandle(key, handle));
                return;
            }
            Command::StartupToggle => {
                self.startup_toggle();
                return;
            }
            Command::StartupCopyCommand => {
                self.startup_item_action(command);
                return;
            }
            Command::OpenFileLocation | Command::FileProperties if self.tab == Tab::Startup => {
                self.startup_item_action(command);
                return;
            }
            Command::StartupManageInServices => {
                if let Some(name) = self.startup_selected_service() {
                    self.select_service(&name);
                }
                return;
            }
            Command::ToggleStartWithWindows => {
                self.toggle_start_with_windows();
                return;
            }
            command if phase5a::handles(command) => {
                self.p5_execute(command);
                return;
            }
            command if phase4::handles(command) => {
                self.p4_execute(command);
                return;
            }
            Command::CloseWhoResults => {
                // An answer still on its way is dropped.
                self.stop_handle_search();
                self.who_id += 1;
                self.diagnosis.set_who(None);
                self.request_paint();
                self.sync_uia(false);
                return;
            }
            command if command.is_process_action() => {
                if self.tab == Tab::Processes && !self.compact_mode
                    || command == Command::RestartAsAdministrator
                {
                    self.actions.queue(
                        self.hwnd,
                        Invocation {
                            command,
                            selection: Selection::from_view(&self.processes),
                        },
                    );
                }
                return;
            }
            Command::SwitchTab(tab) if self.tab != tab => {
                self.hide_tooltip();
                if self.tab == Tab::Processes
                    && self.processes.mouse(MouseEvent::CaptureLost).changed
                {
                    window::release_capture(self.hwnd);
                }
                if self.tab == Tab::Diagnosis
                    && self.diagnosis.mouse(MouseEvent::CaptureLost).changed
                {
                    window::release_capture(self.hwnd);
                }
                if self.tab == Tab::Services
                    && self.p4.services.mouse(MouseEvent::CaptureLost).changed
                {
                    window::release_capture(self.hwnd);
                }
                // The Settings page has no tab in the capsule, so nothing slides to or from it.
                let slide = self.theme.motion
                    && self.tab != tab
                    && !self.compact_mode
                    && self.tab != Tab::Settings
                    && tab != Tab::Settings;
                if tab == Tab::Settings || self.tab == Tab::Settings {
                    self.motion.lens = None;
                    self.chrome.lens = None;
                }
                if slide {
                    self.motion.from = self
                        .chrome
                        .lens
                        .unwrap_or_else(|| self.chrome.target(self.tab));
                    self.motion.lens = Some(std::time::Instant::now());
                }
                self.tab = tab;
                if slide {
                    self.animate();
                }
                let response = self.processes.mouse(MouseEvent::Leave);
                self.apply_response(response);
                let _ = self.performance.mouse(MouseEvent::Leave);
                let _ = self.diagnosis.mouse(MouseEvent::Leave);
                let _ = self.p4.services.mouse(MouseEvent::Leave);
                if tab == Tab::Diagnosis {
                    self.diagnosis.set_findings(self.diagnostics.findings());
                }
                let show_port = !self.compact_mode && tab == Tab::Diagnosis;
                if !show_port && self.port_edit.has_focus() {
                    window::focus(self.hwnd);
                }
                self.port_edit.set_visible(show_port);
                if !show_port && self.handles.edit.has_focus() {
                    window::focus(self.hwnd);
                }
                self.handles.edit.set_visible(show_port);
                if tab == Tab::Startup {
                    self.apply_startup_filter();
                    self.refresh_startup();
                } else if tab == Tab::Processes {
                    let text = self.search.text();
                    self.processes.set_filter(text);
                }
                self.update_sampling();
                self.p4_tab_changed();
            }
            Command::ToggleRecordInBackground => {
                self.record_in_background = !self.record_in_background;
                self.update_sampling();
            }
            Command::SetMode(mode) if self.processes.state.mode != mode => {
                self.processes.state.mode = mode;
                self.processes.table.reset_scroll();
                self.processes.rebuild();
            }
            Command::SortBy(column) => {
                self.processes.state.sort = self.processes.state.sort.by(column);
                self.processes.rebuild();
            }
            Command::ToggleColumn(column) if column != Column::Name => {
                if let Some(setting) = self
                    .processes
                    .state
                    .columns
                    .iter_mut()
                    .find(|setting| setting.column == column)
                {
                    setting.visible = !setting.visible;
                }
                self.processes.layout(self.view_bounds(), self.geometry.dpi);
                self.update_sampling();
            }
            Command::SetColumnWidth(column, width) => {
                self.processes.set_column_width(column, width);
                self.processes.layout(self.view_bounds(), self.geometry.dpi);
            }
            Command::MoveColumn(column, to) => {
                let columns = &mut self.processes.state.columns;
                if let Some(from) = columns.iter().position(|setting| setting.column == column) {
                    let setting = columns.remove(from);
                    columns.insert(to.min(columns.len()), setting);
                }
                self.processes.layout(self.view_bounds(), self.geometry.dpi);
            }
            Command::SetRefreshInterval(refresh) if self.refresh != refresh => {
                self.refresh = refresh;
                self.performance.set_refresh(refresh);
                self.update_sampling();
            }
            Command::Pause => {
                self.execute(Command::SetRefreshInterval(Refresh::Paused));
                return;
            }
            Command::SampleNow => {
                self.sampler.sample_now();
                if self.startup_tab_visible() {
                    self.refresh_startup();
                }
                self.p4_sample_now();
                return;
            }
            Command::FocusSearch => {
                // On the tabs that filter by the search box, Ctrl+F stays where it is.
                if !matches!(self.tab, Tab::Startup | Tab::Services) {
                    self.execute(Command::SwitchTab(Tab::Processes));
                }
                self.search.focus();
                return;
            }
            Command::FocusTable => {
                window::focus(self.hwnd);
                return;
            }
            Command::ClearSearch => {
                if self.p5_escape() {
                    return;
                }
                self.search.clear();
                self.on_search_change();
                window::focus(self.hwnd);
                return;
            }
            Command::Navigate(key) => {
                let response = self.view_mut().key(key, window::modifiers());
                self.apply_response(response);
                return;
            }
            Command::TogglePerCoreCpu => {
                if self.performance.toggle_per_core() {
                    self.request_paint();
                    self.sync_uia(false);
                }
                return;
            }
            Command::CloseWindow => {
                window::post_close(self.hwnd);
                return;
            }
            Command::NewTask => {
                self.queue_dialog(PendingDialog::NewTask);
                return;
            }
            Command::RestartExplorer => {
                explorer::restart_explorer();
                return;
            }
            Command::ToggleEndTaskConfirmation => {
                self.actions.skip_confirmation = !self.actions.skip_confirmation;
            }
            Command::ToggleAlwaysOnTop => {
                self.always_on_top = !self.always_on_top;
                window::set_topmost(self.hwnd, self.always_on_top || self.compact_mode);
            }
            Command::SetTheme(preference) => {
                theme::set_preference(preference);
                self.on_setting_change();
                self.schedule_save();
                return;
            }
            Command::ToggleCompactMode => {
                self.toggle_compact_mode();
            }
            Command::ToggleMinimizeToTray => {
                self.minimize_to_tray = !self.minimize_to_tray;
                window::set_minimize_to_tray_flag(self.minimize_to_tray);
            }
            Command::ToggleCpuPercentPerCore => {
                self.processes.state.cpu_per_core = !self.processes.state.cpu_per_core;
                self.processes.rebuild();
            }
            Command::FilterSession(session) => {
                self.set_search_text(&crate::view_model::session_token(session));
                return;
            }
            Command::FilterUser(key) => {
                if let Some(user) = self.processes.state.users.get(&key) {
                    let token = crate::view_model::user_token(user);
                    self.set_search_text(&token);
                } else {
                    self.p4_request_user_filter(key);
                }
                return;
            }
            Command::ToggleReplaceTaskManager => {
                self.queue_dialog(PendingDialog::ReplaceTaskManager);
                return;
            }
            Command::Install(choice) => {
                self.queue_dialog(PendingDialog::Install(choice));
                return;
            }
            Command::Uninstall => {
                self.queue_dialog(PendingDialog::Uninstall);
                return;
            }
            Command::RepairIntegration => {
                self.queue_dialog(PendingDialog::RepairIntegration);
                return;
            }
            Command::DismissInstallOffer => {
                self.install_dismissed = Some(self.banner.dismiss());
                self.layout();
            }
            Command::About => {
                self.queue_dialog(PendingDialog::About);
                return;
            }
            _ => return, // Commands implemented by the process actions, palette and integration tasks.
        }
        self.prioritize_visible();
        self.request_paint();
        self.sync_uia(false);
        self.schedule_save();
    }
}

// The Diagnosis tab: process commands and the "Who uses…" queries.
impl App {
    pub fn port_has_focus(&self) -> bool {
        !self.compact_mode && self.tab == Tab::Diagnosis && self.port_edit.has_focus()
    }

    pub fn on_diagnosis_tab(&self) -> bool {
        !self.compact_mode && self.tab == Tab::Diagnosis
    }

    /// The latest snapshot that has processes in it.
    fn process_snapshot(&self) -> Option<&Arc<Snapshot>> {
        self.snapshot
            .as_ref()
            .filter(|snapshot| snapshot.mode == SamplingMode::Full)
            .or_else(|| self.processes.snapshot())
    }

    /// Ends exactly this process, through the usual confirmation.
    fn end_process(&mut self, key: rtm_core::model::ProcessKey) {
        let selection = self
            .process_snapshot()
            .and_then(|snapshot| Selection::from_keys(Arc::clone(snapshot), &[key]));
        if let Some(selection) = selection {
            self.execute_menu(Command::EndTask, Some(selection));
        }
    }

    /// A file (or several) dropped on the window, or chosen with *Browse…*.
    pub fn on_files_dropped(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.compact_mode {
            self.toggle_compact_mode();
        }
        self.execute(Command::SwitchTab(Tab::Diagnosis));
        self.show_path_in_field(&paths);
        self.start_who(WhoQuery::Files(paths));
    }

    fn query_port_field(&mut self) {
        let text = self.port_edit.text();
        let text = text.trim();
        match text.parse::<u16>().ok().filter(|&port| port != 0) {
            Some(port) => self.start_who(WhoQuery::Port(port)),
            None => {
                self.stop_handle_search();
                self.who_id += 1;
                self.diagnosis.set_who(Some(WhoState::Message {
                    target: format!(":{text}"),
                    message: crate::strings::Key::PalettePortPrompt,
                }));
                self.request_paint();
                self.sync_uia(false);
            }
        }
    }

    fn start_who(&mut self, query: WhoQuery) {
        self.stop_handle_search();
        self.who_id += 1;
        self.who_target = query.target();
        self.diagnosis.set_who(Some(WhoState::Searching {
            target: self.who_target.clone(),
        }));
        who::spawn(
            query,
            self.who_id,
            self.hwnd as isize,
            Arc::clone(&self.who_slot),
        );
        self.request_paint();
        self.sync_uia(false);
    }

    /// A "Who uses…" query finished on its thread.
    pub fn on_who_result(&mut self) {
        let taken = self.who_slot.lock().ok().and_then(|mut slot| slot.take());
        let Some((id, raw)) = taken else {
            // No answer yet: the tick of a running handle search.
            self.on_handle_progress();
            return;
        };
        if id != self.who_id {
            return;
        }
        let state = who::state_for(
            self.who_target.clone(),
            raw,
            self.process_snapshot().map(Arc::as_ref),
            self.language,
            &self.numbers,
        );
        self.diagnosis.set_who(Some(state));
        self.request_paint();
        self.sync_uia(false);
    }
}

// UI Automation integration (zero allocations until a UIA client sends WM_GETOBJECT).
impl App {
    pub fn on_get_object(&mut self, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let hwnd = self.hwnd;
        let search_hwnd = self.search.hwnd();
        let tree = self.build_uia_tree();
        self.uia
            .handle_get_object(hwnd, search_hwnd, wparam, lparam, || tree)
    }

    pub fn on_focus_change(&mut self) {
        self.sync_uia(true);
    }

    pub fn process_uia_actions(&mut self) {
        if !self.uia.is_active() {
            return;
        }
        let actions = self.uia.take_actions();
        if actions.is_empty() {
            return;
        }
        let mut changed = false;
        let mut visible_changed = false;
        for action in actions {
            if !matches!(action, UiaAction::FocusSetting(id) if id.is_offer()) {
                // Every other action moves or uses something else: the card gives up the focus.
                self.drop_banner_focus();
            }
            match action {
                UiaAction::SelectTab(tab) => {
                    self.execute(Command::SwitchTab(tab));
                }
                UiaAction::SelectMode(mode) => {
                    self.execute(Command::SetMode(mode));
                }
                UiaAction::SortBy(column) => {
                    self.execute(Command::SortBy(column));
                }
                UiaAction::OpenOverflow => {
                    self.open_overflow();
                }
                UiaAction::OpenSettings => {
                    self.execute(Command::OpenSettings);
                }
                UiaAction::SelectRow(key) => {
                    if let Some(response) = self.processes.table.select_process(key) {
                        window::focus(self.hwnd);
                        self.apply_response(response);
                    }
                }
                UiaAction::AddRowSelection(key) => {
                    if self.processes.table.add_to_selection(key) {
                        changed = true;
                    }
                }
                UiaAction::RemoveRowSelection(key) => {
                    if self.processes.table.remove_from_selection(key) {
                        changed = true;
                    }
                }
                UiaAction::SetExpanded(key, open) => {
                    if self.processes.set_row_expanded(key, open) {
                        changed = true;
                        visible_changed = true;
                    }
                }
                UiaAction::RealizeRow(row_id) => {
                    let scrolled = match row_id {
                        RowId::Process(key) => self.processes.table.ensure_row_visible(key),
                        RowId::Section(section) => {
                            self.processes.table.ensure_section_visible(section)
                        }
                    };
                    if scrolled {
                        changed = true;
                        visible_changed = true;
                    }
                }
                UiaAction::SelectResource(index) => {
                    if self.performance.select_resource_index(index) {
                        window::focus(self.hwnd);
                        changed = true;
                    }
                }
                UiaAction::SetPerCore(per_core) => {
                    if self.performance.set_per_core(per_core) {
                        changed = true;
                    }
                }
                UiaAction::FocusSearch => {
                    self.execute(Command::FocusSearch);
                }
                UiaAction::FocusTable => {
                    window::focus(self.hwnd);
                }
                UiaAction::SelectFinding(index) => {
                    if self.diagnosis.select_finding(index) {
                        window::focus(self.hwnd);
                        changed = true;
                    }
                }
                UiaAction::InvokeFindingButton(index, kind) => {
                    if let Some(command) = self.diagnosis.finding_command(index, kind) {
                        self.execute(command);
                    }
                }
                UiaAction::InvokeResultButton(index, kind) => {
                    if let Some(command) = self.diagnosis.result_button_command(index, kind) {
                        self.execute(command);
                    }
                }
                UiaAction::SelectListRow(row) => {
                    let selected = match self.tab {
                        Tab::Startup => self.startup.view.select_row(row),
                        Tab::Services => self.p4.services.select_row_from_ui(row),
                        _ => false,
                    };
                    if selected {
                        window::focus(self.hwnd);
                        changed = true;
                    }
                }
                UiaAction::InvokeListButton(index) => {
                    if self.tab == Tab::Startup
                        && let Some(Some(command)) =
                            self.startup.view.toolbar_commands().get(index).copied()
                    {
                        self.execute(command);
                    } else if self.tab == Tab::Services
                        && let Some(Some(command)) =
                            self.p4.services.toolbar_commands().get(index).copied()
                    {
                        self.execute(command);
                    }
                }
                UiaAction::CloseSettings => self.execute(Command::CloseSettings),
                UiaAction::SelectSettingsSection(section) => {
                    if self.tab == Tab::Settings {
                        self.settings_view.open_section(section);
                        changed = true;
                    }
                }
                UiaAction::Toggle(id) | UiaAction::InvokeSetting(id) if id.is_offer() => {
                    if self.banner_visible() {
                        let response = self.banner.activate_id(id);
                        self.apply_response(response);
                    }
                }
                UiaAction::Toggle(id) | UiaAction::InvokeSetting(id) => {
                    if self.tab == Tab::Settings
                        && let Some(command) = self.settings_view.command_for(id, None)
                    {
                        self.execute(command);
                    }
                }
                UiaAction::SelectSettingSegment(id, index) => {
                    if self.tab == Tab::Settings
                        && let Some(command) =
                            self.settings_view.command_for(id, Some(usize::from(index)))
                    {
                        self.execute(command);
                    }
                }
                UiaAction::FocusSetting(id) => {
                    if self.focus_setting(id) {
                        changed = true;
                    }
                }
                UiaAction::SelectPaneTab(tab) => self.execute(Command::DetailsSubTab(tab)),
                UiaAction::InvokeBrowse => self.execute(Command::BrowseFile),
                UiaAction::InvokeFindPort => self.execute(Command::QueryPort),
            }
        }
        if visible_changed {
            self.prioritize_visible();
        }
        if changed {
            self.request_paint();
        }
        self.sync_uia(false);
    }

    fn sync_uia(&mut self, force_focus_event: bool) {
        if !self.uia.is_active() {
            return;
        }
        let tree = self.build_uia_tree();
        self.uia.sync(|| tree, force_focus_event);
    }

    fn build_uia_tree(&self) -> UiaTree {
        let context = self.paint_context();
        let startup_text = self.tab_status_text(&context);
        let status = Status {
            tab: self.tab,
            refresh: self.refresh,
            snapshot: self.snapshot.as_deref(),
            matched_processes: (self.tab == Tab::Processes
                && !self.processes.state.filter.trim().is_empty())
            .then(|| self.processes.table.matched_processes()),
            hover_overflow: self.hover_overflow,
            hover_gear: self.hover_gear,
            diagnosis_badge: self.badge,
            startup_text: startup_text.as_deref(),
            note: self
                .p4
                .note()
                .or_else(|| self.etw_note())
                .or_else(|| self.p5.note())
                .or_else(|| self.p5.update_note()),
        };
        let base_status = crate::chrome::status_text(&status, &context);
        let refresh = crate::chrome::refresh_label(self.refresh, &context);
        let status_text = if base_status.is_empty() {
            refresh
        } else {
            format!("{base_status} · {refresh}")
        };

        let mut tree = UiaTree {
            language: self.language,
            dpi: self.geometry.dpi,
            compact_mode: self.compact_mode,
            tab: self.tab,
            tabs: self.chrome.tab_rects(),
            search_rect: self.chrome.search,
            gear_rect: self.chrome.gear,
            overflow_rect: self.chrome.overflow,
            status_rect: self.chrome.status_rect(),
            status_text,
            mode: self.processes.state.mode,
            mode_segments: self.processes.mode_segments(),
            diagnosis_badge: self.badge,
            banner: if self.banner_visible() {
                let has_focus = self.banner_has_focus();
                let mut rows = self.banner.uia(self.language);
                for row in &mut rows {
                    row.focused &= has_focus;
                }
                rows
            } else {
                Vec::new()
            },
            ..UiaTree::default()
        };

        if self.compact_mode {
            let summary = self.compact.uia_summary(&context);
            tree.compact_texts = summary.texts;
            tree.compact_list_rect = summary.list_rect;
            tree.compact_items = summary.items;
            return tree;
        }

        match self.tab {
            Tab::Processes => {
                let table = &self.processes.table;
                let snapshot = self.processes.snapshot().map(|s| s.as_ref());
                let header_rect = table.header_rect();
                let body_rect = table.body_rect();
                tree.table_bounds = table.bounds();
                tree.table_body = body_rect;
                tree.table_header_rect = header_rect;
                tree.focused_row = table.focus_key().map(RowId::Process);

                let system = snapshot.map(|s| &s.system);
                let io_rate = table.machine_io_rate();
                tree.headers = table
                    .column_headers()
                    .map(|(col_index, column, raw_rect)| {
                        let clipped = uia::clip_rect(raw_rect, header_rect);
                        let offscreen = clipped.width() <= 0.0 || clipped.height() <= 0.0;
                        UiaHeaderItem {
                            column,
                            col_index,
                            name: crate::table::header_text(column, system, io_rate, &context)
                                .into_owned(),
                            help: column
                                .help()
                                .map(|key| context.language.get(key).to_owned()),
                            rect: clipped,
                            offscreen,
                        }
                    })
                    .collect();

                let rows = table.rows();
                let selected_keys = table.selected_keys();
                let visible_range = table.visible_rows();

                tree.all_rows = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(row_index, row)| match row.kind {
                        RowKind::Section(section) => {
                            let key = match section {
                                Section::Background => crate::strings::Key::BackgroundProcesses,
                                Section::Windows => crate::strings::Key::WindowsProcesses,
                            };
                            Some(UiaRowSummary {
                                id: RowId::Section(section),
                                row_index,
                                name: self.language.get(key).to_owned(),
                                selected: false,
                                expandable: false,
                                open: false,
                            })
                        }
                        RowKind::Process | RowKind::Group { .. } => {
                            let key = row.key?;
                            let process = snapshot.and_then(|snap| row.stats(snap))?;
                            let name = crate::table::row_name_text(row, process, &self.numbers)
                                .into_owned();
                            Some(UiaRowSummary {
                                id: RowId::Process(key),
                                row_index,
                                name,
                                selected: selected_keys.contains(&key),
                                expandable: row.expandable,
                                open: row.open,
                            })
                        }
                    })
                    .collect();

                tree.visible_rows = visible_range
                    .filter_map(|row_index| {
                        let row = rows.get(row_index)?;
                        let raw_rect = table.row_rect(row_index);
                        let clipped_row = uia::clip_rect(raw_rect, body_rect);
                        match row.kind {
                            RowKind::Section(section) => {
                                let key = match section {
                                    Section::Background => crate::strings::Key::BackgroundProcesses,
                                    Section::Windows => crate::strings::Key::WindowsProcesses,
                                };
                                Some(UiaRow {
                                    id: RowId::Section(section),
                                    row_index,
                                    name: self.language.get(key).to_owned(),
                                    rect: clipped_row,
                                    expandable: false,
                                    open: false,
                                    selected: false,
                                    cells: Vec::new(),
                                })
                            }
                            RowKind::Process | RowKind::Group { .. } => {
                                let key = row.key?;
                                let process = snapshot.and_then(|snap| row.stats(snap))?;
                                let name = crate::table::row_name_text(row, process, &self.numbers)
                                    .into_owned();
                                let cells = tree
                                    .headers
                                    .iter()
                                    .map(|header| {
                                        let cell_raw = table
                                            .cell_rect_for(header.col_index, raw_rect)
                                            .unwrap_or(raw_rect);
                                        let cell_clipped = uia::clip_rect(cell_raw, body_rect);
                                        let text = if header.column == Column::Name {
                                            name.clone()
                                        } else {
                                            crate::table::cell_text(
                                                header.column,
                                                row,
                                                process,
                                                &context,
                                            )
                                            .0
                                            .into_owned()
                                        };
                                        UiaCell {
                                            column: header.column,
                                            text,
                                            rect: cell_clipped,
                                            offscreen: cell_clipped.width() <= 0.0
                                                || cell_clipped.height() <= 0.0,
                                        }
                                    })
                                    .collect();
                                Some(UiaRow {
                                    id: RowId::Process(key),
                                    row_index,
                                    name,
                                    rect: clipped_row,
                                    expandable: row.expandable,
                                    open: row.open,
                                    selected: selected_keys.contains(&key),
                                    cells,
                                })
                            }
                        }
                    })
                    .collect();
                tree.pane = self.processes.pane.uia(&context);
            }
            Tab::Performance => {
                tree.sidebar_rect = self.performance.sidebar_bounds();
                tree.perf_detail_rect = self.performance.detail_bounds();
                let items = self.performance.resource_items(&context);
                tree.selected_resource = items.iter().position(|item| item.2);
                tree.resources = items
                    .into_iter()
                    .map(|(name, rect, selected, offscreen)| UiaResourceItem {
                        name,
                        rect,
                        selected,
                        offscreen,
                    })
                    .collect();
                tree.cpu_toggle = self
                    .performance
                    .cpu_toggle_items(self.language)
                    .map(|[a, b]| {
                        [
                            UiaCpuToggleItem {
                                per_core: a.0,
                                name: a.1,
                                rect: a.2,
                                selected: a.3,
                            },
                            UiaCpuToggleItem {
                                per_core: b.0,
                                name: b.1,
                                rect: b.2,
                                selected: b.3,
                            },
                        ]
                    });
                let (title, figures, helps) = self.performance.detail_figures(&context);
                tree.perf_detail_title = title;
                tree.perf_figures = figures;
                tree.perf_figure_help = helps
                    .into_iter()
                    .map(|key| key.map(|key| context.language.get(key).to_owned()))
                    .collect();
            }
            Tab::Startup => {
                tree.list_title = context.language.get(Key::StartupTabList).to_owned();
                tree.list_rect = self.startup.view.grid_rect();
                tree.list_rows = self.startup.view.uia_rows(&context);
                tree.list_buttons = self.startup.view.uia_buttons(context.language);
            }
            Tab::Services => {
                tree.list_title = context.language.get(Key::SvcList).to_owned();
                tree.list_rect = self.p4.services.grid_rect();
                tree.list_rows = self.p4.services.uia_rows();
                tree.list_buttons = self.p4.services.uia_buttons(context.language);
            }
            Tab::Diagnosis => {
                tree.diag_timeline_rect = self.diagnosis.timeline_rect();
                tree.diag_cursor_text = self.diagnosis.cursor_summary(&context);
                tree.diag_findings_rect = self.diagnosis.findings_rect();
                tree.diag_findings = self.diagnosis.uia_findings(&context);
                tree.diag_details_rect = self.diagnosis.details_rect();
                tree.diag_details_text = self.diagnosis.uia_details_text(&context);
                tree.diag_results = self.diagnosis.uia_results();
                tree.diag_browse_rect = self.diagnosis.browse_rect();
                tree.diag_find_rect = self.diagnosis.find_rect();
            }
            Tab::Settings => tree.settings = self.settings_view.uia(self.language),
        }

        tree
    }
}

fn is_running_installed_copy() -> bool {
    let installed = install::installed_exe();
    std::env::current_exe()
        .is_ok_and(|exe| install::is_running_installed(&exe, installed.as_deref()))
}

/// What the install card offers at startup: compares this exe with the installed copy.
fn install_offer(
    args: &LaunchArgs,
    dismissed: Option<&str>,
    running_installed: bool,
) -> install::Offer {
    install::offer(
        crate::integration::about::APP_VERSION,
        running_installed,
        &install::status(),
        dismissed,
        args.via_ifeo,
        args.tray,
    )
}

/// File named by the developer variable `RTM_FRAME_LOG`; each painted frame appends a line
/// `<tab> <microseconds>`. Read once; absent in normal runs.
fn frame_log_path() -> Option<&'static std::path::Path> {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var_os("RTM_FRAME_LOG").map(Into::into))
        .as_deref()
}

fn log_frame(path: &std::path::Path, tab: Tab, elapsed: std::time::Duration) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{tab:?} {}", elapsed.as_micros());
    }
}
