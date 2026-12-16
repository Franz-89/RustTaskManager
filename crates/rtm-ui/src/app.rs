use crate::{
    chrome::{Chrome, Status},
    commands::{Command, Refresh, Tab},
    format::NumberFormat,
    gfx::{self, Graphics},
    menus::Menu,
    metrics::Point,
    settings::Settings,
    strings::Language,
    table::{Capture, MouseEvent, PaintContext, Response},
    theme::Theme,
    view_model::{Column, ViewState, normalize_width},
    views::{View, performance::PerformanceView, processes::ProcessView},
    window::{self, SearchEdit},
};
use rtm_core::{
    model::{SamplingMode, Snapshot},
    sampler::{Sampler, SamplerConfig},
};
use std::{sync::Arc, time::Duration};
use windows_core::Result;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};

const MINIMIZED_REFRESH: Duration = Duration::from_secs(5);

pub(crate) struct App {
    hwnd: HWND,
    search: SearchEdit,
    graphics: Option<Graphics>,
    sampler: Sampler,
    processes: ProcessView,
    performance: PerformanceView,
    chrome: Chrome,
    language: Language,
    numbers: NumberFormat,
    theme: Theme,
    geometry: window::Geometry,
    tab: Tab,
    refresh: Refresh,
    snapshot: Option<Arc<Snapshot>>,
    dirty: bool,
    presented: bool,
    hover_overflow: bool,
    pending_menu: Option<(Menu, POINT)>,
    settings_dirty: bool,
    placement: Option<crate::settings::Placement>,
}

impl App {
    pub fn new(hwnd: HWND, settings: Settings, language: Language, theme: Theme) -> Result<Self> {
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
        let numbers = NumberFormat::current(language);
        let state = ViewState {
            mode: settings.mode,
            sort: settings.sort,
            columns: settings.columns,
            windows_directory: window::windows_directory(),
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
        let mut app = Self {
            hwnd,
            search,
            graphics,
            sampler,
            processes: ProcessView::new(state),
            performance: PerformanceView::default(),
            chrome: Chrome::default(),
            language,
            numbers,
            theme,
            geometry,
            tab: settings.tab,
            refresh: settings.refresh,
            snapshot: None,
            dirty: true,
            presented: false,
            hover_overflow: false,
            pending_menu: None,
            settings_dirty: false,
            placement: window::placement(hwnd, settings.placement),
        };
        app.measure_controls()?;
        app.layout();
        app.update_sampling();
        Ok(app)
    }

    fn measure_controls(&mut self) -> Result<()> {
        if let Some(graphics) = &mut self.graphics {
            self.chrome.measure(graphics, self.language)?;
            self.processes.measure_controls(graphics, self.language)?;
            self.search
                .update_font(self.geometry.dpi, graphics.variable_font());
        }
        Ok(())
    }

    fn layout(&mut self) {
        let (width, height) = self.geometry.size;
        let dpi = self.geometry.dpi;
        self.chrome
            .layout(dpi.dips(width as i32), dpi.dips(height as i32));
        self.processes.layout(self.chrome.view, dpi);
        self.performance.layout(self.chrome.view, dpi);
        self.search.place(self.chrome.search, dpi);
    }

    fn view_mut(&mut self) -> &mut dyn View {
        match self.tab {
            Tab::Processes => &mut self.processes,
            Tab::Performance => &mut self.performance,
        }
    }

    fn request_paint(&mut self) {
        self.dirty = true;
        if !self.geometry.minimized {
            window::invalidate(self.hwnd);
        }
    }

    pub fn has_frame(&self) -> bool {
        self.presented
    }
    pub fn search_has_focus(&self) -> bool {
        self.search.has_focus()
    }

    fn paint_context(&self) -> PaintContext<'_> {
        PaintContext {
            theme: &self.theme,
            language: self.language,
            numbers: &self.numbers,
            dpi: self.geometry.dpi,
        }
    }

    pub fn paint(&mut self) {
        if !self.dirty || self.geometry.minimized || self.snapshot.is_none() {
            return;
        }
        self.dirty = false;
        let result = self.draw();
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
        };
        let status = Status {
            tab: self.tab,
            refresh: self.refresh,
            snapshot: self.snapshot.as_deref(),
            matched_processes: (self.tab == Tab::Processes
                && !self.processes.state.filter.trim().is_empty())
            .then(|| self.processes.table.matched_processes()),
            hover_overflow: self.hover_overflow,
        };
        let view: &dyn View = match self.tab {
            Tab::Processes => &self.processes,
            Tab::Performance => &self.performance,
        };
        if let Some(graphics) = &mut self.graphics {
            graphics.frame(self.theme.background, |graphics| {
                self.chrome.paint(graphics, &context, &status)?;
                view.paint(graphics, &context)
            })?;
            self.presented = true;
        }
        Ok(())
    }

    pub fn on_geometry(&mut self) {
        let next = window::geometry(self.hwnd);
        let placement = window::placement(self.hwnd, self.placement);
        if self.placement != placement {
            self.placement = placement;
            self.schedule_save();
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
            window::set_theme(theme);
            theme.apply_title_bar(self.hwnd);
            if let Some(graphics) = &mut self.graphics {
                graphics.clear_theme_cache();
            }
            self.search.invalidate();
        }
        self.request_paint();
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
        self.processes.on_snapshot(Arc::clone(&snapshot));
        if gpu != self.processes.gpu_available() {
            self.processes.layout(self.chrome.view, self.geometry.dpi);
            self.update_sampling();
        }
        self.snapshot = Some(snapshot);
        self.prioritize_visible();
        self.request_paint();
    }

    fn update_sampling(&self) {
        let minimized = self.geometry.minimized;
        // Signature checks cost CPU and memory: run them only while the column is on screen.
        self.sampler.set_signatures_enabled(
            !minimized
                && self.tab == Tab::Processes
                && self
                    .processes
                    .state
                    .columns
                    .iter()
                    .any(|column| column.column == Column::Signature && column.visible),
        );
        self.sampler.set_mode(if minimized {
            SamplingMode::SystemOnly
        } else {
            SamplingMode::Full
        });
        self.sampler
            .set_interval(self.refresh.interval().map(|duration| {
                if minimized {
                    duration.max(MINIMIZED_REFRESH)
                } else {
                    duration
                }
            }));
        self.sampler.set_process_gpu(
            !minimized
                && self.tab == Tab::Processes
                && self.processes.gpu_available()
                && self
                    .processes
                    .state
                    .columns
                    .iter()
                    .any(|column| column.column == Column::Gpu && column.visible),
        );
    }

    fn prioritize_visible(&self) {
        let keys = if !self.geometry.minimized && self.tab == Tab::Processes {
            self.processes.visible_process_keys()
        } else {
            Vec::new()
        };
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
            tab: self.tab,
            mode: self.processes.state.mode,
            sort: self.processes.state.sort,
            columns: self.processes.state.columns.clone(),
            refresh: self.refresh,
        };
        if let Err(error) = settings.save() {
            eprintln!("{error}");
        }
    }

    pub fn on_close(&mut self) {
        self.placement = window::placement(self.hwnd, self.placement);
    }

    pub fn on_search_change(&mut self) {
        if self.processes.set_filter(self.search.text()) {
            self.prioritize_visible();
            self.request_paint();
        }
    }

    pub fn start_search_with_char(&mut self, wparam: WPARAM, lparam: LPARAM) {
        if !self.search_has_focus() {
            self.execute(Command::FocusSearch);
            self.search.select_all();
        }
        self.search.forward_char(wparam, lparam);
    }

    pub fn mouse(&mut self, event: MouseEvent) {
        if let MouseEvent::Down(point, _) = event {
            window::focus(self.hwnd);
            if let Some(tab) = self.chrome.tab_at(point) {
                self.execute(Command::SwitchTab(tab));
                return;
            }
            if self.chrome.overflow.contains(point) {
                self.open_overflow();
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
        let response = self.view_mut().mouse(event);
        self.apply_response(response);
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
        if let Some(command) = response.command {
            self.execute(command);
        }
    }

    pub fn open_overflow(&mut self) {
        let point = Point {
            x: self.chrome.overflow.right,
            y: self.chrome.overflow.bottom,
        };
        if let Some(menu) = Menu::overflow(self.refresh, &self.paint_context()) {
            self.queue_menu(
                menu,
                window::client_to_screen(self.hwnd, point, self.geometry.dpi),
            );
        }
    }

    pub fn context_menu(&mut self, screen: POINT) {
        if self.tab != Tab::Processes {
            return;
        }
        if screen.x == -1 && screen.y == -1 {
            return;
        }
        let point = window::screen_to_client(self.hwnd, screen, self.geometry.dpi);
        if self.processes.header_contains(point) {
            if let Some(menu) = Menu::columns(
                &self.processes.state.columns,
                self.processes.gpu_available(),
                &self.paint_context(),
            ) {
                self.queue_menu(menu, screen);
            }
        } else if self.processes.table.context_select(point) {
            window::focus(self.hwnd);
            self.request_paint();
        }
    }

    fn queue_menu(&mut self, menu: Menu, screen: POINT) {
        self.pending_menu = Some((menu, screen));
        window::post_menu(self.hwnd);
    }

    pub fn take_menu(&mut self) -> Option<(Menu, POINT)> {
        self.pending_menu.take()
    }

    pub fn switch_tab(&mut self) {
        let tab = match self.tab {
            Tab::Processes => Tab::Performance,
            Tab::Performance => Tab::Processes,
        };
        self.execute(Command::SwitchTab(tab));
    }

    pub fn execute(&mut self, command: Command) {
        match command {
            Command::SwitchTab(tab) if self.tab != tab => {
                self.tab = tab;
                let response = self.processes.mouse(MouseEvent::Leave);
                self.apply_response(response);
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
                self.processes.layout(self.chrome.view, self.geometry.dpi);
                self.update_sampling();
            }
            Command::SetColumnWidth(column, width) => {
                if let Some(setting) = self
                    .processes
                    .state
                    .columns
                    .iter_mut()
                    .find(|setting| setting.column == column)
                {
                    setting.width = normalize_width(width);
                }
                self.processes.layout(self.chrome.view, self.geometry.dpi);
            }
            Command::MoveColumn(column, to) => {
                let columns = &mut self.processes.state.columns;
                if let Some(from) = columns.iter().position(|setting| setting.column == column) {
                    let setting = columns.remove(from);
                    columns.insert(to.min(columns.len()), setting);
                }
                self.processes.layout(self.chrome.view, self.geometry.dpi);
            }
            Command::SetRefreshInterval(refresh) if self.refresh != refresh => {
                self.refresh = refresh;
                self.update_sampling();
            }
            Command::Pause => {
                self.execute(Command::SetRefreshInterval(Refresh::Paused));
                return;
            }
            Command::SampleNow => {
                self.sampler.sample_now();
                return;
            }
            Command::FocusSearch => {
                self.execute(Command::SwitchTab(Tab::Processes));
                self.search.focus();
                return;
            }
            Command::FocusTable => {
                window::focus(self.hwnd);
                return;
            }
            Command::ClearSearch => {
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
            Command::CloseWindow => {
                window::post_close(self.hwnd);
                return;
            }
            _ => return, // Commands implemented by the process actions, palette and integration tasks.
        }
        self.prioritize_visible();
        self.request_paint();
        self.schedule_save();
    }
}
