//! Compact mode view: a small always-on-top panel (~300x180 DIP) without tabs or search,
//! displaying CPU and memory usage bars plus the top 5 processes by CPU.
//! Double-clicking anywhere in the view (or pressing Esc) returns to the normal layout.

use crate::{
    commands::{Command, Navigation},
    gfx::{Graphics, TextStyle},
    metrics::{Dpi, Rect},
    strings::Key,
    table::{Modifiers, MouseEvent, PaintContext, Response, used_memory},
    views::View,
};
use rtm_core::model::{Icon, ProcessKey, SamplingMode, Snapshot};
use std::sync::Arc;
use windows_core::Result;

pub const COMPACT_WIDTH: f32 = 300.0;
pub const COMPACT_HEIGHT: f32 = 180.0;
pub const COMPACT_MIN_WIDTH: f32 = 240.0;
pub const COMPACT_MIN_HEIGHT: f32 = 150.0;
pub const TOP_PROCESS_COUNT: usize = 5;

const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 8.0;
const LABEL_ROW_H: f32 = 16.0;
const BAR_GAP: f32 = 2.0;
const BAR_H: f32 = 6.0;
const SECTION_GAP: f32 = 6.0;
const DIVIDER_GAP: f32 = 6.0;
const ROW_ICON: f32 = 14.0;
const ROW_ICON_GAP: f32 = 6.0;
const CPU_COL_W: f32 = 44.0;
const MEM_COL_W: f32 = 64.0;

#[derive(Clone, Debug)]
pub struct CompactProcess {
    pub key: ProcessKey,
    pub name: Arc<str>,
    pub cpu_percent: f32,
    pub private_bytes: u64,
    pub icon: Option<Arc<Icon>>,
}

/// Extracts the top `count` processes by CPU usage (excluding PID 0 System Idle Process).
pub fn top_processes(snapshot: &Snapshot, count: usize) -> Vec<CompactProcess> {
    if count == 0 || snapshot.processes.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<&rtm_core::model::ProcessStats> = snapshot
        .processes
        .iter()
        .filter(|p| p.key.pid != 0)
        .collect();
    ranked.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then_with(|| b.private_bytes.cmp(&a.private_bytes))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.key.pid.cmp(&b.key.pid))
    });
    ranked
        .into_iter()
        .take(count)
        .map(|p| CompactProcess {
            key: p.key,
            name: Arc::clone(&p.name),
            cpu_percent: p.cpu_percent,
            private_bytes: p.private_bytes,
            icon: p
                .details
                .as_ref()
                .and_then(|d| d.file_info.as_ref())
                .and_then(|f| f.icon.clone()),
        })
        .collect()
}

struct BarSpec<'a> {
    left: f32,
    right: f32,
    top: f32,
    label: &'a str,
    value_text: &'a str,
    fraction: f32,
    fill_color: crate::theme::Color,
}

#[derive(Default)]
pub struct CompactView {
    bounds: Rect,
    snapshot: Option<Arc<Snapshot>>,
    top: Vec<CompactProcess>,
}

#[derive(Debug)]
pub(crate) struct CompactUiaSummary {
    pub(crate) texts: Vec<(String, Rect)>,
    pub(crate) list_rect: Rect,
    pub(crate) items: Vec<(String, Rect)>,
}

impl CompactView {
    /// Factor from the sampled share of the machine to the shown CPU of a process.
    fn cpu_scale(&self, context: &PaintContext<'_>) -> f32 {
        self.snapshot
            .as_ref()
            .map_or(1.0, |snapshot| snapshot.cpu_scale(context.cpu_per_core))
    }

    fn paint_bar(gfx: &mut Graphics, context: &PaintContext<'_>, spec: BarSpec<'_>) -> Result<()> {
        let theme = context.theme;
        let label_rect = Rect::new(spec.left, spec.top, spec.right, spec.top + LABEL_ROW_H);
        gfx.text(spec.label, label_rect, TextStyle::Header, theme.text)?;
        gfx.text(
            spec.value_text,
            label_rect,
            TextStyle::NumericHeader,
            theme.secondary,
        )?;

        let bar_top = spec.top + LABEL_ROW_H + BAR_GAP;
        let bar_rect = Rect::new(spec.left, bar_top, spec.right, bar_top + BAR_H);
        gfx.fill(bar_rect, theme.surface)?;
        let clamped = if spec.fraction.is_finite() {
            spec.fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill_w = (bar_rect.width() * clamped).round();
        if fill_w > 0.0 {
            gfx.fill(
                Rect::new(
                    bar_rect.left,
                    bar_rect.top,
                    (bar_rect.left + fill_w).min(bar_rect.right),
                    bar_rect.bottom,
                ),
                spec.fill_color,
            )?;
        }
        gfx.stroke_rect(bar_rect, theme.border)?;
        Ok(())
    }

    pub(crate) fn uia_summary(&self, context: &PaintContext<'_>) -> CompactUiaSummary {
        let lang = context.language;
        let numbers = context.numbers;
        let cpu_scale = self.cpu_scale(context);
        let pixel = context.dpi.hairline();
        let left = self.bounds.left + PAD_X;
        let right = (self.bounds.right - PAD_X).max(left + 1.0);
        let (cpu_pct, mem_label) = if let Some(snap) = &self.snapshot {
            let cpu = snap.system.cpu.total_percent.clamp(0.0, 100.0);
            let used = used_memory(&snap.system);
            let total = snap.system.memory.physical_total;
            let mem_p = if total > 0 {
                (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };
            let mem_text = if total > 0 {
                format!(
                    "{} · {}",
                    numbers.total_percent(f64::from(mem_p)),
                    numbers.memory_total(used, total),
                )
            } else {
                numbers.total_percent(f64::from(mem_p))
            };
            (cpu, mem_text)
        } else {
            (0.0, numbers.total_percent(0.0))
        };
        let mut y = self.bounds.top + PAD_Y;
        let cpu_rect = Rect::new(left, y, right, y + LABEL_ROW_H + BAR_GAP + BAR_H);
        let cpu_text = format!(
            "{}: {}",
            lang.get(Key::Cpu),
            numbers.total_percent(f64::from(cpu_pct))
        );
        y += LABEL_ROW_H + BAR_GAP + BAR_H + SECTION_GAP;
        let mem_rect = Rect::new(left, y, right, y + LABEL_ROW_H + BAR_GAP + BAR_H);
        let mem_text = format!("{}: {mem_label}", lang.get(Key::Memory));
        y += LABEL_ROW_H + BAR_GAP + BAR_H + DIVIDER_GAP + pixel + 4.0;
        let list_rect = Rect::new(left, y, right, (self.bounds.bottom - PAD_Y).max(y));
        let remaining_h = (self.bounds.bottom - PAD_Y - y).max(0.0);
        let row_h = (remaining_h / TOP_PROCESS_COUNT as f32).clamp(16.0, 24.0);
        let mut items = Vec::new();
        if remaining_h >= 12.0 {
            for (idx, proc_item) in self.top.iter().take(TOP_PROCESS_COUNT).enumerate() {
                let row_top = y + idx as f32 * row_h;
                let row_bottom = row_top + row_h;
                if row_bottom > self.bounds.bottom - 2.0 {
                    break;
                }
                let cpu_t = numbers.percent(f64::from(proc_item.cpu_percent * cpu_scale));
                let mem_t = numbers.memory(proc_item.private_bytes);
                items.push((
                    format!("{}: {cpu_t} · {mem_t}", proc_item.name),
                    Rect::new(left, row_top, right, row_bottom),
                ));
            }
        }
        CompactUiaSummary {
            texts: vec![(cpu_text, cpu_rect), (mem_text, mem_rect)],
            list_rect,
            items,
        }
    }
}

impl View for CompactView {
    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        self.bounds = bounds;
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let numbers = context.numbers;
        let cpu_scale = self.cpu_scale(context);
        let pixel = context.dpi.hairline();

        let left = self.bounds.left + PAD_X;
        let right = (self.bounds.right - PAD_X).max(left + 1.0);
        let width = right - left;

        let (cpu_pct, mem_pct, mem_label) = if let Some(snap) = &self.snapshot {
            let cpu = snap.system.cpu.total_percent.clamp(0.0, 100.0);
            let used = used_memory(&snap.system);
            let total = snap.system.memory.physical_total;
            let mem_p = if total > 0 {
                (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };
            let mem_text = if total > 0 {
                format!(
                    "{} · {}",
                    numbers.total_percent(f64::from(mem_p)),
                    numbers.memory_total(used, total),
                )
            } else {
                numbers.total_percent(f64::from(mem_p))
            };
            (cpu, mem_p, mem_text)
        } else {
            (0.0, 0.0, numbers.total_percent(0.0))
        };

        let mut y = self.bounds.top + PAD_Y;
        let cpu_value = numbers.total_percent(f64::from(cpu_pct));
        Self::paint_bar(
            gfx,
            context,
            BarSpec {
                left,
                right,
                top: y,
                label: lang.get(Key::Cpu),
                value_text: &cpu_value,
                fraction: cpu_pct / 100.0,
                fill_color: theme.graphs[0],
            },
        )?;
        y += LABEL_ROW_H + BAR_GAP + BAR_H + SECTION_GAP;

        Self::paint_bar(
            gfx,
            context,
            BarSpec {
                left,
                right,
                top: y,
                label: lang.get(Key::Memory),
                value_text: &mem_label,
                fraction: mem_pct / 100.0,
                fill_color: theme.graphs[1],
            },
        )?;
        y += LABEL_ROW_H + BAR_GAP + BAR_H + DIVIDER_GAP;

        gfx.fill(Rect::new(left, y, right, y + pixel), theme.border)?;
        y += pixel + 4.0;

        let remaining_h = (self.bounds.bottom - PAD_Y - y).max(0.0);
        if remaining_h < 12.0 {
            return Ok(());
        }
        let row_h = (remaining_h / TOP_PROCESS_COUNT as f32).clamp(16.0, 24.0);
        let show_mem = width >= 220.0;
        let mem_right = right;
        let cpu_right = if show_mem {
            (mem_right - MEM_COL_W - 6.0).max(left + CPU_COL_W)
        } else {
            right
        };
        let name_right = (cpu_right - CPU_COL_W - 6.0).max(left + 20.0);

        for (idx, proc_item) in self.top.iter().take(TOP_PROCESS_COUNT).enumerate() {
            let row_top = y + idx as f32 * row_h;
            let row_bottom = row_top + row_h;
            if row_bottom > self.bounds.bottom - 2.0 {
                break;
            }

            if let Some(icon) = &proc_item.icon {
                let icon_top = row_top + (row_h - ROW_ICON) / 2.0;
                gfx.icon(
                    icon,
                    Rect::new(left, icon_top, left + ROW_ICON, icon_top + ROW_ICON),
                )?;
            }
            let text_left = left + ROW_ICON + ROW_ICON_GAP;

            gfx.text(
                &proc_item.name,
                Rect::new(text_left, row_top, name_right, row_bottom),
                TextStyle::Body,
                theme.text,
            )?;

            let cpu_text = numbers.percent(f64::from(proc_item.cpu_percent * cpu_scale));
            gfx.text(
                &cpu_text,
                Rect::new(cpu_right - CPU_COL_W, row_top, cpu_right, row_bottom),
                TextStyle::Numeric,
                if proc_item.cpu_percent >= 50.0 {
                    theme.warning
                } else {
                    theme.text
                },
            )?;

            if show_mem {
                let mem_text = numbers.memory(proc_item.private_bytes);
                gfx.text(
                    &mem_text,
                    Rect::new(mem_right - MEM_COL_W, row_top, mem_right, row_bottom),
                    TextStyle::Numeric,
                    theme.secondary,
                )?;
            }
        }

        Ok(())
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        match event {
            MouseEvent::DoubleClick(_) => Response {
                command: Some(Command::ToggleCompactMode),
                ..Response::default()
            },
            _ => Response::default(),
        }
    }

    fn key(&mut self, _key: Navigation, _modifiers: Modifiers) -> Response {
        Response::default()
    }

    fn on_snapshot(&mut self, snapshot: Arc<Snapshot>) {
        if snapshot.mode == SamplingMode::Full {
            self.top = top_processes(&snapshot, TOP_PROCESS_COUNT);
        }
        self.snapshot = Some(snapshot);
    }

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        self.top.iter().map(|p| p.key).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::model::{IoCounters, IoRates, ProcessStats, SystemStats};
    use std::time::{Duration, Instant};

    fn make_proc(pid: u32, name: &str, cpu: f32, mem: u64) -> ProcessStats {
        let key = ProcessKey {
            pid,
            create_time: 1,
        };
        ProcessStats {
            key,
            parent_pid: 0,
            session_id: 1,
            name: Arc::from(name),
            cpu_time: Duration::ZERO,
            cpu_percent: cpu,
            private_bytes: mem,
            working_set: mem,
            peak_working_set: mem,
            handle_count: 10,
            thread_count: 1,
            suspended: false,
            io_total: IoCounters::default(),
            io_rates: IoRates::default(),
            gpu: None,
            window: None,
            details: None,
            app_root: key,
        }
    }

    #[test]
    fn picks_top_five_processes_excluding_system_idle() {
        let snap = Snapshot {
            seq: 1,
            taken_at: Instant::now(),
            elapsed: Duration::from_secs(1),
            mode: SamplingMode::Full,
            system: SystemStats::default(),
            processes: vec![
                make_proc(0, "System Idle Process", 88.0, 0),
                make_proc(10, "a.exe", 5.0, 100),
                make_proc(20, "b.exe", 22.5, 200),
                make_proc(30, "c.exe", 1.0, 500),
                make_proc(40, "d.exe", 12.0, 300),
                make_proc(50, "e.exe", 5.0, 900),
                make_proc(60, "f.exe", 3.2, 400),
                make_proc(70, "g.exe", 0.1, 1000),
            ],
            started: Vec::new(),
            exited: Vec::new(),
        };

        let top = top_processes(&snap, 5);
        let names: Vec<&str> = top.iter().map(|p| p.name.as_ref()).collect();
        // e.exe beats a.exe on private_bytes tie-breaker at 5.0% CPU; PID 0 is excluded.
        assert_eq!(names, ["b.exe", "d.exe", "e.exe", "a.exe", "f.exe"]);
    }
}
