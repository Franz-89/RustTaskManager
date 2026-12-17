use super::View;
use crate::{
    commands::{Navigation, Refresh},
    format::{MIB, NumberFormat},
    gfx::{Graphics, TextStyle},
    history::{SharedHistory, SystemHistory, from_centi_percent},
    metrics::{self as m, Dpi, Point, Rect},
    strings::{Key, Language},
    table::{Modifiers, MouseEvent, PaintContext, Response, used_memory},
    theme::{Color, Theme},
    tooltip::{Badges, HelpTarget},
};
use rtm_core::model::{
    DiskStats, GpuStats, MemoryStats, NetworkStats, ProcessKey, Snapshot, SystemStats,
};
use std::{cell::Ref, ops::Range, rc::Rc, sync::Arc, time::Duration};
use windows_core::Result;

const SIDEBAR_WIDTH: f32 = 240.0;
const ITEM_HEIGHT: f32 = 64.0;
const ITEM_PAD_X: f32 = 12.0;
const ITEM_PAD_Y: f32 = 8.0;
const SPARKLINE_WIDTH: f32 = 72.0;
const SPARKLINE_GAP: f32 = 10.0;

/// Cards sit 12 DIP from the window edge, like the chrome capsules; the sidebar item cards are
/// drawn 5 DIP inside their rectangles.
const SIDEBAR_INSET: f32 = 7.0;
/// Detail card padding, and the distance of its content from the window edge (12 + 9).
const DETAIL_PAD: f32 = 9.0;
const DETAIL_PAD_X: f32 = 12.0 + DETAIL_PAD;
const DETAIL_PAD_Y: f32 = 2.0 + DETAIL_PAD;
/// Card gap: sidebar card edge (5 DIP inside the sidebar) to the detail card, 8 DIP.
const DETAIL_GAP: f32 = 12.0;
const HEADER_HEIGHT: f32 = 32.0;
const GRAPH_LABEL_HEIGHT: f32 = 18.0;
const CORE_GAP: f32 = 6.0;
const METRIC_PRIMARY_HEIGHT: f32 = 50.0;
const METRIC_SECONDARY_HEIGHT: f32 = 38.0;
const COMP_BAR_HEIGHT: f32 = 22.0;
const COMP_LEGEND_HEIGHT: f32 = 18.0;

const MAX_WINDOW: usize = 120;
const DEFAULT_WINDOW: usize = 60;
const KIB: f64 = 1024.0;
const GIB: f64 = 1024.0 * MIB;

const WHEEL_DELTA: f32 = 120.0;

/// One selectable resource in the Performance view's left sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Resource {
    #[default]
    Cpu,
    Memory,
    Disk(Arc<str>),
    Network(Arc<str>),
    Gpu(Arc<str>),
}

impl Resource {
    fn color(&self, theme: &Theme) -> Color {
        match self {
            Self::Cpu => theme.graphs[0],
            Self::Memory => theme.graphs[1],
            Self::Disk(_) => theme.graphs[2],
            Self::Network(_) => theme.graphs[3],
            Self::Gpu(_) => theme.graphs[4],
        }
    }
}

pub struct PerformanceView {
    bounds: Rect,
    dpi: Dpi,
    history: SharedHistory,
    latest: Option<Arc<Snapshot>>,
    resources: Vec<Resource>,
    selected: Resource,
    per_core: bool,
    window_samples: usize,
    scroll: f32,
    hovered_item: Option<usize>,
    hovered_toggle: Option<bool>,
    toggle_widths: [f32; 2],
    badges: Badges,
}

impl Default for PerformanceView {
    fn default() -> Self {
        Self {
            bounds: Rect::default(),
            dpi: Dpi::new(m::DEFAULT_DPI),
            history: Rc::default(),
            latest: None,
            resources: vec![Resource::Cpu, Resource::Memory],
            selected: Resource::Cpu,
            per_core: false,
            window_samples: DEFAULT_WINDOW,
            scroll: 0.0,
            hovered_item: None,
            hovered_toggle: None,
            toggle_widths: [72.0, 128.0],
            badges: Badges::default(),
        }
    }
}

impl PerformanceView {
    pub fn measure_controls(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        let pad = 2.0 * m::CELL_PAD + 4.0;
        self.toggle_widths = [
            gfx.measure(language.get(Key::Overall), TextStyle::Body)? + pad,
            gfx.measure(language.get(Key::LogicalProcessors), TextStyle::Body)? + pad,
        ];
        Ok(())
    }

    /// Updates the graph's 60-second sample window for the active refresh rate.
    pub fn set_refresh(&mut self, refresh: Refresh) {
        if let Some(samples) = refresh
            .interval()
            .and_then(|interval| 60_000_usize.checked_div(interval.as_millis() as usize))
        {
            self.window_samples = samples.clamp(12, MAX_WINDOW);
        }
    }

    pub fn is_cpu_selected(&self) -> bool {
        self.selected == Resource::Cpu
    }

    pub fn toggle_per_core(&mut self) -> bool {
        self.per_core = !self.per_core;
        true
    }

    pub fn per_core(&self) -> bool {
        self.per_core
    }

    pub fn selected(&self) -> &Resource {
        &self.selected
    }

    pub fn history(&self) -> Ref<'_, SystemHistory> {
        self.history.borrow()
    }

    /// The history shared with the Diagnosis view.
    pub fn shared_history(&self) -> SharedHistory {
        Rc::clone(&self.history)
    }

    pub(crate) fn sidebar_bounds(&self) -> Rect {
        self.sidebar_rect()
    }

    pub(crate) fn detail_bounds(&self) -> Rect {
        self.detail_rect().expand(DETAIL_PAD)
    }

    pub(crate) fn select_resource_index(&mut self, index: usize) -> bool {
        self.select_index(index)
    }

    pub(crate) fn set_per_core(&mut self, per_core: bool) -> bool {
        if self.selected != Resource::Cpu || self.per_core == per_core {
            return false;
        }
        self.per_core = per_core;
        true
    }

    pub(crate) fn resource_items(
        &self,
        context: &PaintContext<'_>,
    ) -> Vec<(String, Rect, bool, bool)> {
        let sidebar = self.sidebar_rect();
        let system = self.latest.as_ref().map(|s| &s.system);
        self.resources
            .iter()
            .enumerate()
            .map(|(index, resource)| {
                let top = sidebar.top + index as f32 * ITEM_HEIGHT - self.scroll;
                let bottom = top + ITEM_HEIGHT;
                let rect = Rect::new(sidebar.left, top, sidebar.right, bottom);
                let offscreen = bottom <= sidebar.top || top >= sidebar.bottom;
                let selected = resource == &self.selected;
                let name = if let Some(system) = system {
                    let (title, subtitle) = sidebar_labels(resource, system, index, context);
                    if subtitle.is_empty() {
                        title
                    } else {
                        format!("{title}: {subtitle}")
                    }
                } else {
                    match resource {
                        Resource::Cpu => context.language.get(Key::Cpu).to_owned(),
                        Resource::Memory => context.language.get(Key::Memory).to_owned(),
                        Resource::Disk(n) => format!("{} {n}", context.language.get(Key::Disk)),
                        Resource::Network(n) => n.to_string(),
                        Resource::Gpu(n) => format!("{} {n}", context.language.get(Key::Gpu)),
                    }
                };
                (name, rect, selected, offscreen)
            })
            .collect()
    }

    pub(crate) fn cpu_toggle_items(
        &self,
        language: Language,
    ) -> Option<[(bool, &'static str, Rect, bool); 2]> {
        if self.selected != Resource::Cpu || self.latest.is_none() {
            return None;
        }
        let [overall, logical] = self.cpu_toggle_rects();
        Some([
            (false, language.get(Key::Overall), overall, !self.per_core),
            (
                true,
                language.get(Key::LogicalProcessors),
                logical,
                self.per_core,
            ),
        ])
    }

    pub(crate) fn detail_figures(
        &self,
        context: &PaintContext<'_>,
    ) -> (String, Vec<(String, Rect)>, Vec<Option<Key>>) {
        let detail = self.detail_rect();
        let lang = context.language;
        let fmt = context.numbers;
        let Some(snapshot) = &self.latest else {
            return (
                lang.get(Key::Performance).to_owned(),
                Vec::new(),
                Vec::new(),
            );
        };
        let system = &snapshot.system;
        let mut figures = Vec::new();
        let mut helps = Vec::new();
        let push_row = |figures: &mut Vec<(String, Rect)>,
                        helps: &mut Vec<Option<Key>>,
                        area: Rect,
                        items: &[(Key, &str)]| {
            if items.is_empty() || area.width() <= 0.0 {
                return;
            }
            for (&(key, value), (left, right)) in items.iter().zip(metric_cells(area, items.len()))
            {
                figures.push((
                    format!("{}: {value}", lang.get(key)),
                    Rect::new(left, area.top, right, area.bottom),
                ));
                helps.push(label_help(key));
            }
        };

        let title = match &self.selected {
            Resource::Cpu => {
                let metrics_h = METRIC_PRIMARY_HEIGHT + 8.0 + METRIC_SECONDARY_HEIGHT;
                let graph_top = detail.top + HEADER_HEIGHT + 8.0;
                let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
                let metrics_top = graph_bottom + 12.0;
                let cpu = &system.cpu;
                let row0 = Rect::new(
                    detail.left,
                    metrics_top,
                    detail.right,
                    metrics_top + METRIC_PRIMARY_HEIGHT,
                );
                let util_str = fmt.percent(f64::from(cpu.total_percent));
                let kernel_str = fmt.percent(f64::from(cpu.kernel_percent));
                let speed_str = format_mhz(cpu.current_mhz, context);
                let max_str = format_mhz(cpu.max_mhz, context);
                push_row(
                    &mut figures,
                    &mut helps,
                    row0,
                    &[
                        (Key::Utilization, &util_str),
                        (Key::KernelTime, &kernel_str),
                        (Key::Speed, &speed_str),
                        (Key::MaxSpeed, &max_str),
                    ],
                );
                let row1 = Rect::new(
                    detail.left,
                    row0.bottom + 8.0,
                    detail.right,
                    row0.bottom + 8.0 + METRIC_SECONDARY_HEIGHT,
                );
                let procs = fmt.integer(u64::from(system.process_count));
                let threads = fmt.integer(u64::from(system.thread_count));
                let handles = fmt.integer(u64::from(system.handle_count));
                let uptime = format_uptime(system.uptime);
                push_row(
                    &mut figures,
                    &mut helps,
                    row1,
                    &[
                        (Key::Processes, &procs),
                        (Key::Threads, &threads),
                        (Key::Handles, &handles),
                        (Key::Uptime, &uptime),
                    ],
                );
                lang.get(Key::Cpu).to_owned()
            }
            Resource::Memory => {
                let mem = system.memory;
                let total_ram = fmt.memory(mem.physical_total);
                let comp_h = GRAPH_LABEL_HEIGHT + 4.0 + COMP_BAR_HEIGHT + 6.0 + COMP_LEGEND_HEIGHT;
                let metrics_h = METRIC_PRIMARY_HEIGHT + 8.0 + METRIC_SECONDARY_HEIGHT;
                let graph_top = detail.top + HEADER_HEIGHT + 8.0;
                let graph_bottom =
                    (detail.bottom - metrics_h - comp_h - 24.0).max(graph_top + 60.0);
                let comp_top = graph_bottom + 12.0;
                let metrics_top = comp_top + comp_h + 12.0;
                let in_use = fmt.memory(used_memory(system));
                let avail = fmt.memory(mem.physical_available);
                let committed = format_memory_pair(mem.commit_total, mem.commit_limit, context);
                let standby = format_opt_memory(mem.standby, context);
                let row0 = Rect::new(
                    detail.left,
                    metrics_top,
                    detail.right,
                    metrics_top + METRIC_PRIMARY_HEIGHT,
                );
                push_row(
                    &mut figures,
                    &mut helps,
                    row0,
                    &[
                        (Key::InUse, &in_use),
                        (Key::Available, &avail),
                        (Key::Committed, &committed),
                        (Key::Standby, &standby),
                    ],
                );
                let modified = format_opt_memory(mem.modified, context);
                let paged = fmt.memory(mem.paged_pool);
                let nonpaged = fmt.memory(mem.nonpaged_pool);
                let compressed = format_opt_memory(mem.compressed, context);
                let row1 = Rect::new(
                    detail.left,
                    row0.bottom + 8.0,
                    detail.right,
                    row0.bottom + 8.0 + METRIC_SECONDARY_HEIGHT,
                );
                push_row(
                    &mut figures,
                    &mut helps,
                    row1,
                    &[
                        (Key::Modified, &modified),
                        (Key::PagedPool, &paged),
                        (Key::NonPagedPool, &nonpaged),
                        (Key::Compressed, &compressed),
                    ],
                );
                format!("{}: {total_ram}", lang.get(Key::Memory))
            }
            Resource::Disk(name) => {
                if let Some(disk) = system.disks.iter().find(|d| d.name == *name) {
                    let metrics_h = METRIC_PRIMARY_HEIGHT;
                    let graph_top = detail.top + HEADER_HEIGHT + 8.0;
                    let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
                    let metrics_top = graph_bottom + 12.0;
                    let row = Rect::new(
                        detail.left,
                        metrics_top,
                        detail.right,
                        metrics_top + METRIC_PRIMARY_HEIGHT,
                    );
                    let active = fmt.percent(f64::from(disk.active_percent));
                    let read = format_rate_auto(disk.read_bytes_per_sec, context);
                    let write = format_rate_auto(disk.write_bytes_per_sec, context);
                    push_row(
                        &mut figures,
                        &mut helps,
                        row,
                        &[
                            (Key::ActiveTime, &active),
                            (Key::ReadRate, &read),
                            (Key::WriteRate, &write),
                        ],
                    );
                    format!("{} {}", lang.get(Key::Disk), disk.name)
                } else {
                    lang.get(Key::Disk).to_owned()
                }
            }
            Resource::Network(name) => {
                if let Some(iface) = system.network.iter().find(|n| n.name == *name) {
                    let metrics_h = METRIC_PRIMARY_HEIGHT;
                    let graph_top = detail.top + HEADER_HEIGHT + 8.0;
                    let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
                    let metrics_top = graph_bottom + 12.0;
                    let row = Rect::new(
                        detail.left,
                        metrics_top,
                        detail.right,
                        metrics_top + METRIC_PRIMARY_HEIGHT,
                    );
                    let recv_str = format_rate_auto(iface.received_bytes_per_sec, context);
                    let sent_str = format_rate_auto(iface.sent_bytes_per_sec, context);
                    let link = format_link_speed(iface.link_speed_bits_per_sec, context);
                    push_row(
                        &mut figures,
                        &mut helps,
                        row,
                        &[
                            (Key::Received, &recv_str),
                            (Key::Sent, &sent_str),
                            (Key::LinkSpeed, &link),
                        ],
                    );
                    iface.name.to_string()
                } else {
                    name.to_string()
                }
            }
            Resource::Gpu(name) => {
                if let Some((gpu_index, gpu)) = system
                    .gpus
                    .iter()
                    .enumerate()
                    .find(|(_, g)| g.name == *name)
                {
                    let engine_count = gpu.engines.len().min(12);
                    let engine_rows = engine_count.div_ceil(4);
                    let engines_h = if engine_rows > 0 {
                        GRAPH_LABEL_HEIGHT + 4.0 + engine_rows as f32 * 34.0 + 10.0
                    } else {
                        0.0
                    };
                    let metrics_h = METRIC_PRIMARY_HEIGHT + engines_h;
                    let graph_top = detail.top + HEADER_HEIGHT + 8.0;
                    let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
                    let metrics_top = graph_bottom + 12.0;
                    let row = Rect::new(
                        detail.left,
                        metrics_top,
                        detail.right,
                        metrics_top + METRIC_PRIMARY_HEIGHT,
                    );
                    let util = fmt.percent(f64::from(gpu.utilization_percent));
                    let dedicated =
                        format_memory_pair(gpu.dedicated_used, gpu.dedicated_total, context);
                    let shared = format_memory_pair(gpu.shared_used, gpu.shared_total, context);
                    let temp = format_temperature(gpu.temperature_celsius, context);
                    push_row(
                        &mut figures,
                        &mut helps,
                        row,
                        &[
                            (Key::Utilization, &util),
                            (Key::DedicatedMemory, &dedicated),
                            (Key::SharedMemory, &shared),
                            (Key::Temperature, &temp),
                        ],
                    );
                    if engine_count > 0 {
                        let grid_top = row.bottom + 10.0 + GRAPH_LABEL_HEIGHT + 4.0;
                        let cols = 4_usize;
                        let col_gap = 12.0;
                        let col_w = ((detail.width() - col_gap * (cols - 1) as f32) / cols as f32)
                            .max(40.0);
                        for (idx, engine) in gpu.engines.iter().take(engine_count).enumerate() {
                            let c = idx % cols;
                            let r = idx / cols;
                            let x = detail.left + c as f32 * (col_w + col_gap);
                            let y = grid_top + r as f32 * 34.0;
                            let pct_text = fmt.percent(f64::from(engine.utilization_percent));
                            figures.push((
                                format!("{}: {pct_text}", engine.name),
                                Rect::new(x, y, x + col_w, y + 26.0),
                            ));
                            helps.push(None);
                        }
                    }
                    format!("{} {gpu_index}: {}", lang.get(Key::Gpu), gpu.name)
                } else {
                    name.to_string()
                }
            }
        };
        (title, figures, helps)
    }

    fn sidebar_rect(&self) -> Rect {
        let width = (self.bounds.width() * 0.4).min(SIDEBAR_WIDTH);
        Rect::new(
            self.bounds.left + SIDEBAR_INSET,
            self.bounds.top,
            self.bounds.left + SIDEBAR_INSET + width,
            self.bounds.bottom,
        )
    }

    fn detail_rect(&self) -> Rect {
        let sidebar = self.sidebar_rect();
        Rect::new(
            (sidebar.right + DETAIL_GAP).min(self.bounds.right),
            (self.bounds.top + DETAIL_PAD_Y).min(self.bounds.bottom),
            (self.bounds.right - DETAIL_PAD_X).max(sidebar.right),
            (self.bounds.bottom - DETAIL_PAD_Y).max(self.bounds.top),
        )
    }

    fn cpu_toggle_rects(&self) -> [Rect; 2] {
        let detail = self.detail_rect();
        let total_w = self.toggle_widths[0] + self.toggle_widths[1];
        let top = detail.top + (HEADER_HEIGHT - m::MODE_HEIGHT) / 2.0;
        let left = (detail.right - total_w).max(detail.left);
        let mid = left + self.toggle_widths[0];
        [
            Rect::new(left, top, mid, top + m::MODE_HEIGHT),
            Rect::new(mid, top, mid + self.toggle_widths[1], top + m::MODE_HEIGHT),
        ]
    }

    fn max_scroll(&self) -> f32 {
        let content = self.resources.len() as f32 * ITEM_HEIGHT;
        (content - self.bounds.height()).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn selected_index(&self) -> usize {
        self.resources
            .iter()
            .position(|r| r == &self.selected)
            .unwrap_or(0)
    }

    fn ensure_selected_visible(&mut self) {
        let index = self.selected_index();
        let top = index as f32 * ITEM_HEIGHT;
        let bottom = top + ITEM_HEIGHT;
        let height = self.bounds.height();
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + height {
            self.scroll = (bottom - height).max(0.0);
        }
        self.clamp_scroll();
    }

    fn item_at(&self, point: Point) -> Option<usize> {
        let sidebar = self.sidebar_rect();
        if !sidebar.contains(point) {
            return None;
        }
        let y = point.y - sidebar.top + self.scroll;
        if y < 0.0 {
            return None;
        }
        let index = (y / ITEM_HEIGHT) as usize;
        (index < self.resources.len()).then_some(index)
    }

    fn toggle_at(&self, point: Point) -> Option<bool> {
        if self.selected != Resource::Cpu {
            return None;
        }
        let [overall, logical] = self.cpu_toggle_rects();
        if overall.contains(point) {
            Some(false)
        } else if logical.contains(point) {
            Some(true)
        } else {
            None
        }
    }

    fn select_index(&mut self, index: usize) -> bool {
        let Some(resource) = self.resources.get(index) else {
            return false;
        };
        if &self.selected == resource {
            return false;
        }
        self.selected = resource.clone();
        self.ensure_selected_visible();
        true
    }

    fn rebuild_resources(&mut self, system: &SystemStats) {
        self.resources.clear();
        self.resources.push(Resource::Cpu);
        self.resources.push(Resource::Memory);
        for disk in &system.disks {
            self.resources.push(Resource::Disk(Arc::clone(&disk.name)));
        }
        for iface in &system.network {
            self.resources
                .push(Resource::Network(Arc::clone(&iface.name)));
        }
        for gpu in &system.gpus {
            self.resources.push(Resource::Gpu(Arc::clone(&gpu.name)));
        }
        if !self.resources.contains(&self.selected) {
            self.selected = Resource::Cpu;
        }
        self.clamp_scroll();
    }

    fn paint_sidebar(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        system: &SystemStats,
    ) -> Result<()> {
        let sidebar = self.sidebar_rect();
        let theme = context.theme;
        let viewport = gfx.scroll_layer(sidebar, false);
        gfx.clip(viewport, |gfx| {
            for (index, resource) in self.resources.iter().enumerate() {
                let top = sidebar.top + index as f32 * ITEM_HEIGHT - self.scroll;
                let bottom = top + ITEM_HEIGHT;
                if bottom <= viewport.top || top >= viewport.bottom {
                    continue;
                }
                let item = Rect::new(sidebar.left, top, sidebar.right, bottom);
                let is_selected = resource == &self.selected;
                gfx.card(item.inset(5.0, 2.0));
                if is_selected || self.hovered_item == Some(index) {
                    gfx.highlight(item.inset(1.0, 1.0), is_selected, is_selected);
                }
                let spark = Rect::new(
                    item.left + ITEM_PAD_X,
                    item.top + ITEM_PAD_Y,
                    item.left + ITEM_PAD_X + SPARKLINE_WIDTH,
                    item.top + ITEM_PAD_Y + m::SPARKLINE,
                );
                let color = resource.color(theme);
                self.paint_sparkline(gfx, spark, resource, system, color, theme)?;

                let text_left = spark.right + SPARKLINE_GAP;
                let text_right = (item.right - ITEM_PAD_X).max(text_left);
                let (title, subtitle) = sidebar_labels(resource, system, index, context);
                gfx.text(
                    &title,
                    Rect::new(text_left, item.top + 11.0, text_right, item.top + 31.0),
                    TextStyle::Header,
                    theme.text,
                )?;
                gfx.text(
                    &subtitle,
                    Rect::new(text_left, item.top + 31.0, text_right, item.top + 51.0),
                    TextStyle::TabularBody,
                    theme.secondary,
                )?;
            }
            Ok(())
        })?;

        Ok(())
    }

    fn paint_sparkline(
        &self,
        gfx: &mut Graphics,
        rect: Rect,
        resource: &Resource,
        system: &SystemStats,
        color: Color,
        theme: &Theme,
    ) -> Result<()> {
        gfx.round(rect, 6.0, theme.background, 1.0);
        let slots = self.window_samples.clamp(2, MAX_WINDOW);
        let mut values = [0.0_f32; MAX_WINDOW];
        let mut points = [Point::default(); MAX_WINDOW];
        let total = self.history.borrow().total_samples();

        let (range, max_value) = match resource {
            Resource::Cpu => (
                self.history.borrow().cpu_total().fill_window(
                    total,
                    &mut values[..slots],
                    from_centi_percent,
                ),
                100.0_f32,
            ),
            Resource::Memory => {
                let phys = system.memory.physical_total.max(1) as f32;
                let range = self.history.borrow().memory_used().fill_window(
                    total,
                    &mut values[..slots],
                    |bytes| (bytes as f32 / phys * 100.0).clamp(0.0, 100.0),
                );
                (range, 100.0)
            }
            Resource::Disk(name) => {
                let range = self.history.borrow().disk(name).map_or(0..0, |disk| {
                    disk.active_percent
                        .fill_window(total, &mut values[..slots], from_centi_percent)
                });
                (range, 100.0)
            }
            Resource::Network(name) => {
                let range = self.history.borrow().network(name).map_or(0..0, |net| {
                    let mut sent = [0.0_f32; MAX_WINDOW];
                    let r_recv =
                        net.received_bytes_per_sec
                            .fill_window(total, &mut values[..slots], |v| v);
                    let r_sent =
                        net.sent_bytes_per_sec
                            .fill_window(total, &mut sent[..slots], |v| v);
                    for i in r_sent.clone() {
                        values[i] += sent[i];
                    }
                    r_recv.start.min(r_sent.start)..r_recv.end.max(r_sent.end)
                });
                let peak = slice_max(&values[range.clone()]);
                (range, rate_ceiling(peak))
            }
            Resource::Gpu(name) => {
                let range = self.history.borrow().gpu(name).map_or(0..0, |gpu| {
                    gpu.utilization_percent.fill_window(
                        total,
                        &mut values[..slots],
                        from_centi_percent,
                    )
                });
                (range, 100.0)
            }
        };

        let inset = inner_rect(rect, 1.0);
        let count = map_points(inset, &values[..slots], range, max_value, &mut points);
        if count >= 2 {
            let fill_alpha = 0.30;
            gfx.polyline_area(inset, &points[..count], inset.bottom, color, fill_alpha)?;
            gfx.polyline(inset, &points[..count], 1.0, color)?;
        }
        gfx.outline(rect, 6.0, theme.border);
        Ok(())
    }

    fn paint_detail(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        system: &SystemStats,
    ) -> Result<()> {
        let detail = self.detail_rect();
        if detail.width() < 40.0 || detail.height() < 60.0 {
            return Ok(());
        }
        match &self.selected {
            Resource::Cpu => self.paint_cpu(gfx, context, detail, system),
            Resource::Memory => self.paint_memory(gfx, context, detail, system),
            Resource::Disk(name) => {
                if let Some(disk) = system.disks.iter().find(|d| d.name == *name) {
                    self.paint_disk(gfx, context, detail, disk)
                } else {
                    self.paint_cpu(gfx, context, detail, system)
                }
            }
            Resource::Network(name) => {
                if let Some(iface) = system.network.iter().find(|n| n.name == *name) {
                    self.paint_network(gfx, context, detail, iface)
                } else {
                    self.paint_cpu(gfx, context, detail, system)
                }
            }
            Resource::Gpu(name) => {
                if let Some((idx, gpu)) = system
                    .gpus
                    .iter()
                    .enumerate()
                    .find(|(_, g)| g.name == *name)
                {
                    self.paint_gpu(gfx, context, detail, idx, gpu)
                } else {
                    self.paint_cpu(gfx, context, detail, system)
                }
            }
        }
    }

    fn paint_cpu(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        detail: Rect,
        system: &SystemStats,
    ) -> Result<()> {
        let lang = context.language;
        let theme = context.theme;
        let fmt = context.numbers;
        let color = theme.graphs[0];

        // Header: title on left, [Overall | Logical processors] segmented control on right.
        let toggle = self.cpu_toggle_rects();
        let title_right = (toggle[0].left - 8.0).max(detail.left);
        gfx.text(
            lang.get(Key::Cpu),
            Rect::new(
                detail.left,
                detail.top,
                title_right,
                detail.top + HEADER_HEIGHT,
            ),
            TextStyle::Section,
            theme.text,
        )?;
        self.paint_cpu_toggle(gfx, context, toggle)?;

        let metrics_h = METRIC_PRIMARY_HEIGHT + 8.0 + METRIC_SECONDARY_HEIGHT;
        let graph_top = detail.top + HEADER_HEIGHT + 8.0;
        let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
        let graph_section = Rect::new(detail.left, graph_top, detail.right, graph_bottom);

        let y_max_label = fmt.total_percent(100.0);
        let plot = paint_graph_chrome(
            gfx,
            context,
            &self.badges,
            graph_section,
            Key::CpuUtilization,
            &y_max_label,
        )?;

        let slots = self.window_samples.clamp(2, MAX_WINDOW);
        let total = self.history.borrow().total_samples();

        if self.per_core && !self.history.borrow().cpu_cores().is_empty() {
            self.paint_per_core_grid(gfx, context, plot, color, slots, total)?;
        } else {
            let mut values = [0.0_f32; MAX_WINDOW];
            let mut points = [Point::default(); MAX_WINDOW];
            let range = self.history.borrow().cpu_total().fill_window(
                total,
                &mut values[..slots],
                from_centi_percent,
            );
            let mut kernel = [0.0_f32; MAX_WINDOW];
            let k_range = self.history.borrow().cpu_kernel().fill_window(
                total,
                &mut kernel[..slots],
                from_centi_percent,
            );
            paint_single_graph(
                gfx,
                plot,
                &values[..slots],
                range,
                Some((&kernel[..slots], k_range)),
                100.0,
                color,
                theme,
                &mut points,
            )?;
        }

        // Metrics grid: 4 columns × 2 rows.
        let metrics_top = graph_bottom + 12.0;
        let cpu = &system.cpu;
        let row0 = Rect::new(
            detail.left,
            metrics_top,
            detail.right,
            metrics_top + METRIC_PRIMARY_HEIGHT,
        );
        let util_str = fmt.percent(f64::from(cpu.total_percent));
        let kernel_str = fmt.percent(f64::from(cpu.kernel_percent));
        let speed_str = format_mhz(cpu.current_mhz, context);
        let max_str = format_mhz(cpu.max_mhz, context);
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row0,
            &[
                (Key::Utilization, &util_str),
                (Key::KernelTime, &kernel_str),
                (Key::Speed, &speed_str),
                (Key::MaxSpeed, &max_str),
            ],
            true,
        )?;

        let row1 = Rect::new(
            detail.left,
            row0.bottom + 8.0,
            detail.right,
            row0.bottom + 8.0 + METRIC_SECONDARY_HEIGHT,
        );
        let procs = fmt.integer(u64::from(system.process_count));
        let threads = fmt.integer(u64::from(system.thread_count));
        let handles = fmt.integer(u64::from(system.handle_count));
        let uptime = format_uptime(system.uptime);
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row1,
            &[
                (Key::Processes, &procs),
                (Key::Threads, &threads),
                (Key::Handles, &handles),
                (Key::Uptime, &uptime),
            ],
            false,
        )
    }

    fn paint_cpu_toggle(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        rects: [Rect; 2],
    ) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let outer = Rect {
            right: rects[1].right,
            ..rects[0]
        };
        gfx.segmented(outer.expand(m::SEGMENT_PAD));
        for (is_per_core, inner, key) in [
            (false, rects[0], Key::Overall),
            (true, rects[1], Key::LogicalProcessors),
        ] {
            let active = self.per_core == is_per_core;
            gfx.segment(inner, active, self.hovered_toggle == Some(is_per_core));
            gfx.text(
                lang.get(key),
                inner,
                TextStyle::Center,
                if active { theme.text } else { theme.secondary },
            )?;
        }
        Ok(())
    }

    fn paint_per_core_grid(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        plot: Rect,
        color: Color,
        slots: usize,
        total: u64,
    ) -> Result<()> {
        let history = self.history.borrow();
        let cores = history.cpu_cores();
        let count = cores.len();
        if count == 0 || plot.width() < 16.0 || plot.height() < 16.0 {
            return Ok(());
        }
        let (cols, rows) = core_grid(count);
        let cell_w =
            ((plot.width() - CORE_GAP * (cols.saturating_sub(1)) as f32) / cols as f32).max(8.0);
        let cell_h =
            ((plot.height() - CORE_GAP * (rows.saturating_sub(1)) as f32) / rows as f32).max(8.0);

        let theme = context.theme;
        let fill_alpha = 0.30;
        let mut values = [0.0_f32; MAX_WINDOW];
        let mut points = [Point::default(); MAX_WINDOW];
        let mut label_buf = String::with_capacity(8);

        for (index, series) in cores.iter().enumerate() {
            let col = index % cols;
            let row = index / cols;
            let left = plot.left + col as f32 * (cell_w + CORE_GAP);
            let top = plot.top + row as f32 * (cell_h + CORE_GAP);
            let cell = Rect::new(left, top, left + cell_w, top + cell_h);

            gfx.round(cell, 8.0, theme.background, 1.0);
            gfx.horizontal_grid(cell, 2, theme.border, 0.7)?;

            let range = series.fill_window(total, &mut values[..slots], from_centi_percent);
            let inset = inner_rect(cell, 1.0);
            let n = map_points(inset, &values[..slots], range, 100.0, &mut points);
            if n >= 2 {
                gfx.polyline_area(inset, &points[..n], inset.bottom, color, fill_alpha)?;
                gfx.polyline(inset, &points[..n], 1.0, color)?;
            }
            gfx.outline(cell, 8.0, theme.border);

            if cell_w >= 28.0 && cell_h >= 22.0 {
                use std::fmt::Write as _;
                label_buf.clear();
                let _ = write!(label_buf, "{index}");
                gfx.text(
                    &label_buf,
                    Rect::new(
                        cell.left + 4.0,
                        cell.top + 2.0,
                        cell.right - 4.0,
                        cell.top + 18.0,
                    ),
                    TextStyle::TabularBody,
                    theme.secondary,
                )?;
            }
        }
        Ok(())
    }

    fn paint_memory(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        detail: Rect,
        system: &SystemStats,
    ) -> Result<()> {
        let lang = context.language;
        let theme = context.theme;
        let fmt = context.numbers;
        let color = theme.graphs[1];
        let mem = system.memory;

        let total_ram = fmt.memory(mem.physical_total);
        paint_detail_header(gfx, context, detail, lang.get(Key::Memory), &total_ram)?;

        let comp_h = GRAPH_LABEL_HEIGHT + 4.0 + COMP_BAR_HEIGHT + 6.0 + COMP_LEGEND_HEIGHT;
        let metrics_h = METRIC_PRIMARY_HEIGHT + 8.0 + METRIC_SECONDARY_HEIGHT;
        let graph_top = detail.top + HEADER_HEIGHT + 8.0;
        let graph_bottom = (detail.bottom - metrics_h - comp_h - 24.0).max(graph_top + 60.0);
        let graph_section = Rect::new(detail.left, graph_top, detail.right, graph_bottom);

        let plot = paint_graph_chrome(
            gfx,
            context,
            &self.badges,
            graph_section,
            Key::MemoryUsage,
            &total_ram,
        )?;

        let slots = self.window_samples.clamp(2, MAX_WINDOW);
        let total = self.history.borrow().total_samples();
        let phys = mem.physical_total.max(1) as f32;
        let mut values = [0.0_f32; MAX_WINDOW];
        let mut points = [Point::default(); MAX_WINDOW];
        let range =
            self.history
                .borrow()
                .memory_used()
                .fill_window(total, &mut values[..slots], |bytes| {
                    (bytes as f32 / phys * 100.0).clamp(0.0, 100.0)
                });
        paint_single_graph(
            gfx,
            plot,
            &values[..slots],
            range,
            None,
            100.0,
            color,
            theme,
            &mut points,
        )?;

        // Horizontal composition bar (in use / modified / standby / free) + legend.
        let comp_top = graph_bottom + 12.0;
        paint_memory_composition(
            gfx,
            context,
            detail.left,
            detail.right,
            comp_top,
            mem,
            color,
        )?;

        // Metrics grid: 4 columns × 2 rows.
        let metrics_top = comp_top + comp_h + 12.0;
        let in_use = fmt.memory(used_memory(system));
        let avail = fmt.memory(mem.physical_available);
        let committed = format_memory_pair(mem.commit_total, mem.commit_limit, context);
        let standby = format_opt_memory(mem.standby, context);
        let row0 = Rect::new(
            detail.left,
            metrics_top,
            detail.right,
            metrics_top + METRIC_PRIMARY_HEIGHT,
        );
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row0,
            &[
                (Key::InUse, &in_use),
                (Key::Available, &avail),
                (Key::Committed, &committed),
                (Key::Standby, &standby),
            ],
            true,
        )?;

        let modified = format_opt_memory(mem.modified, context);
        let paged = fmt.memory(mem.paged_pool);
        let nonpaged = fmt.memory(mem.nonpaged_pool);
        let compressed = format_opt_memory(mem.compressed, context);
        let pagefile = format_memory_pair(mem.pagefile_used, mem.pagefile_total, context);
        let row1 = Rect::new(
            detail.left,
            row0.bottom + 8.0,
            detail.right,
            row0.bottom + 8.0 + METRIC_SECONDARY_HEIGHT,
        );
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row1,
            &[
                (Key::PagingFile, &pagefile),
                (Key::Modified, &modified),
                (Key::PagedPool, &paged),
                (Key::NonPagedPool, &nonpaged),
                (Key::Compressed, &compressed),
            ],
            false,
        )
    }

    fn paint_disk(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        detail: Rect,
        disk: &DiskStats,
    ) -> Result<()> {
        let lang = context.language;
        let theme = context.theme;
        let fmt = context.numbers;
        let color = theme.graphs[2];

        let title = format!("{} {}", lang.get(Key::Disk), disk.name);
        let header_right = fmt.total_percent(f64::from(disk.active_percent));
        paint_detail_header(gfx, context, detail, &title, &header_right)?;

        let metrics_h = METRIC_PRIMARY_HEIGHT;
        let graph_top = detail.top + HEADER_HEIGHT + 8.0;
        let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
        let avail_h = graph_bottom - graph_top;

        let slots = self.window_samples.clamp(2, MAX_WINDOW);
        let total = self.history.borrow().total_samples();
        let mut values = [0.0_f32; MAX_WINDOW];
        let mut secondary = [0.0_f32; MAX_WINDOW];
        let mut points = [Point::default(); MAX_WINDOW];

        let max_pct = fmt.total_percent(100.0);
        if avail_h >= 210.0 {
            let active_h = (avail_h - 10.0) * 0.56;
            let active_section =
                Rect::new(detail.left, graph_top, detail.right, graph_top + active_h);
            let plot1 = paint_graph_chrome(
                gfx,
                context,
                &self.badges,
                active_section,
                Key::ActiveTime,
                &max_pct,
            )?;
            let range = self.history.borrow().disk(&disk.name).map_or(0..0, |d| {
                d.active_percent
                    .fill_window(total, &mut values[..slots], from_centi_percent)
            });
            paint_single_graph(
                gfx,
                plot1,
                &values[..slots],
                range,
                None,
                100.0,
                color,
                theme,
                &mut points,
            )?;

            let rate_section = Rect::new(
                detail.left,
                active_section.bottom + 10.0,
                detail.right,
                graph_bottom,
            );
            let (r_range, w_range) =
                self.history
                    .borrow()
                    .disk(&disk.name)
                    .map_or((0..0, 0..0), |d| {
                        let r =
                            d.read_bytes_per_sec
                                .fill_window(total, &mut values[..slots], |v| v);
                        let w = d.write_bytes_per_sec.fill_window(
                            total,
                            &mut secondary[..slots],
                            |v| v,
                        );
                        (r, w)
                    });
            let peak =
                slice_max(&values[r_range.clone()]).max(slice_max(&secondary[w_range.clone()]));
            let ceiling = rate_ceiling(peak);
            let ceiling_label = format_rate_scale(ceiling, context);
            let plot2 = paint_graph_chrome(
                gfx,
                context,
                &self.badges,
                rate_section,
                Key::TransferRate,
                &ceiling_label,
            )?;
            paint_single_graph(
                gfx,
                plot2,
                &values[..slots],
                r_range,
                Some((&secondary[..slots], w_range)),
                ceiling,
                color,
                theme,
                &mut points,
            )?;
        } else {
            let section = Rect::new(detail.left, graph_top, detail.right, graph_bottom);
            let plot = paint_graph_chrome(
                gfx,
                context,
                &self.badges,
                section,
                Key::ActiveTime,
                &max_pct,
            )?;
            let range = self.history.borrow().disk(&disk.name).map_or(0..0, |d| {
                d.active_percent
                    .fill_window(total, &mut values[..slots], from_centi_percent)
            });
            paint_single_graph(
                gfx,
                plot,
                &values[..slots],
                range,
                None,
                100.0,
                color,
                theme,
                &mut points,
            )?;
        }

        let metrics_top = graph_bottom + 12.0;
        let row = Rect::new(
            detail.left,
            metrics_top,
            detail.right,
            metrics_top + METRIC_PRIMARY_HEIGHT,
        );
        let active = fmt.percent(f64::from(disk.active_percent));
        let read = format_rate_auto(disk.read_bytes_per_sec, context);
        let write = format_rate_auto(disk.write_bytes_per_sec, context);
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row,
            &[
                (Key::ActiveTime, &active),
                (Key::ReadRate, &read),
                (Key::WriteRate, &write),
            ],
            true,
        )
    }

    fn paint_network(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        detail: Rect,
        iface: &NetworkStats,
    ) -> Result<()> {
        let theme = context.theme;
        let color = theme.graphs[3];

        let link = format_link_speed(iface.link_speed_bits_per_sec, context);
        paint_detail_header(gfx, context, detail, &iface.name, &link)?;

        let metrics_h = METRIC_PRIMARY_HEIGHT;
        let graph_top = detail.top + HEADER_HEIGHT + 8.0;
        let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
        let section = Rect::new(detail.left, graph_top, detail.right, graph_bottom);

        let slots = self.window_samples.clamp(2, MAX_WINDOW);
        let total = self.history.borrow().total_samples();
        let mut recv = [0.0_f32; MAX_WINDOW];
        let mut sent = [0.0_f32; MAX_WINDOW];
        let mut points = [Point::default(); MAX_WINDOW];

        let (r_range, s_range) =
            self.history
                .borrow()
                .network(&iface.name)
                .map_or((0..0, 0..0), |n| {
                    let r = n
                        .received_bytes_per_sec
                        .fill_window(total, &mut recv[..slots], |v| v);
                    let s = n
                        .sent_bytes_per_sec
                        .fill_window(total, &mut sent[..slots], |v| v);
                    (r, s)
                });
        let peak = slice_max(&recv[r_range.clone()]).max(slice_max(&sent[s_range.clone()]));
        let ceiling = rate_ceiling(peak);
        let ceiling_label = format_rate_scale(ceiling, context);

        let plot = paint_graph_chrome(
            gfx,
            context,
            &self.badges,
            section,
            Key::Throughput,
            &ceiling_label,
        )?;
        paint_single_graph(
            gfx,
            plot,
            &recv[..slots],
            r_range,
            Some((&sent[..slots], s_range)),
            ceiling,
            color,
            theme,
            &mut points,
        )?;

        let metrics_top = graph_bottom + 12.0;
        let row = Rect::new(
            detail.left,
            metrics_top,
            detail.right,
            metrics_top + METRIC_PRIMARY_HEIGHT,
        );
        let recv_str = format_rate_auto(iface.received_bytes_per_sec, context);
        let sent_str = format_rate_auto(iface.sent_bytes_per_sec, context);
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row,
            &[
                (Key::Received, &recv_str),
                (Key::Sent, &sent_str),
                (Key::LinkSpeed, &link),
            ],
            true,
        )
    }

    fn paint_gpu(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        detail: Rect,
        gpu_index: usize,
        gpu: &GpuStats,
    ) -> Result<()> {
        let lang = context.language;
        let theme = context.theme;
        let fmt = context.numbers;
        let color = theme.graphs[4];

        let title = format!("{} {gpu_index}", lang.get(Key::Gpu));
        paint_detail_header(gfx, context, detail, &title, &gpu.name)?;

        let engine_count = gpu.engines.len().min(12);
        let engine_rows = engine_count.div_ceil(4);
        let engines_h = if engine_rows > 0 {
            GRAPH_LABEL_HEIGHT + 4.0 + engine_rows as f32 * 34.0 + 10.0
        } else {
            0.0
        };
        let metrics_h = METRIC_PRIMARY_HEIGHT + engines_h;
        let graph_top = detail.top + HEADER_HEIGHT + 8.0;
        let graph_bottom = (detail.bottom - metrics_h - 12.0).max(graph_top + 60.0);
        let section = Rect::new(detail.left, graph_top, detail.right, graph_bottom);

        let max_pct = fmt.total_percent(100.0);
        let plot = paint_graph_chrome(
            gfx,
            context,
            &self.badges,
            section,
            Key::Utilization,
            &max_pct,
        )?;

        let slots = self.window_samples.clamp(2, MAX_WINDOW);
        let total = self.history.borrow().total_samples();
        let mut values = [0.0_f32; MAX_WINDOW];
        let mut points = [Point::default(); MAX_WINDOW];
        let range = self.history.borrow().gpu(&gpu.name).map_or(0..0, |g| {
            g.utilization_percent
                .fill_window(total, &mut values[..slots], from_centi_percent)
        });
        paint_single_graph(
            gfx,
            plot,
            &values[..slots],
            range,
            None,
            100.0,
            color,
            theme,
            &mut points,
        )?;

        let metrics_top = graph_bottom + 12.0;
        let row = Rect::new(
            detail.left,
            metrics_top,
            detail.right,
            metrics_top + METRIC_PRIMARY_HEIGHT,
        );
        let util = fmt.percent(f64::from(gpu.utilization_percent));
        let dedicated = format_memory_pair(gpu.dedicated_used, gpu.dedicated_total, context);
        let shared = format_memory_pair(gpu.shared_used, gpu.shared_total, context);
        let temp = format_temperature(gpu.temperature_celsius, context);
        paint_metric_row(
            gfx,
            context,
            &self.badges,
            row,
            &[
                (Key::Utilization, &util),
                (Key::DedicatedMemory, &dedicated),
                (Key::SharedMemory, &shared),
                (Key::Temperature, &temp),
            ],
            true,
        )?;

        if engine_count > 0 {
            let label_top = row.bottom + 10.0;
            let engines_label = Rect::new(
                detail.left,
                label_top,
                detail.right,
                label_top + GRAPH_LABEL_HEIGHT,
            );
            gfx.text(
                lang.get(Key::Engines),
                engines_label,
                TextStyle::Body,
                theme.secondary,
            )?;
            self.badges.paint(
                gfx,
                context,
                engines_label,
                lang.get(Key::Engines),
                TextStyle::Body,
                (Key::Engines, Key::HelpEngines),
            )?;
            let grid_top = label_top + GRAPH_LABEL_HEIGHT + 4.0;
            let cols = 4_usize;
            let col_gap = 12.0;
            let col_w = ((detail.width() - col_gap * (cols - 1) as f32) / cols as f32).max(40.0);
            for (idx, engine) in gpu.engines.iter().take(engine_count).enumerate() {
                let c = idx % cols;
                let r = idx / cols;
                let x = detail.left + c as f32 * (col_w + col_gap);
                let y = grid_top + r as f32 * 34.0;
                let pct_text = fmt.percent(f64::from(engine.utilization_percent));
                let pct_w = 48.0_f32.min(col_w * 0.4);
                gfx.text(
                    &engine.name,
                    Rect::new(x, y, (x + col_w - pct_w).max(x), y + 18.0),
                    TextStyle::Body,
                    theme.text,
                )?;
                gfx.text(
                    &pct_text,
                    Rect::new((x + col_w - pct_w).max(x), y, x + col_w, y + 18.0),
                    TextStyle::Numeric,
                    theme.secondary,
                )?;
                let bar = Rect::new(x, y + 22.0, x + col_w, y + 26.0);
                gfx.fill(bar, theme.surface)?;
                let frac = (engine.utilization_percent / 100.0).clamp(0.0, 1.0);
                if frac > 0.0 {
                    gfx.fill(
                        Rect::new(bar.left, bar.top, bar.left + bar.width() * frac, bar.bottom),
                        color,
                    )?;
                }
            }
        }
        Ok(())
    }
}

impl View for PerformanceView {
    fn layout(&mut self, bounds: Rect, dpi: Dpi) {
        self.bounds = bounds;
        self.dpi = dpi;
        self.clamp_scroll();
    }

    fn help_at(&self, point: Point) -> Option<HelpTarget> {
        if let Some(target) = self.badges.target_at(point) {
            return Some(target);
        }
        // The toggle is a button, so it explains itself on hover instead of wearing a badge.
        if self.toggle_at(point)? {
            let anchor = self.cpu_toggle_rects()[1];
            return Some(HelpTarget {
                title: Key::LogicalProcessors,
                body: Key::HelpLogicalProcessors,
                anchor,
            });
        }
        None
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        self.badges.begin();
        let Some(snapshot) = &self.latest else {
            return gfx.text(
                context.language.get(Key::Performance),
                self.bounds,
                TextStyle::Center,
                context.theme.secondary,
            );
        };
        let system = &snapshot.system;
        self.paint_sidebar(gfx, context, system)?;
        gfx.card(self.detail_bounds());
        self.paint_detail(gfx, context, system)
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        match event {
            MouseEvent::Move(point) => {
                let hovered_item = self.item_at(point);
                let hovered_toggle = self.toggle_at(point);
                let badge = self.badges.track(Some(point));
                if hovered_item != self.hovered_item || hovered_toggle != self.hovered_toggle {
                    self.hovered_item = hovered_item;
                    self.hovered_toggle = hovered_toggle;
                    return Response::changed();
                }
                if badge {
                    return Response::changed();
                }
            }
            MouseEvent::Leave => {
                let badge = self.badges.track(None);
                if badge || self.hovered_item.is_some() || self.hovered_toggle.is_some() {
                    self.hovered_item = None;
                    self.hovered_toggle = None;
                    return Response::changed();
                }
            }
            MouseEvent::Down(point, _) => {
                if let Some(index) = self.item_at(point) {
                    if self.select_index(index) {
                        return Response::changed();
                    }
                    return Response::default();
                }
                if let Some(per_core) = self.toggle_at(point)
                    && self.per_core != per_core
                {
                    self.per_core = per_core;
                    return Response::changed();
                }
            }
            MouseEvent::Wheel {
                delta,
                horizontal: false,
                ..
            } => {
                let max = self.max_scroll();
                if max > 0.0 {
                    let step = -(f32::from(delta) / WHEEL_DELTA) * ITEM_HEIGHT;
                    let next = (self.scroll + step).clamp(0.0, max);
                    if (next - self.scroll).abs() > 0.1 {
                        self.scroll = next;
                        return Response::changed();
                    }
                }
            }
            _ => {}
        }
        Response::default()
    }

    fn key(&mut self, key: Navigation, _modifiers: Modifiers) -> Response {
        if self.resources.is_empty() {
            return Response::default();
        }
        let current = self.selected_index();
        let last = self.resources.len() - 1;
        let page = ((self.bounds.height() / ITEM_HEIGHT).floor() as usize).max(1);
        let next = match key {
            Navigation::Up => current.saturating_sub(1),
            Navigation::Down => (current + 1).min(last),
            Navigation::Home => 0,
            Navigation::End => last,
            Navigation::PageUp => current.saturating_sub(page),
            Navigation::PageDown => (current + page).min(last),
            Navigation::Toggle if self.selected == Resource::Cpu => {
                self.per_core = !self.per_core;
                return Response::changed();
            }
            _ => return Response::default(),
        };
        if self.select_index(next) {
            Response::changed()
        } else {
            Response::default()
        }
    }

    fn on_snapshot(&mut self, snapshot: Arc<Snapshot>) {
        self.history.borrow_mut().push(&snapshot);
        self.rebuild_resources(&snapshot.system);
        self.latest = Some(snapshot);
    }

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
    }
}

fn paint_detail_header(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    detail: Rect,
    title: &str,
    right_label: &str,
) -> Result<()> {
    let theme = context.theme;
    let right_w = (detail.width() * 0.45).max(80.0);
    let split = (detail.right - right_w).max(detail.left);
    gfx.text(
        title,
        Rect::new(detail.left, detail.top, split, detail.top + HEADER_HEIGHT),
        TextStyle::Section,
        theme.text,
    )?;
    if !right_label.is_empty() {
        gfx.text(
            right_label,
            Rect::new(
                split + 8.0,
                detail.top,
                detail.right,
                detail.top + HEADER_HEIGHT,
            ),
            TextStyle::NumericHeader,
            theme.secondary,
        )?;
    }
    Ok(())
}

/// Paints the top subtitle / y-axis max label and bottom `"60 s"` / `"0"` time labels,
/// returning the inner graph plot rectangle.
fn paint_graph_chrome(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    badges: &Badges,
    section: Rect,
    left_key: Key,
    max_label: &str,
) -> Result<Rect> {
    let theme = context.theme;
    let mid = section.left + section.width() * 0.6;
    let left_label = context.language.get(left_key);
    let label_rect = Rect::new(
        section.left,
        section.top,
        mid,
        section.top + GRAPH_LABEL_HEIGHT,
    );
    gfx.text(left_label, label_rect, TextStyle::Body, theme.secondary)?;
    if let Some(body) = label_help(left_key) {
        badges.paint(
            gfx,
            context,
            label_rect,
            left_label,
            TextStyle::Body,
            (left_key, body),
        )?;
    }
    gfx.text(
        max_label,
        Rect::new(
            mid,
            section.top,
            section.right,
            section.top + GRAPH_LABEL_HEIGHT,
        ),
        TextStyle::Numeric,
        theme.secondary,
    )?;

    let plot = Rect::new(
        section.left,
        section.top + GRAPH_LABEL_HEIGHT + 2.0,
        section.right,
        (section.bottom - GRAPH_LABEL_HEIGHT - 2.0).max(section.top + GRAPH_LABEL_HEIGHT + 16.0),
    );

    let time_top = plot.bottom + 2.0;
    let time_bottom = (time_top + GRAPH_LABEL_HEIGHT).min(section.bottom + 2.0);
    let sixty = format!("60 {}", context.language.get(Key::Seconds));
    gfx.text(
        &sixty,
        Rect::new(section.left, time_top, mid, time_bottom),
        TextStyle::TabularBody,
        theme.secondary,
    )?;
    gfx.text(
        "0",
        Rect::new(mid, time_top, section.right, time_bottom),
        TextStyle::Numeric,
        theme.secondary,
    )?;
    Ok(plot)
}

#[allow(clippy::too_many_arguments)]
fn paint_single_graph(
    gfx: &mut Graphics,
    plot: Rect,
    primary: &[f32],
    primary_range: Range<usize>,
    secondary: Option<(&[f32], Range<usize>)>,
    max_value: f32,
    color: Color,
    theme: &Theme,
    points: &mut [Point],
) -> Result<()> {
    gfx.round(plot, 12.0, theme.background, 1.0);
    gfx.horizontal_grid(plot, 4, theme.border, 0.75)?;
    let inset = inner_rect(plot, 1.0);
    let fill_alpha = 0.30;

    let n = map_points(inset, primary, primary_range, max_value, points);
    if n >= 2 {
        gfx.polyline_area(inset, &points[..n], inset.bottom, color, fill_alpha)?;
        gfx.polyline(inset, &points[..n], 1.5, color)?;
    }

    if let Some((sec_values, sec_range)) = secondary {
        let sn = map_points(inset, sec_values, sec_range, max_value, points);
        if sn >= 2 {
            let sec_color = color.mix(theme.text, 0.25);
            gfx.polyline_dashed(inset, &points[..sn], 1.25, sec_color, 4.0, 3.0)?;
        }
    }

    gfx.outline(plot, 12.0, theme.border);
    Ok(())
}

/// The cell of each of `count` equal columns in a metric row.
fn metric_cells(area: Rect, count: usize) -> impl Iterator<Item = (f32, f32)> {
    let gap = 12.0;
    let col_w =
        ((area.width() - gap * count.saturating_sub(1) as f32) / count.max(1) as f32).max(20.0);
    (0..count).map(move |index| {
        let left = area.left + index as f32 * (col_w + gap);
        (left, (left + col_w).min(area.right))
    })
}

const METRIC_LABEL_HEIGHT: f32 = 16.0;

/// Registers the info badge of every label of a metric row that has an explanation.
/// `labels` pairs each label with its measured text width; the result follows its order.
fn register_metric_labels(
    badges: &Badges,
    area: Rect,
    labels: &[(Key, f32)],
    dpi: Dpi,
) -> Vec<Option<Rect>> {
    metric_cells(area, labels.len())
        .zip(labels)
        .map(|((left, right), &(key, width))| {
            let body = label_help(key)?;
            let cell = Rect::new(left, area.top, right, area.top + METRIC_LABEL_HEIGHT);
            badges.add(cell, width, dpi, key, body)
        })
        .collect()
}

/// The explanation of a performance label, when it has one.
fn label_help(key: Key) -> Option<Key> {
    Some(match key {
        Key::Speed => Key::HelpSpeed,
        Key::MaxSpeed => Key::HelpMaxSpeed,
        Key::KernelTime => Key::HelpKernelTime,
        Key::PagingFile => Key::HelpPagingFile,
        Key::Committed => Key::HelpCommitted,
        Key::Standby => Key::HelpStandby,
        Key::Modified => Key::HelpModified,
        Key::PagedPool => Key::HelpPagedPool,
        Key::NonPagedPool => Key::HelpNonPagedPool,
        Key::Compressed => Key::HelpCompressed,
        Key::ActiveTime => Key::HelpActiveTime,
        Key::LinkSpeed => Key::HelpLinkSpeed,
        Key::Throughput => Key::HelpThroughput,
        Key::DedicatedMemory => Key::HelpDedicatedMemory,
        Key::SharedMemory => Key::HelpSharedMemory,
        Key::Engines => Key::HelpEngines,
        Key::Threads => Key::HelpThreads,
        Key::Handles => Key::HelpHandles,
        _ => return None,
    })
}

fn paint_metric_row(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    badges: &Badges,
    area: Rect,
    items: &[(Key, &str)],
    large: bool,
) -> Result<()> {
    if items.is_empty() || area.width() <= 0.0 {
        return Ok(());
    }
    let theme = context.theme;
    let value_style = if large {
        TextStyle::Large
    } else {
        TextStyle::Header
    };
    let mut widths = Vec::with_capacity(items.len());
    for &(key, _) in items {
        let width = if label_help(key).is_some() {
            gfx.measure(context.language.get(key), TextStyle::Body)?
        } else {
            0.0
        };
        widths.push((key, width));
    }
    let marks = register_metric_labels(badges, area, &widths, context.dpi);
    for ((&(key, value), (left, right)), mark) in
        items.iter().zip(metric_cells(area, items.len())).zip(marks)
    {
        gfx.text(
            context.language.get(key),
            Rect::new(left, area.top, right, area.top + METRIC_LABEL_HEIGHT),
            TextStyle::Body,
            theme.secondary,
        )?;
        if let Some(badge) = mark {
            gfx.info_badge(badge, badges.is_hovered(badge))?;
        }
        gfx.text(
            value,
            Rect::new(left, area.top + METRIC_LABEL_HEIGHT, right, area.bottom),
            value_style,
            theme.text,
        )?;
    }
    Ok(())
}

/// Segments of physical RAM summing to `physical_total` (or all zero if total is 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemoryComposition {
    in_use: u64,
    modified: u64,
    standby: u64,
    free: u64,
}

fn memory_composition(mem: MemoryStats) -> MemoryComposition {
    let total = mem.physical_total;
    if total == 0 {
        return MemoryComposition {
            in_use: 0,
            modified: 0,
            standby: 0,
            free: 0,
        };
    }
    let available = mem.physical_available.min(total);
    let used = total.saturating_sub(available);
    let modified = mem.modified.unwrap_or(0).min(used);
    let in_use = used.saturating_sub(modified);
    let standby = mem.standby.unwrap_or(0).min(available);
    let free = available.saturating_sub(standby);
    MemoryComposition {
        in_use,
        modified,
        standby,
        free,
    }
}

fn paint_memory_composition(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    left: f32,
    right: f32,
    top: f32,
    mem: MemoryStats,
    color: Color,
) -> Result<()> {
    let lang = context.language;
    let theme = context.theme;
    gfx.text(
        lang.get(Key::MemoryComposition),
        Rect::new(left, top, right, top + GRAPH_LABEL_HEIGHT),
        TextStyle::Body,
        theme.secondary,
    )?;

    let bar = Rect::new(
        left,
        top + GRAPH_LABEL_HEIGHT + 4.0,
        right,
        top + GRAPH_LABEL_HEIGHT + 4.0 + COMP_BAR_HEIGHT,
    );
    gfx.fill(bar, theme.surface)?;

    let comp = memory_composition(mem);
    let total = mem.physical_total.max(1) as f32;
    let c_in_use = color;
    let c_modified = color.mix(theme.heat, 0.55);
    let c_standby = theme
        .background
        .mix(color, if theme.dark { 0.40 } else { 0.32 });
    let c_free = theme.surface;

    let inner = inner_rect(bar, 1.0);
    let segments = [
        (comp.in_use, c_in_use, lang.get(Key::InUse)),
        (comp.modified, c_modified, lang.get(Key::Modified)),
        (comp.standby, c_standby, lang.get(Key::Standby)),
        (comp.free, c_free, lang.get(Key::Free)),
    ];
    let mut x = inner.left;
    for &(bytes, seg_color, _) in &segments {
        if bytes == 0 {
            continue;
        }
        let w = inner.width() * (bytes as f32 / total);
        let next_x = (x + w).min(inner.right);
        if next_x > x {
            gfx.fill(Rect::new(x, inner.top, next_x, inner.bottom), seg_color)?;
        }
        x = next_x;
    }
    gfx.stroke_rect(bar, theme.border)?;

    // Legend row beneath the bar.
    let legend_top = bar.bottom + 6.0;
    let legend_bottom = legend_top + COMP_LEGEND_HEIGHT;
    let col_w = ((right - left) / 4.0).max(60.0);
    let swatch = 10.0;
    for (i, &(_, seg_color, label)) in segments.iter().enumerate() {
        let sx = left + i as f32 * col_w;
        let sy = legend_top + (COMP_LEGEND_HEIGHT - swatch) / 2.0;
        let box_rect = Rect::new(sx, sy, sx + swatch, sy + swatch);
        gfx.fill(box_rect, seg_color)?;
        gfx.stroke_rect(box_rect, theme.border)?;
        gfx.text(
            label,
            Rect::new(
                sx + swatch + 6.0,
                legend_top,
                sx + col_w - 6.0,
                legend_bottom,
            ),
            TextStyle::Body,
            theme.secondary,
        )?;
    }
    Ok(())
}

fn sidebar_labels(
    resource: &Resource,
    system: &SystemStats,
    index: usize,
    context: &PaintContext<'_>,
) -> (String, String) {
    let lang = context.language;
    let fmt = context.numbers;
    match resource {
        Resource::Cpu => {
            let pct = fmt.total_percent(f64::from(system.cpu.total_percent));
            let sub = if let Some(mhz) = system.cpu.current_mhz {
                format!("{pct} · {}", format_mhz(Some(mhz), context))
            } else {
                pct
            };
            (lang.get(Key::Cpu).to_owned(), sub)
        }
        Resource::Memory => {
            let used = used_memory(system);
            let total = system.memory.physical_total;
            let pct = if total > 0 {
                fmt.total_percent(100.0 * used as f64 / total as f64)
            } else {
                fmt.total_percent(0.0)
            };
            let sub = format!("{} ({pct})", fmt.memory_total(used, total));
            (lang.get(Key::Memory).to_owned(), sub)
        }
        Resource::Disk(name) => {
            let title = format!("{} {name}", lang.get(Key::Disk));
            let sub = system.disks.iter().find(|d| d.name == *name).map_or_else(
                || lang.get(Key::Unavailable).to_owned(),
                |d| fmt.total_percent(f64::from(d.active_percent)),
            );
            (title, sub)
        }
        Resource::Network(name) => {
            let sub = system.network.iter().find(|n| n.name == *name).map_or_else(
                || lang.get(Key::Unavailable).to_owned(),
                |n| {
                    let total_rate = n.received_bytes_per_sec + n.sent_bytes_per_sec;
                    format_rate_auto(total_rate, context)
                },
            );
            (name.to_string(), sub)
        }
        Resource::Gpu(name) => {
            let gpu_pos = system
                .gpus
                .iter()
                .position(|g| g.name == *name)
                .unwrap_or(index);
            let title = format!("{} {gpu_pos}", lang.get(Key::Gpu));
            let sub = system.gpus.iter().find(|g| g.name == *name).map_or_else(
                || lang.get(Key::Unavailable).to_owned(),
                |g| {
                    let pct = fmt.total_percent(f64::from(g.utilization_percent));
                    if let Some(temp) = g.temperature_celsius {
                        format!("{pct} · {}", format_temperature(Some(temp), context))
                    } else {
                        pct
                    }
                },
            );
            (title, sub)
        }
    }
}

fn inner_rect(rect: Rect, inset: f32) -> Rect {
    Rect::new(
        (rect.left + inset).min(rect.right),
        (rect.top + inset).min(rect.bottom),
        (rect.right - inset).max(rect.left),
        (rect.bottom - inset).max(rect.top),
    )
}

fn slice_max(values: &[f32]) -> f32 {
    values.iter().copied().fold(0.0_f32, f32::max)
}

/// Maps `values[range]` (out of `values.len()` horizontal slots) to screen points inside
/// `rect`. Returns the number of points written to `out`.
fn map_points(
    rect: Rect,
    values: &[f32],
    range: Range<usize>,
    max_value: f32,
    out: &mut [Point],
) -> usize {
    let slots = values.len();
    if slots == 0
        || range.is_empty()
        || rect.width() <= 0.0
        || rect.height() <= 0.0
        || out.len() < 2
    {
        return 0;
    }
    let scale_max = if max_value.is_finite() && max_value > 0.0 {
        max_value
    } else {
        1.0
    };
    let denom = (slots.saturating_sub(1)).max(1) as f32;
    let x_for = |slot: usize| rect.left + rect.width() * (slot as f32 / denom);
    let y_for = |val: f32| {
        let clamped = if val.is_finite() {
            (val / scale_max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        rect.bottom - 0.5 - (rect.height() - 1.0).max(0.0) * clamped
    };

    if range.len() == 1 {
        let slot = range.start;
        let y = y_for(values[slot]);
        let x1 = x_for(slot);
        let step = (rect.width() / denom).max(2.0);
        out[0] = Point {
            x: (x1 - step).max(rect.left),
            y,
        };
        out[1] = Point { x: x1, y };
        return 2;
    }

    let mut written = 0;
    for slot in range {
        if written >= out.len() {
            break;
        }
        out[written] = Point {
            x: x_for(slot),
            y: y_for(values[slot]),
        };
        written += 1;
    }
    written
}

/// Chooses a clean `(cols, rows)` grid layout for `count` per-core graphs.
pub(crate) fn core_grid(count: usize) -> (usize, usize) {
    if count <= 1 {
        return (1, 1);
    }
    let mut best_cols = 1;
    let mut best_rows = count;
    let mut best_score = usize::MAX;
    let limit = count.min(16);
    for cols in 1..=limit {
        let rows = count.div_ceil(cols);
        if cols < rows {
            continue;
        }
        // Prefer full grids with landscape-friendly aspect ratio (cols slightly >= rows).
        let empty = cols * rows - count;
        let aspect_penalty = (cols - rows) * 2;
        let score = empty * 8 + aspect_penalty;
        if score < best_score {
            best_score = score;
            best_cols = cols;
            best_rows = rows;
        }
    }
    (best_cols, best_rows)
}

/// Picks a clean human-readable Y-axis ceiling (bytes/sec) above `peak_bytes_per_sec`.
pub(crate) fn rate_ceiling(peak_bytes_per_sec: f32) -> f32 {
    const STEPS: &[f32] = &[
        100.0 * 1024.0,         // 100 KB/s
        250.0 * 1024.0,         // 250 KB/s
        500.0 * 1024.0,         // 500 KB/s
        1.0 * 1_048_576.0,      // 1 MB/s
        2.0 * 1_048_576.0,      // 2 MB/s
        5.0 * 1_048_576.0,      // 5 MB/s
        10.0 * 1_048_576.0,     // 10 MB/s
        25.0 * 1_048_576.0,     // 25 MB/s
        50.0 * 1_048_576.0,     // 50 MB/s
        100.0 * 1_048_576.0,    // 100 MB/s
        250.0 * 1_048_576.0,    // 250 MB/s
        500.0 * 1_048_576.0,    // 500 MB/s
        1.0 * 1_073_741_824.0,  // 1 GB/s
        2.0 * 1_073_741_824.0,  // 2 GB/s
        5.0 * 1_073_741_824.0,  // 5 GB/s
        10.0 * 1_073_741_824.0, // 10 GB/s
    ];
    if !peak_bytes_per_sec.is_finite() || peak_bytes_per_sec <= 0.0 {
        return STEPS[0];
    }
    for &step in STEPS {
        if peak_bytes_per_sec <= step {
            return step;
        }
    }
    let mut ceiling = *STEPS.last().unwrap_or(&1.0);
    while ceiling < peak_bytes_per_sec && ceiling.is_finite() {
        ceiling *= 2.0;
    }
    ceiling
}

fn format_rate_scale(bytes_per_sec: f32, context: &PaintContext<'_>) -> String {
    let lang = context.language;
    let fmt = context.numbers;
    let bps = f64::from(bytes_per_sec.max(0.0));
    if bps >= GIB {
        format!(
            "{} {}",
            fmt.integer((bps / GIB).round() as u64),
            lang.get(Key::GigabytesPerSecond)
        )
    } else if bps >= MIB {
        format!(
            "{} {}",
            fmt.integer((bps / MIB).round() as u64),
            lang.get(Key::MegabytesPerSecond)
        )
    } else {
        format!(
            "{} {}",
            fmt.integer((bps / KIB).round() as u64),
            lang.get(Key::KilobytesPerSecond)
        )
    }
}

fn format_rate_auto(bytes_per_sec: f64, context: &PaintContext<'_>) -> String {
    let lang = context.language;
    let fmt = context.numbers;
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return fmt.rate(0.0);
    }
    if bytes_per_sec >= GIB {
        let gb = bytes_per_sec / GIB;
        format!(
            "{} {}",
            format_decimal_1(gb, fmt),
            lang.get(Key::GigabytesPerSecond)
        )
    } else if bytes_per_sec >= 0.05 * MIB {
        fmt.rate(bytes_per_sec)
    } else {
        let kb = bytes_per_sec / KIB;
        if kb < 0.05 {
            fmt.rate(0.0)
        } else if kb < 10.0 {
            format!(
                "{} {}",
                format_decimal_1(kb, fmt),
                lang.get(Key::KilobytesPerSecond)
            )
        } else {
            format!(
                "{} {}",
                fmt.integer(kb.round() as u64),
                lang.get(Key::KilobytesPerSecond)
            )
        }
    }
}

fn format_decimal_1(value: f64, fmt: &NumberFormat) -> String {
    // Reuse NumberFormat::percent's localized decimal separator without modifying format.rs.
    let s = fmt.percent(value);
    s.trim_end_matches('%').trim().to_owned()
}

fn format_mhz(mhz: Option<u32>, context: &PaintContext<'_>) -> String {
    let lang = context.language;
    let Some(mhz) = mhz.filter(|&m| m > 0) else {
        return lang.get(Key::Unavailable).to_owned();
    };
    if mhz >= 1000 {
        let ghz = f64::from(mhz) / 1000.0;
        // Format to 2 decimals using the user's localized decimal separator.
        let whole = ghz.floor() as u64;
        let frac = ((ghz - whole as f64) * 100.0).round() as u64;
        let (whole, frac) = if frac >= 100 {
            (whole + 1, 0)
        } else {
            (whole, frac)
        };
        let sep = decimal_separator(context.numbers);
        format!("{whole}{sep}{frac:02} {}", lang.get(Key::Gigahertz))
    } else {
        format!(
            "{} {}",
            context.numbers.integer(u64::from(mhz)),
            lang.get(Key::Megahertz)
        )
    }
}

fn decimal_separator(fmt: &NumberFormat) -> String {
    let sample = fmt.percent(1.5);
    let trimmed = sample.trim_end_matches('%').trim();
    trimmed
        .strip_prefix('1')
        .and_then(|s| s.strip_suffix('5'))
        .filter(|s| !s.is_empty())
        .unwrap_or(".")
        .to_owned()
}

fn format_opt_memory(bytes: Option<u64>, context: &PaintContext<'_>) -> String {
    match bytes {
        Some(value) => context.numbers.memory(value),
        None => context.language.get(Key::Unavailable).to_owned(),
    }
}

fn format_memory_pair(used: u64, total: u64, context: &PaintContext<'_>) -> String {
    if total == 0 && used == 0 {
        return context.language.get(Key::Unavailable).to_owned();
    }
    if total < GIB as u64 {
        let fmt = context.numbers;
        format!(
            "{}/{} {}",
            fmt.integer((used as f64 / MIB).round() as u64),
            fmt.integer((total as f64 / MIB).round() as u64),
            context.language.get(Key::Megabytes)
        )
    } else {
        context.numbers.memory_total(used, total)
    }
}

fn format_link_speed(bits_per_sec: u64, context: &PaintContext<'_>) -> String {
    let lang = context.language;
    let fmt = context.numbers;
    if bits_per_sec == 0 {
        return lang.get(Key::Unavailable).to_owned();
    }
    if bits_per_sec >= 1_000_000_000 {
        let gbps = bits_per_sec as f64 / 1_000_000_000.0;
        let num = if (gbps - gbps.round()).abs() < 0.05 {
            fmt.integer(gbps.round() as u64)
        } else {
            format_decimal_1(gbps, fmt)
        };
        format!("{num} {}", lang.get(Key::GigabitsPerSecond))
    } else if bits_per_sec >= 1_000_000 {
        let mbps = bits_per_sec as f64 / 1_000_000.0;
        format!(
            "{} {}",
            fmt.integer(mbps.round() as u64),
            lang.get(Key::MegabitsPerSecond)
        )
    } else if bits_per_sec >= 1_000 {
        format!(
            "{} {}",
            fmt.integer(bits_per_sec / 1_000),
            lang.get(Key::KilobitsPerSecond)
        )
    } else {
        format!(
            "{} {}",
            fmt.integer(bits_per_sec),
            lang.get(Key::BitsPerSecond)
        )
    }
}

fn format_temperature(celsius: Option<f32>, context: &PaintContext<'_>) -> String {
    match celsius {
        Some(t) if t.is_finite() => format!(
            "{} {}",
            context.numbers.integer(t.max(0.0).round() as u64),
            context.language.get(Key::Celsius)
        ),
        _ => context.language.get(Key::Unavailable).to_owned(),
    }
}

pub(crate) fn format_uptime(duration: Duration) -> String {
    let total = duration.as_secs();
    let days = total / 86_400;
    let hours = (total % 86_400) / 3_600;
    let mins = (total % 3_600) / 60;
    let secs = total % 60;
    format!("{days}:{hours:02}:{mins:02}:{secs:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::model::{CpuStats, GpuEngineStats, SamplingMode};
    use std::time::Instant;

    fn sample_snapshot(seq: u64, with_usb: bool) -> Arc<Snapshot> {
        let mut disks = vec![DiskStats {
            name: Arc::from("0 C:"),
            read_bytes_per_sec: 1_000_000.0,
            write_bytes_per_sec: 500_000.0,
            active_percent: 5.0,
        }];
        if with_usb {
            disks.push(DiskStats {
                name: Arc::from("1 E:"),
                read_bytes_per_sec: 2_000_000.0,
                write_bytes_per_sec: 0.0,
                active_percent: 15.0,
            });
        }
        Arc::new(Snapshot {
            seq,
            taken_at: Instant::now(),
            elapsed: Duration::from_secs(1),
            mode: SamplingMode::Full,
            system: SystemStats {
                cpu: CpuStats {
                    total_percent: 25.0,
                    kernel_percent: 5.0,
                    per_core_percent: vec![20.0; 12].into_boxed_slice(),
                    current_mhz: Some(3600),
                    max_mhz: Some(4200),
                },
                memory: MemoryStats {
                    physical_total: 16 * 1024 * 1024 * 1024,
                    physical_available: 6 * 1024 * 1024 * 1024,
                    commit_total: 12 * 1024 * 1024 * 1024,
                    commit_limit: 24 * 1024 * 1024 * 1024,
                    paged_pool: 512 * 1024 * 1024,
                    nonpaged_pool: 256 * 1024 * 1024,
                    compressed: Some(128 * 1024 * 1024),
                    standby: Some(4 * 1024 * 1024 * 1024),
                    modified: Some(256 * 1024 * 1024),
                    hard_faults_per_sec: None,
                    pagefile_used: 2 * 1024 * 1024 * 1024,
                    pagefile_peak: 3 * 1024 * 1024 * 1024,
                    pagefile_total: 4 * 1024 * 1024 * 1024,
                },
                disks: disks.into_boxed_slice(),
                network: vec![NetworkStats {
                    name: Arc::from("Ethernet"),
                    received_bytes_per_sec: 500_000.0,
                    sent_bytes_per_sec: 100_000.0,
                    link_speed_bits_per_sec: 1_000_000_000,
                }]
                .into_boxed_slice(),
                gpus: vec![GpuStats {
                    name: Arc::from("Example GPU"),
                    utilization_percent: 12.0,
                    engines: vec![GpuEngineStats {
                        name: Arc::from("3D"),
                        utilization_percent: 12.0,
                    }]
                    .into_boxed_slice(),
                    dedicated_used: 1024 * 1024 * 1024,
                    dedicated_total: 8 * 1024 * 1024 * 1024,
                    shared_used: 128 * 1024 * 1024,
                    shared_total: 8 * 1024 * 1024 * 1024,
                    temperature_celsius: Some(48.0),
                }]
                .into_boxed_slice(),
                process_count: 200,
                thread_count: 2500,
                handle_count: 80_000,
                uptime: Duration::from_secs(90_061),
            },
            processes: Vec::new(),
            started: Vec::new(),
            exited: Vec::new(),
        })
    }

    #[test]
    fn core_grid_produces_balanced_layouts() {
        assert_eq!(core_grid(1), (1, 1));
        assert_eq!(core_grid(2), (2, 1));
        assert_eq!(core_grid(4), (2, 2));
        assert_eq!(core_grid(6), (3, 2));
        assert_eq!(core_grid(8), (4, 2));
        assert_eq!(core_grid(12), (4, 3));
        assert_eq!(core_grid(16), (4, 4));
    }

    #[test]
    fn rate_ceiling_picks_readable_steps() {
        assert_eq!(rate_ceiling(0.0), 100.0 * 1024.0);
        assert_eq!(rate_ceiling(50.0 * 1024.0), 100.0 * 1024.0);
        assert_eq!(rate_ceiling(150.0 * 1024.0), 250.0 * 1024.0);
        assert_eq!(rate_ceiling(1.5 * 1_048_576.0), 2.0 * 1_048_576.0);
        assert_eq!(rate_ceiling(600.0 * 1_048_576.0), 1_073_741_824.0);
    }

    #[test]
    fn memory_composition_sums_to_physical_total() {
        let full = MemoryStats {
            physical_total: 16_000,
            physical_available: 6_000,
            standby: Some(4_500),
            modified: Some(1_200),
            ..MemoryStats::default()
        };
        let comp = memory_composition(full);
        assert_eq!(comp.in_use, 8_800);
        assert_eq!(comp.modified, 1_200);
        assert_eq!(comp.standby, 4_500);
        assert_eq!(comp.free, 1_500);
        assert_eq!(
            comp.in_use + comp.modified + comp.standby + comp.free,
            full.physical_total
        );

        // Without standby/modified privileges, falls back cleanly to in_use + free.
        let unpriv = MemoryStats {
            physical_total: 16_000,
            physical_available: 6_000,
            ..MemoryStats::default()
        };
        let comp = memory_composition(unpriv);
        assert_eq!(comp.in_use, 10_000);
        assert_eq!(comp.modified, 0);
        assert_eq!(comp.standby, 0);
        assert_eq!(comp.free, 6_000);
    }

    #[test]
    fn formats_uptime_days_hours_minutes_seconds() {
        assert_eq!(format_uptime(Duration::from_secs(0)), "0:00:00:00");
        assert_eq!(format_uptime(Duration::from_secs(90_061)), "1:01:01:01");
    }

    #[test]
    fn maps_right_aligned_points_within_bounds() {
        let rect = Rect::new(10.0, 20.0, 110.0, 120.0);
        let values = [0.0, 0.0, 50.0, 100.0];
        let mut pts = [Point::default(); 4];
        let n = map_points(rect, &values, 2..4, 100.0, &mut pts);
        assert_eq!(n, 2);
        assert!((pts[0].x - (10.0 + 100.0 * 2.0 / 3.0)).abs() < 1e-3);
        assert!((pts[1].x - 110.0).abs() < 1e-3);
        assert!((pts[1].y - 20.5).abs() < 1e-3);
    }

    #[test]
    fn keyboard_navigation_and_disappearing_device_fallback() {
        let mut view = PerformanceView::default();
        view.layout(Rect::new(0.0, 0.0, 1100.0, 650.0), Dpi::new(96));
        view.on_snapshot(sample_snapshot(1, true));

        assert_eq!(view.selected(), &Resource::Cpu);
        assert!(view.key(Navigation::Down, Modifiers::default()).changed);
        assert_eq!(view.selected(), &Resource::Memory);
        assert!(view.key(Navigation::Down, Modifiers::default()).changed);
        assert_eq!(view.selected(), &Resource::Disk(Arc::from("0 C:")));
        assert!(view.key(Navigation::Down, Modifiers::default()).changed);
        assert_eq!(view.selected(), &Resource::Disk(Arc::from("1 E:")));

        // Disconnecting the selected USB disk falls back to CPU.
        view.on_snapshot(sample_snapshot(2, false));
        assert_eq!(view.selected(), &Resource::Cpu);

        // Toggle per-core via keyboard / command.
        assert!(!view.per_core());
        assert!(view.toggle_per_core());
        assert!(view.per_core());

        // Window length tracks refresh interval.
        view.set_refresh(Refresh::HalfSecond);
        assert_eq!(view.window_samples, 120);
        view.set_refresh(Refresh::TwoSeconds);
        assert_eq!(view.window_samples, 30);
        view.set_refresh(Refresh::Paused);
        assert_eq!(view.window_samples, 30);
    }

    #[test]
    fn performance_help_at_finds_commit_label() {
        let mut view = PerformanceView::default();
        view.layout(Rect::new(0.0, 0.0, 1100.0, 650.0), Dpi::new(96));
        let row = Rect::new(256.0, 580.0, 1056.0, 614.0);
        let labels = [
            (Key::InUse, 40.0),
            (Key::Available, 50.0),
            (Key::Committed, 60.0),
            (Key::Standby, 45.0),
        ];
        let badges = register_metric_labels(&view.badges, row, &labels, Dpi::new(96));
        assert_eq!(badges.len(), 4);
        let badge = badges[2].expect("the label cell has room for the badge");
        let centre = Point {
            x: (badge.left + badge.right) / 2.0,
            y: (badge.top + badge.bottom) / 2.0,
        };
        let target = view.help_at(centre).expect("a badge is under the point");
        assert_eq!(target.title, Key::Committed);
        assert_eq!(target.body, Key::HelpCommitted);
        assert_eq!(target.anchor, badge);
        // Labels without an explanation get no badge.
        assert_eq!(badges[0], None);
        assert_eq!(view.help_at(Point { x: 1.0, y: 1.0 }), None);
    }

    #[test]
    fn the_logical_processors_toggle_explains_itself() {
        let mut view = PerformanceView::default();
        view.layout(Rect::new(0.0, 0.0, 1100.0, 650.0), Dpi::new(96));
        view.on_snapshot(sample_snapshot(1, false));
        let [overall, logical] = view.cpu_toggle_rects();
        let centre = |r: Rect| Point {
            x: (r.left + r.right) / 2.0,
            y: (r.top + r.bottom) / 2.0,
        };
        let target = view.help_at(centre(logical)).expect("toggle help");
        assert_eq!(target.body, Key::HelpLogicalProcessors);
        assert_eq!(target.anchor, logical);
        assert_eq!(view.help_at(centre(overall)), None);
    }
}
