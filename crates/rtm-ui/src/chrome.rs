use crate::{
    commands::{Refresh, Tab},
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Point, Rect},
    strings::{Key, Language},
    table::{self, PaintContext},
};
use rtm_core::model::Snapshot;
use windows_core::Result;

const TABS: [(Tab, Key); Tab::COUNT] = [
    (Tab::Processes, Key::Processes),
    (Tab::Performance, Key::Performance),
    (Tab::Diagnosis, Key::Diagnosis),
    (Tab::Startup, Key::Startup),
    (Tab::Services, Key::Services),
];

/// Room reserved after the Diagnosis label for the count of active problems.
const BADGE_WIDTH: f32 = 22.0;
const BADGE_HEIGHT: f32 = 16.0;

pub struct Chrome {
    width: f32,
    height: f32,
    tabs: [(Tab, Rect); Tab::COUNT],
    tab_widths: [f32; Tab::COUNT],
    pub search: Rect,
    pub overflow: Rect,
    pub view: Rect,
    status: Rect,
}

impl Default for Chrome {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            tabs: TABS.map(|(tab, _)| (tab, Rect::default())),
            tab_widths: [100.0; Tab::COUNT],
            search: Rect::default(),
            overflow: Rect::default(),
            view: Rect::default(),
            status: Rect::default(),
        }
    }
}

impl Chrome {
    pub fn measure(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        for (index, (tab, key)) in TABS.into_iter().enumerate() {
            self.tab_widths[index] =
                gfx.measure(language.get(key), TextStyle::Tab)? + 2.0 * m::TAB_PAD;
            if tab == Tab::Diagnosis {
                self.tab_widths[index] += BADGE_WIDTH;
            }
        }
        Ok(())
    }

    pub fn layout(&mut self, width: f32, height: f32) {
        self.width = width;
        self.height = height;
        let mut left = m::TOP_PAD;
        for ((_, tab), width) in self.tabs.iter_mut().zip(self.tab_widths) {
            *tab = Rect::new(left, 0.0, left + width, m::TOP);
            left += width;
        }
        let top = (m::TOP - m::SEARCH_HEIGHT) / 2.0;
        let right = (width - m::TOP_PAD).max(0.0);
        self.overflow = Rect::new(right - m::SEARCH_HEIGHT, top, right, top + m::SEARCH_HEIGHT);
        let search_end = self.overflow.left - m::TOP_PAD;
        let search_width = (search_end - left - m::TOP_PAD).clamp(m::SEARCH_NARROW, m::SEARCH_WIDE);
        self.search = Rect::new(
            search_end - search_width,
            top,
            search_end,
            top + m::SEARCH_HEIGHT,
        );
        let status_top = (height - m::STATUS).max(m::TOP);
        self.status = Rect::new(0.0, status_top, width, height);
        self.view = Rect::new(0.0, m::TOP, width, status_top);
    }

    pub fn tab_at(&self, point: Point) -> Option<Tab> {
        self.tabs
            .iter()
            .find_map(|&(tab, rect)| rect.contains(point).then_some(tab))
    }

    pub(crate) fn tab_rects(&self) -> [(Tab, Rect); Tab::COUNT] {
        self.tabs
    }

    pub(crate) fn status_rect(&self) -> Rect {
        self.status
    }

    pub fn paint(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        status: &Status<'_>,
    ) -> Result<()> {
        let theme = context.theme;
        let pixel = context.dpi.hairline();
        gfx.fill(Rect::new(0.0, 0.0, self.width, m::TOP), theme.surface)?;
        gfx.fill(
            Rect::new(0.0, m::TOP - pixel, self.width, m::TOP),
            theme.border,
        )?;
        for ((tab, rect), (_, key)) in self.tabs.into_iter().zip(TABS) {
            gfx.text(
                context.language.get(key),
                Rect::new(rect.left + m::TAB_PAD, rect.top, rect.right, rect.bottom),
                TextStyle::Tab,
                if tab == status.tab {
                    theme.text
                } else {
                    theme.secondary
                },
            )?;
            if tab == Tab::Diagnosis && status.diagnosis_badge > 0 {
                let label = gfx.measure(context.language.get(key), TextStyle::Tab)?;
                let left = rect.left + m::TAB_PAD + label + 6.0;
                let top = rect.top + (rect.height() - BADGE_HEIGHT) / 2.0;
                let badge = Rect::new(left, top, left + BADGE_WIDTH - 4.0, top + BADGE_HEIGHT);
                gfx.fill(badge, theme.warning)?;
                gfx.text(
                    &status.diagnosis_badge.min(99).to_string(),
                    badge,
                    TextStyle::Center,
                    theme.background,
                )?;
            }
            if tab == status.tab {
                gfx.fill(
                    Rect::new(
                        rect.left,
                        rect.bottom - m::UNDERLINE,
                        rect.right,
                        rect.bottom,
                    ),
                    theme.accent,
                )?;
            }
        }
        gfx.fill(self.search, theme.border)?;
        gfx.fill(
            Rect::new(
                self.search.left + pixel,
                self.search.top + pixel,
                self.search.right - pixel,
                self.search.bottom - pixel,
            ),
            theme.background,
        )?;
        if status.hover_overflow {
            gfx.fill(self.overflow, theme.hover)?;
        }
        gfx.text(
            context.language.get(Key::Overflow),
            self.overflow,
            TextStyle::Center,
            theme.text,
        )?;
        gfx.fill(self.status, theme.surface)?;
        gfx.fill(
            Rect::new(0.0, self.status.top, self.width, self.status.top + pixel),
            theme.border,
        )?;

        let refresh = refresh_label(status.refresh, context);
        let width = gfx.measure(&refresh, TextStyle::Numeric)? + m::TOP_PAD;
        let refresh_start = self.width - m::TOP_PAD - width;
        let status_rect = Rect::new(m::TOP_PAD, self.status.top, refresh_start, self.height);
        gfx.text(
            &status_text(status, context),
            status_rect,
            TextStyle::TabularBody,
            theme.secondary,
        )?;
        gfx.text(
            &refresh,
            Rect::new(
                refresh_start,
                self.status.top,
                self.width - m::TOP_PAD,
                self.height,
            ),
            TextStyle::Numeric,
            theme.secondary,
        )
    }
}

pub fn refresh_label(refresh: Refresh, context: &PaintContext<'_>) -> String {
    if let Some(interval) = refresh.interval() {
        context.numbers.seconds(interval.as_secs_f64())
    } else {
        context.language.get(Key::Pause).to_owned()
    }
}

pub struct Status<'a> {
    pub tab: Tab,
    pub refresh: Refresh,
    pub snapshot: Option<&'a Snapshot>,
    pub matched_processes: Option<usize>,
    pub hover_overflow: bool,
    /// Active findings of warning or high severity.
    pub diagnosis_badge: usize,
    /// The status text of the Startup tab, when it is shown.
    pub startup_text: Option<&'a str>,
    /// A short message after the status text (a rule that could not be applied).
    pub note: Option<&'a str>,
}

pub(crate) fn status_text(status: &Status<'_>, context: &PaintContext<'_>) -> String {
    if let Some(text) = status.startup_text {
        return text.to_owned();
    }
    let Some(snapshot) = status.snapshot else {
        return String::new();
    };
    let lang = context.language;
    let format = context.numbers;
    let system = &snapshot.system;
    let total = if snapshot.processes.is_empty() {
        u64::from(system.process_count)
    } else {
        snapshot.processes.len() as u64
    };
    let noun = lang.get(if total == 1 {
        Key::ProcessSingular
    } else {
        Key::ProcessPlural
    });
    let mut count = format.integer(total);
    if let Some(matched) = status.matched_processes {
        count = format!(
            "{} {} {count}",
            format.integer(matched as u64),
            lang.get(Key::Of)
        );
    }
    let mut text = format!(
        "{count} {noun} · {} {} · {} {} · {} {}",
        lang.get(Key::Cpu),
        format.total_percent(f64::from(system.cpu.total_percent)),
        lang.get(Key::Memory),
        format.memory_total(table::used_memory(system), system.memory.physical_total),
        lang.get(Key::Disk),
        format.total_percent(table::disk_percent(system))
    );
    if let Some(gpu) = table::gpu_percent(system) {
        use std::fmt::Write as _;
        let _ = write!(
            text,
            " · {} {}",
            lang.get(Key::Gpu),
            format.total_percent(gpu)
        );
    }
    if let Some(note) = status.note {
        text.push_str(" · ");
        text.push_str(note);
    }
    text
}
