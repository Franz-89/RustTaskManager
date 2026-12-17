use crate::{
    commands::{Refresh, Tab},
    gfx::{Glass, Graphics, TextStyle},
    metrics::{self as m, Point, Rect},
    strings::{Key, Language},
    table::{self, PaintContext},
    theme::Color,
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
/// Text inset inside the floating status capsule.
const STATUS_INSET: f32 = 14.0;

pub struct Chrome {
    width: f32,
    height: f32,
    tabs: [(Tab, Rect); Tab::COUNT],
    tab_widths: [f32; Tab::COUNT],
    pub search: Rect,
    pub lens: Option<Rect>,
    pub search_focused: bool,
    /// The search text drawn in place of the hidden native edit while the palette is open.
    pub palette_search: Option<String>,
    pub overflow: Rect,
    /// The Settings button, between the search field and the overflow button.
    pub gear: Rect,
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
            lens: None,
            search_focused: false,
            palette_search: None,
            overflow: Rect::default(),
            gear: Rect::default(),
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
        let top = (m::TOP - m::SEARCH_HEIGHT) / 2.0;
        let right = (width - m::TOP_PAD).max(0.0);
        self.overflow = Rect::new(right - m::SEARCH_HEIGHT, top, right, top + m::SEARCH_HEIGHT);
        self.gear = Rect::new(
            self.overflow.left - 8.0 - m::SEARCH_HEIGHT,
            top,
            self.overflow.left - 8.0,
            top + m::SEARCH_HEIGHT,
        );
        let search_end = self.gear.left - 8.0;
        let mut left = m::TOP_PAD + m::LENS_PAD;
        let available = search_end - m::SEARCH_NARROW - left - 12.0 - m::LENS_PAD;
        let shrink = ((self.tab_widths.iter().sum::<f32>() - available) / Tab::COUNT as f32)
            .clamp(0.0, 20.0);
        for ((_, tab), width) in self.tabs.iter_mut().zip(self.tab_widths) {
            let w = width - shrink;
            *tab = Rect::new(
                left,
                top + m::LENS_PAD,
                left + w,
                m::TOP - top - m::LENS_PAD,
            );
            left += w;
        }
        let search_width = (search_end - left - 12.0 - m::LENS_PAD).clamp(48.0, m::SEARCH_WIDE);
        self.search = Rect::new(
            search_end - search_width,
            top,
            search_end,
            top + m::SEARCH_HEIGHT,
        );
        let status_top = (height - m::STATUS).max(m::TOP);
        self.status = Rect::new(
            m::TOP_PAD,
            status_top + 4.0,
            width - m::TOP_PAD,
            height - 6.0,
        );
        self.view = Rect::new(0.0, m::TOP, width, status_top);
    }

    pub fn target(&self, tab: Tab) -> Rect {
        self.tabs.iter().find(|(t, _)| *t == tab).unwrap().1
    }

    pub fn edit_rect(&self) -> Rect {
        Rect {
            left: self.search.left + 25.0,
            right: self.search.right - 12.0,
            ..self.search
        }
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
        let capsule = Rect {
            right: self.tabs[Tab::COUNT - 1].1.right,
            ..self.tabs[0].1
        }
        .expand(m::LENS_PAD);
        // Keep only the pixels that will be sampled by floating controls.
        for (start, end, controls) in [
            (
                0.0,
                m::TOP,
                &[capsule, self.search, self.gear, self.overflow][..],
            ),
            (self.view.bottom, self.height, &[self.status][..]),
        ] {
            let mut x = 0.0;
            for c in controls {
                gfx.restore_ambient(Rect::new(x, start, c.left, end));
                gfx.restore_ambient(Rect::new(c.left, start, c.right, c.top));
                gfx.restore_ambient(Rect::new(c.left, c.bottom, c.right, end));
                x = c.right;
            }
            gfx.restore_ambient(Rect::new(x, start, self.width, end));
        }
        let r = capsule.height() / 2.0;
        if gfx.intersects(capsule) {
            gfx.glass(capsule, r, Glass::Floating);
            if !theme.dark && !theme.high_contrast {
                // A darker track lets the white lens read as raised.
                gfx.round(capsule, r, Color::rgb(0), 0.04);
            }
            // The hidden Settings page has no tab, so no lens either.
            if status.tab != Tab::Settings {
                let lens = self.lens.unwrap_or_else(|| self.target(status.tab));
                gfx.lens(lens, r - m::LENS_PAD);
            }
            for ((tab, rect), (_, key)) in self.tabs.into_iter().zip(TABS) {
                let label = context.language.get(key);
                let label_width = gfx.measure(label, TextStyle::Tab)?;
                let show_badge = tab == Tab::Diagnosis && status.diagnosis_badge > 0;
                let spare = if show_badge { BADGE_WIDTH } else { 0.0 };
                let left = rect.left + ((rect.width() - label_width - spare) / 2.0).max(1.0);
                gfx.text(
                    label,
                    Rect::new(left, rect.top, rect.right - spare, rect.bottom),
                    TextStyle::Tab,
                    if tab == status.tab {
                        theme.text
                    } else {
                        theme.secondary
                    },
                )?;
                if show_badge {
                    let left = left + label_width + 4.0;
                    let top = rect.top + (rect.height() - BADGE_HEIGHT) / 2.0;
                    let badge = Rect::new(left, top, left + BADGE_WIDTH - 4.0, top + BADGE_HEIGHT);
                    gfx.round(badge, BADGE_HEIGHT / 2.0, theme.warning, 1.0);
                    gfx.text(
                        &status.diagnosis_badge.min(99).to_string(),
                        badge,
                        TextStyle::Center,
                        theme.background,
                    )?;
                }
            }
            // The native edit control is opaque, so the field is a solid surface.
            gfx.glass(self.search, r, Glass::Field);
            if self.search_focused {
                gfx.focus_ring(self.search, r);
            }
            if let Some(text) = &self.palette_search {
                // The native edit is hidden while the palette is open (it would show
                // through the dim layer), so its text is drawn here.
                let area = Rect {
                    left: self.edit_rect().left + m::CELL_PAD,
                    right: self.edit_rect().right - m::CELL_PAD,
                    ..self.search
                };
                if text.is_empty() {
                    gfx.text(
                        context.language.get(Key::Search),
                        area,
                        TextStyle::Body,
                        theme.secondary,
                    )?;
                } else {
                    gfx.text(text, area, TextStyle::Body, theme.text)?;
                }
            }
            let x = self.search.left + 14.0;
            // The glyph (circle plus handle) spans y - 4.5 ..= y + 7.2: centre that box.
            let y = (self.search.top + self.search.bottom) / 2.0 - 1.35;
            gfx.outline(
                Rect::new(x - 4.5, y - 4.5, x + 4.5, y + 4.5),
                4.5,
                theme.secondary,
            );
            gfx.line(
                Point {
                    x: x + 3.0,
                    y: y + 3.0,
                },
                Point {
                    x: x + 6.5,
                    y: y + 6.5,
                },
                1.4,
                theme.secondary,
            )?;
            gfx.glass(self.gear, r, Glass::Floating);
            if status.hover_gear || status.tab == Tab::Settings {
                gfx.round(
                    self.gear,
                    r,
                    Color::rgb(if theme.dark { 0xffffff } else { 0 }),
                    0.08,
                );
            }
            let (gx, gy) = (
                (self.gear.left + self.gear.right) / 2.0,
                (self.gear.top + self.gear.bottom) / 2.0,
            );
            if gfx.has_icon_font() {
                // The Windows settings glyph.
                gfx.text("\u{E713}", self.gear, TextStyle::Icon, theme.text)?;
            } else {
                // A cog: a ring with a hole and eight short, wide teeth.
                for ring in [5.2, 4.2] {
                    gfx.outline(
                        Rect::new(gx - ring, gy - ring, gx + ring, gy + ring),
                        ring,
                        theme.text,
                    );
                }
                for step in 0..8 {
                    let angle = step as f32 * std::f32::consts::FRAC_PI_4;
                    let (sin, cos) = angle.sin_cos();
                    gfx.line(
                        Point {
                            x: gx + cos * 5.6,
                            y: gy + sin * 5.6,
                        },
                        Point {
                            x: gx + cos * 8.2,
                            y: gy + sin * 8.2,
                        },
                        3.0,
                        theme.text,
                    )?;
                }
            }
            gfx.glass(self.overflow, r, Glass::Floating);
            if status.hover_overflow {
                gfx.round(
                    self.overflow,
                    r,
                    Color::rgb(if theme.dark { 0xffffff } else { 0 }),
                    0.08,
                );
            }
            let (cx, cy) = (
                (self.overflow.left + self.overflow.right) / 2.0,
                (self.overflow.top + self.overflow.bottom) / 2.0,
            );
            for dx in [-5.0, 0.0, 5.0] {
                gfx.round(
                    Rect::new(cx + dx - 1.5, cy - 1.5, cx + dx + 1.5, cy + 1.5),
                    1.5,
                    theme.text,
                    1.0,
                );
            }
        }
        if !gfx.intersects(self.status) {
            return Ok(());
        }
        gfx.glass(self.status, self.status.height() / 2.0, Glass::Floating);
        let refresh = refresh_label(status.refresh, context);
        let width = gfx.measure(&refresh, TextStyle::Numeric)? + STATUS_INSET;
        let refresh_start = self.status.right - STATUS_INSET - width;
        let status_rect = Rect::new(
            self.status.left + STATUS_INSET,
            self.status.top,
            refresh_start,
            self.status.bottom,
        );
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
                self.status.right - STATUS_INSET,
                self.status.bottom,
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
    pub hover_gear: bool,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gear_sits_between_search_and_overflow() {
        let mut chrome = Chrome::default();
        chrome.layout(1200.0, 800.0);
        assert!(chrome.gear.right <= chrome.overflow.left);
        assert!(chrome.search.right <= chrome.gear.left - 8.0);
        assert_eq!(chrome.gear.width(), m::SEARCH_HEIGHT);
    }
}
