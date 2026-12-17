//! The Diagnosis tab: a 60-minute timeline, the problems found, the top processes at the
//! timeline cursor, and the "Who uses…" bar.
//!
//! Layout, hit testing, cursor logic and drawing live here. The history is shared with the
//! Performance view; findings come from the diagnostics engine the app owns.

use super::View;
use crate::{
    commands::{Command, Navigation},
    diagnosis_text::{self, FindingCopy},
    format::NumberFormat,
    gfx::{Graphics, TextStyle},
    history::{ProcessMetric, SharedHistory, SystemHistory, TopEntry},
    metrics::{Dpi, Point, Rect},
    strings::{Key, Language},
    table::{Capture, Modifiers, MouseEvent, PaintContext, Response},
    theme::{Color, Theme},
    tooltip::{Badges, HelpTarget},
    who::{WhoRow, WhoState},
};
use rtm_core::{
    diagnostics::{Finding, Severity},
    model::{ProcessKey, Snapshot},
};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use windows_core::Result;
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

const PAD: f32 = 12.0;
/// The cards sit 12 DIP from the window edge, like the chrome; they are drawn 5 DIP inside the
/// layout rectangles, so the layout is inset by the difference.
const EDGE_INSET: f32 = 7.0;
const TITLE_HEIGHT: f32 = 22.0;
/// The tallest timeline row; the layout derives the real height from the view height.
const ROW_HEIGHT: f32 = 36.0;
const MIN_ROW_HEIGHT: f32 = 22.0;
/// Below this row height the label and the value share one line.
const COMPACT_ROW: f32 = 34.0;
const GUTTER: f32 = 96.0;
/// The gutter of the compact rows, which put the label and the value side by side.
const COMPACT_GUTTER: f32 = 156.0;
const COMPACT_LABEL: f32 = 62.0;
const AXIS_HEIGHT: f32 = 20.0;
const WHO_HEIGHT: f32 = 44.0;
const PANE_HEADER: f32 = 28.0;
const COMPACT_PANE_HEADER: f32 = 24.0;
const COMPACT_AXIS_HEIGHT: f32 = 18.0;
const CARD_HEIGHT: f32 = 80.0;
const CARD_TEXT_LEFT: f32 = 30.0;
const BUTTON_HEIGHT: f32 = 22.0;
const BUTTON_GAP: f32 = 8.0;
const RESULT_HEIGHT: f32 = 34.0;
/// The line above handle results that says what could not be inspected.
const NOTE_HEIGHT: f32 = 40.0;
const PROGRESS_HEIGHT: f32 = 6.0;
const BLOCK_ROWS: usize = 5;
const BLOCK_HEADER: f32 = 24.0;
const LINE_HEIGHT: f32 = 18.0;
const PORT_WIDTH: f32 = 84.0;
/// Room the edit keeps on each side of its text: the cell padding and the edit's own inset.
const CUE_MARGIN: f32 = crate::metrics::CELL_PAD + 2.0;
const FIELD_HEIGHT: f32 = 28.0;
const SPLIT_FRACTION: f32 = 0.55;
const MIN_FINDINGS_WIDTH: f32 = 320.0;
const MIN_DETAILS_WIDTH: f32 = 240.0;
const WHEEL_DELTA: f32 = 120.0;
const SCROLL_STEP: f32 = 40.0;
/// The shortest span the timeline draws; a younger history is stretched over it.
const MIN_SPAN_MS: u64 = 60_000;
/// Samples further apart than this are not joined: the time between them is a gap.
pub(crate) const GAP_MS: u64 = 12_000;
/// A finding that started this long before the oldest sample still counts as inside it.
const START_TOLERANCE_MS: u64 = 1_500;
/// Smallest scale of the network row, so an idle link does not look busy.
const MIN_NETWORK_SCALE: f32 = 128.0 * 1024.0;

/// Rows of the timeline, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimelineRow {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
}

impl TimelineRow {
    pub(crate) const ALL: [Self; 5] = [
        Self::Cpu,
        Self::Memory,
        Self::Disk,
        Self::Network,
        Self::Gpu,
    ];

    fn label(self) -> Key {
        match self {
            Self::Cpu => Key::Cpu,
            Self::Memory => Key::Memory,
            Self::Disk => Key::Disk,
            Self::Network => Key::Network,
            Self::Gpu => Key::Gpu,
        }
    }

    fn color(self, theme: &Theme) -> Color {
        theme.graphs[self as usize]
    }
}

/// Which finding or result button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Show,
    End,
}

/// The timeline cursor: a sample, or `None` to follow the newest one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cursor {
    seq: Option<u64>,
}

impl Cursor {
    pub(crate) fn is_live(self) -> bool {
        self.seq.is_none()
    }

    /// The sample the cursor is on, given the retained range `first..=last`.
    pub(crate) fn resolve(self, first: u64, last: u64) -> u64 {
        self.seq.map_or(last, |seq| seq.clamp(first, last))
    }

    /// Puts the cursor on `seq`; the newest sample means "follow live data".
    pub(crate) fn set(&mut self, seq: u64, last: u64) {
        self.seq = (seq < last).then_some(seq);
    }

    /// Moves by `delta` samples.
    pub(crate) fn step(&mut self, delta: i64, first: u64, last: u64) {
        let current = self.resolve(first, last) as i64;
        let next = current
            .saturating_add(delta)
            .clamp(first as i64, last as i64) as u64;
        self.set(next, last);
    }

    pub(crate) fn home(&mut self, first: u64, last: u64) {
        self.set(first, last);
    }

    pub(crate) fn end(&mut self) {
        self.seq = None;
    }
}

/// Maps time to horizontal position over the visible span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Axis {
    pub start_ms: u64,
    pub span_ms: u64,
}

impl Axis {
    /// The span ends at the newest sample and covers the whole history, but at least a
    /// minute and at most an hour.
    pub(crate) fn new(first_ms: u64, last_ms: u64) -> Self {
        let span_ms = last_ms
            .saturating_sub(first_ms)
            .clamp(MIN_SPAN_MS, 3_600_000);
        Self {
            start_ms: last_ms.saturating_sub(span_ms),
            span_ms,
        }
    }

    pub(crate) fn end_ms(self) -> u64 {
        self.start_ms + self.span_ms
    }

    /// Position of `time_ms` in `0.0..=width` (clamped).
    pub(crate) fn x(self, time_ms: u64, width: f32) -> f32 {
        let fraction = time_ms.saturating_sub(self.start_ms) as f64 / self.span_ms as f64;
        (fraction * f64::from(width)).clamp(0.0, f64::from(width)) as f32
    }

    pub(crate) fn time_at(self, x: f32, width: f32) -> u64 {
        if width <= 0.0 {
            return self.end_ms();
        }
        let fraction = f64::from((x / width).clamp(0.0, 1.0));
        self.start_ms + (fraction * self.span_ms as f64) as u64
    }
}

/// Fills `out` (one value per column, `NaN` meaning no data) from time-ordered samples.
/// A column keeps the largest value that falls in it, so short spikes stay visible. A
/// sample covers the time up to the next one, unless the next is more than `gap_ms` away.
pub(crate) fn fill_columns(
    out: &mut [f32],
    axis: Axis,
    samples: impl Iterator<Item = (u64, f32)>,
    gap_ms: u64,
) {
    out.fill(f32::NAN);
    let columns = out.len();
    if columns == 0 {
        return;
    }
    let column = |time: u64| -> Option<usize> {
        if time > axis.end_ms() {
            return None;
        }
        let x = axis.x(time, columns as f32);
        Some((x as usize).min(columns - 1))
    };
    let mut put = |first: usize, last: usize, value: f32| {
        for slot in &mut out[first..=last.max(first)] {
            if slot.is_nan() || *slot < value {
                *slot = value;
            }
        }
    };
    let mut previous: Option<(u64, f32)> = None;
    let mut cover = |from: (u64, f32), until: Option<u64>| {
        let end = match until {
            Some(next) if next.saturating_sub(from.0) <= gap_ms => next,
            _ => from.0,
        };
        if end < axis.start_ms {
            return;
        }
        let first = column(from.0.max(axis.start_ms));
        let last = column(end);
        if let (Some(first), Some(last)) = (first, last) {
            put(first, last, from.1);
        }
    };
    for (time, value) in samples {
        if let Some(from) = previous {
            cover(from, Some(time));
        }
        previous = Some((time, value));
    }
    if let Some(from) = previous {
        cover(from, None);
    }
}

/// Spacing of the time labels for a span, so that about four to eight fit.
pub(crate) fn tick_step_ms(span_ms: u64) -> u64 {
    const STEPS: [u64; 9] = [
        10_000, 30_000, 60_000, 120_000, 300_000, 600_000, 900_000, 1_800_000, 3_600_000,
    ];
    STEPS
        .into_iter()
        .find(|step| span_ms / step <= 8)
        .unwrap_or(3_600_000)
}

/// `14:32` or `14:32:05`.
pub(crate) fn clock_text(hour: u16, minute: u16, second: Option<u16>) -> String {
    match second {
        Some(second) => format!("{hour:02}:{minute:02}:{second:02}"),
        None => format!("{hour:02}:{minute:02}"),
    }
}

/// Local time of day for a Unix time in milliseconds.
fn local_time(unix_ms: u64) -> Option<SYSTEMTIME> {
    // 100 ns ticks between 1601-01-01 and 1970-01-01.
    let ticks = unix_ms
        .checked_mul(10_000)?
        .checked_add(116_444_736_000_000_000)?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: Both outputs are writable SYSTEMTIME values, the input FILETIME is valid, and
    // a null time zone selects the current one.
    let converted = unsafe {
        FileTimeToSystemTime(&file_time, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
    };
    converted.then_some(local)
}

fn local_clock(unix_ms: u64, seconds: bool) -> String {
    local_time(unix_ms).map_or_else(String::new, |time| {
        clock_text(time.wHour, time.wMinute, seconds.then_some(time.wSecond))
    })
}

/// Milliseconds to add to a Unix time to get local wall-clock time.
fn local_offset_ms(unix_ms: u64) -> i64 {
    let Some(local) = local_time(unix_ms) else {
        return 0;
    };
    let local_day_ms =
        (i64::from(local.wHour) * 3600 + i64::from(local.wMinute) * 60 + i64::from(local.wSecond))
            * 1000;
    let utc_day_ms = (unix_ms % 86_400_000) as i64;
    let mut offset = local_day_ms - utc_day_ms;
    if offset > 14 * 3_600_000 {
        offset -= 86_400_000;
    } else if offset < -12 * 3_600_000 {
        offset += 86_400_000;
    }
    offset
}

fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(0))
}

/// What the pointer is over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Hit {
    #[default]
    None,
    Timeline,
    Card(usize),
    CardButton(usize, ButtonKind),
    ResultButton(usize, ButtonKind),
    CloseResults,
    Browse,
    Find,
    FindHandles,
}

/// Rectangles of the view, in DIPs.
#[derive(Clone, Copy, Debug, Default)]
struct Layout {
    title: Rect,
    rows: [Rect; 5],
    graph_left: f32,
    graph_right: f32,
    axis: Rect,
    findings_header: Rect,
    findings_body: Rect,
    details_header: Rect,
    details_body: Rect,
    who_bar: Rect,
    who_label: Rect,
    drop_zone: Rect,
    handles: Rect,
    browse: Rect,
    port_label: Rect,
    port: Rect,
    find: Rect,
    close: Rect,
}

/// Widths of controls that depend on the font and the language.
#[derive(Clone, Copy, Debug)]
struct Widths {
    who_label: f32,
    handles: f32,
    browse: f32,
    port_label: f32,
    /// The full hint of the search field.
    cue: f32,
    cue_short: f32,
    find: f32,
    show: f32,
    end: f32,
    close: f32,
}

impl Default for Widths {
    fn default() -> Self {
        Self {
            who_label: 98.0,
            handles: 96.0,
            browse: 84.0,
            port_label: 32.0,
            cue: 0.0,
            cue_short: 0.0,
            find: 56.0,
            show: 56.0,
            end: 76.0,
            close: 64.0,
        }
    }
}

/// One line of the UI Automation tree: a finding or a "who uses" result.
#[derive(Clone, Debug)]
pub(crate) struct UiaDiagItem {
    pub name: String,
    pub help: String,
    pub rect: Rect,
    pub selected: bool,
    pub offscreen: bool,
    pub show: Option<Rect>,
    pub end: Option<Rect>,
    /// The end button closes a handle (handle search) instead of ending a task.
    pub close_handle: bool,
}

pub struct DiagnosisView {
    history: SharedHistory,
    snapshot: Option<Arc<Snapshot>>,
    findings: Vec<Finding>,
    selected: Option<u64>,
    cursor: Cursor,
    who: Option<WhoState>,
    bounds: Rect,
    layout: Layout,
    widths: Widths,
    hover: Hit,
    pointer: Option<Point>,
    dragging: bool,
    findings_scroll: f32,
    details_scroll: f32,
    badges: Badges,
}

impl DiagnosisView {
    /// Factor from the stored share of the machine to the CPU of a process as displayed.
    fn cpu_scale(&self, context: &PaintContext<'_>) -> f64 {
        self.snapshot.as_ref().map_or(1.0, |snapshot| {
            f64::from(snapshot.cpu_scale(context.cpu_per_core))
        })
    }

    pub fn new(history: SharedHistory) -> Self {
        Self {
            history,
            snapshot: None,
            findings: Vec::new(),
            selected: None,
            cursor: Cursor::default(),
            who: None,
            bounds: Rect::default(),
            layout: Layout::default(),
            widths: Widths::default(),
            hover: Hit::None,
            pointer: None,
            dragging: false,
            findings_scroll: 0.0,
            details_scroll: 0.0,
            badges: Badges::default(),
        }
    }

    pub fn measure_controls(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        let pad = 24.0;
        // Room after the text for its info badge (4 DIP gap and 14 DIP circle).
        let who_label = gfx.measure(language.get(Key::WhoUses), TextStyle::Header)? + 8.0 + 18.0;
        let port_label = gfx.measure(language.get(Key::WhoPort), TextStyle::Body)?;
        let mut button =
            |key| -> Result<f32> { Ok(gfx.measure(language.get(key), TextStyle::Body)? + pad) };
        self.widths = Widths {
            who_label,
            handles: button(Key::HandlesFind)?,
            browse: button(Key::Browse)?,
            port_label,
            cue: button(Key::HandlesFieldCue)? - pad,
            cue_short: button(Key::HandlesFieldCueShort)? - pad,
            find: button(Key::WhoFind)?,
            show: button(Key::DiagShow)?,
            end: button(Key::DiagEndTask)?.max(button(Key::HandlesCloseAction)?),
            close: button(Key::WhoClose)?.max(button(Key::Cancel)?),
        };
        Ok(())
    }

    /// Replaces the findings with the engine's current list.
    pub fn set_findings(&mut self, findings: &[Finding]) {
        if self.findings.as_slice() == findings {
            return;
        }
        self.findings = findings.to_vec();
        if self
            .selected
            .is_some_and(|id| !self.findings.iter().any(|f| f.id == id))
        {
            self.selected = None;
        }
        self.clamp_scrolls();
    }

    pub(crate) fn set_who(&mut self, state: Option<WhoState>) {
        self.who = state;
        self.details_scroll = 0.0;
        self.clamp_scrolls();
    }

    #[cfg(test)]
    pub(crate) fn has_who(&self) -> bool {
        self.who.is_some()
    }

    /// Where the port field goes.
    pub(crate) fn port_rect(&self) -> Rect {
        self.layout.port
    }

    /// The hint of the search field: the full one when it fits, a shorter one in a narrow window.
    pub(crate) fn drop_cue(&self) -> Option<Key> {
        // The edit keeps a margin on both sides of its text.
        let room = self.layout.drop_zone.width() - 2.0 * CUE_MARGIN;
        if self.widths.cue <= room {
            Some(Key::HandlesFieldCue)
        } else if self.widths.cue_short <= room {
            Some(Key::HandlesFieldCueShort)
        } else {
            None
        }
    }

    /// Where the file / handle search text field goes.
    pub(crate) fn drop_rect(&self) -> Rect {
        self.layout.drop_zone
    }

    /// Takes a closed handle out of the results.
    pub(crate) fn remove_handle_row(&mut self, key: ProcessKey, handle: u64) {
        if let Some(WhoState::Rows { rows, .. }) = &mut self.who {
            rows.retain(|row| {
                !(row.key == Some(key) && row.handle.map(|target| target.handle) == Some(handle))
            });
        }
        self.clamp_scrolls();
    }

    /// The results are a running handle search (the close button cancels it).
    pub(crate) fn is_scanning(&self) -> bool {
        matches!(self.who, Some(WhoState::Scanning { .. }))
    }

    /// The height of the note above the results.
    fn note_height(&self) -> f32 {
        match &self.who {
            Some(WhoState::Rows { note: Some(_), .. }) => NOTE_HEIGHT,
            _ => 0.0,
        }
    }

    /// The process the selected finding is about.
    pub(crate) fn selected_process(&self) -> Option<ProcessKey> {
        let id = self.selected?;
        let finding = self.findings.iter().find(|f| f.id == id)?;
        if finding.ended.is_some() {
            return None;
        }
        diagnosis_text::finding_process(&finding.kind)
    }

    /// The sample under the cursor, if there is any history.
    fn cursor_seq(&self, history: &SystemHistory) -> Option<u64> {
        let last = history.last_seq()?;
        Some(self.cursor.resolve(history.first_seq(), last))
    }

    #[cfg(test)]
    pub(crate) fn cursor_is_live(&self) -> bool {
        self.cursor.is_live()
    }

    /// Time and CPU at the cursor, for accessibility.
    pub(crate) fn cursor_summary(&self, context: &PaintContext<'_>) -> String {
        let history = self.history.borrow();
        let Some(seq) = self.cursor_seq(&history) else {
            return context.language.get(Key::DiagWaiting).to_owned();
        };
        let time = history
            .time_ms(seq)
            .map_or_else(String::new, |ms| local_clock(ms, true));
        let rows = RowContext::new(self.snapshot.as_deref());
        let cpu = rows
            .value(&history, TimelineRow::Cpu, seq)
            .map_or_else(String::new, |value| {
                format!(
                    ", {} {}",
                    context.language.get(Key::Cpu),
                    context.numbers.total_percent(f64::from(value))
                )
            });
        format!("{time}{cpu}")
    }

    pub(crate) fn timeline_rect(&self) -> Rect {
        let l = &self.layout;
        Rect::new(
            self.bounds.left + 5.0,
            self.bounds.top + 2.0,
            self.bounds.right - 5.0,
            l.axis.bottom + 2.0,
        )
    }

    pub(crate) fn findings_rect(&self) -> Rect {
        let l = &self.layout;
        Rect::new(
            l.findings_header.left,
            l.findings_header.top,
            l.findings_body.right,
            l.findings_body.bottom,
        )
    }

    pub(crate) fn details_rect(&self) -> Rect {
        let l = &self.layout;
        Rect::new(
            l.details_header.left + 3.0,
            l.details_header.top,
            l.details_body.right - 5.0,
            l.details_body.bottom - 6.0,
        )
    }

    /// The part of the details card that content may fill: the card inset by 8 DIP at the bottom.
    fn details_view(&self) -> Rect {
        let body = self.layout.details_body;
        Rect::new(
            body.left,
            body.top,
            body.right,
            (self.details_rect().bottom - 8.0).max(body.top),
        )
    }

    /// The part of the findings list that cards may fill: it ends with the details card.
    fn findings_view(&self) -> Rect {
        let body = self.layout.findings_body;
        Rect::new(
            body.left,
            body.top,
            body.right,
            (self.details_rect().bottom).max(body.top),
        )
    }

    pub(crate) fn browse_rect(&self) -> Rect {
        self.layout.browse
    }

    pub(crate) fn find_rect(&self) -> Rect {
        self.layout.find
    }

    // --- findings geometry ------------------------------------------------------------

    fn card_rect(&self, index: usize) -> Rect {
        let body = self.layout.findings_body;
        let top = body.top + index as f32 * CARD_HEIGHT - self.findings_scroll;
        Rect::new(body.left, top, body.right, top + CARD_HEIGHT)
    }

    fn card_button(&self, index: usize, kind: ButtonKind) -> Option<Rect> {
        let finding = self.findings.get(index)?;
        if finding.ended.is_some() || diagnosis_text::finding_process(&finding.kind).is_none() {
            return None;
        }
        let card = self.card_rect(index);
        let top = card.bottom - 10.0 - BUTTON_HEIGHT;
        let left = card.left + CARD_TEXT_LEFT;
        Some(match kind {
            ButtonKind::Show => Rect::new(left, top, left + self.widths.show, top + BUTTON_HEIGHT),
            ButtonKind::End => {
                let left = left + self.widths.show + BUTTON_GAP;
                Rect::new(left, top, left + self.widths.end, top + BUTTON_HEIGHT)
            }
        })
    }

    fn findings_content_height(&self) -> f32 {
        self.findings.len() as f32 * CARD_HEIGHT
    }

    // --- details geometry -------------------------------------------------------------

    fn result_rows(&self) -> &[WhoRow] {
        match &self.who {
            Some(WhoState::Rows { rows, .. }) => rows,
            _ => &[],
        }
    }

    fn result_rect(&self, index: usize) -> Rect {
        let body = self.layout.details_body;
        let top =
            body.top + self.note_height() + index as f32 * RESULT_HEIGHT - self.details_scroll;
        Rect::new(body.left, top, body.right, top + RESULT_HEIGHT)
    }

    fn result_button(&self, index: usize, kind: ButtonKind) -> Option<Rect> {
        self.result_rows().get(index)?.key?;
        let row = self.result_rect(index);
        let top = row.top + (RESULT_HEIGHT - BUTTON_HEIGHT) / 2.0;
        let end_left = row.right - PAD - self.widths.end;
        Some(match kind {
            ButtonKind::End => Rect::new(
                end_left,
                top,
                end_left + self.widths.end,
                top + BUTTON_HEIGHT,
            ),
            ButtonKind::Show => {
                let left = end_left - BUTTON_GAP - self.widths.show;
                Rect::new(left, top, left + self.widths.show, top + BUTTON_HEIGHT)
            }
        })
    }

    fn details_content_height(&self) -> f32 {
        match &self.who {
            Some(WhoState::Rows { rows, .. }) => {
                self.note_height() + rows.len() as f32 * RESULT_HEIGHT
            }
            _ => 0.0,
        }
    }

    fn clamp_scrolls(&mut self) {
        let max = |content: f32, view: f32| (content - view).max(0.0);
        self.findings_scroll = self.findings_scroll.clamp(
            0.0,
            max(
                self.findings_content_height(),
                self.findings_view().height(),
            ),
        );
        self.details_scroll = self.details_scroll.clamp(
            0.0,
            max(self.details_content_height(), self.details_view().height()),
        );
    }

    fn ensure_card_visible(&mut self, index: usize) {
        let body = self.findings_view();
        let top = index as f32 * CARD_HEIGHT;
        if top < self.findings_scroll {
            self.findings_scroll = top;
        } else if top + CARD_HEIGHT > self.findings_scroll + body.height() {
            self.findings_scroll = top + CARD_HEIGHT - body.height();
        }
        self.clamp_scrolls();
    }

    // --- hit testing ------------------------------------------------------------------

    fn hit(&self, point: Point) -> Hit {
        let l = &self.layout;
        if Rect::new(l.graph_left, l.rows[0].top, l.graph_right, l.rows[4].bottom).contains(point) {
            return Hit::Timeline;
        }
        if l.browse.contains(point) {
            return Hit::Browse;
        }
        if l.find.contains(point) {
            return Hit::Find;
        }
        if l.handles.contains(point) {
            return Hit::FindHandles;
        }
        if self.who.is_some() && l.close.contains(point) {
            return Hit::CloseResults;
        }
        if l.findings_body.contains(point) {
            for index in 0..self.findings.len() {
                let card = self.card_rect(index);
                if !card.contains(point) {
                    continue;
                }
                for kind in [ButtonKind::Show, ButtonKind::End] {
                    if self
                        .card_button(index, kind)
                        .is_some_and(|r| r.contains(point))
                    {
                        return Hit::CardButton(index, kind);
                    }
                }
                return Hit::Card(index);
            }
        }
        if l.details_body.contains(point) {
            for index in 0..self.result_rows().len() {
                for kind in [ButtonKind::Show, ButtonKind::End] {
                    if self
                        .result_button(index, kind)
                        .is_some_and(|r| r.contains(point) && l.details_body.contains(point))
                    {
                        return Hit::ResultButton(index, kind);
                    }
                }
            }
        }
        Hit::None
    }

    // --- cursor -----------------------------------------------------------------------

    /// Where the clock of the cursor (and its "live" note) is drawn.
    fn live_rect(&self) -> Rect {
        let title = self.layout.title;
        Rect::new(title.right - 220.0, title.top, title.right, title.bottom)
    }

    fn axis(&self, history: &SystemHistory) -> Option<Axis> {
        let first = history.time_ms(history.first_seq())?;
        let last = history.time_ms(history.last_seq()?)?;
        Some(Axis::new(first, last))
    }

    fn move_cursor_to_x(&mut self, x: f32) -> bool {
        let before = self.cursor;
        {
            let history = self.history.borrow();
            let (Some(axis), Some(last)) = (self.axis(&history), history.last_seq()) else {
                return false;
            };
            let width = self.layout.graph_right - self.layout.graph_left;
            let time = axis.time_at(x - self.layout.graph_left, width);
            if let Some(seq) = history.seq_at_time(time) {
                self.cursor.set(seq, last);
            }
        }
        before != self.cursor
    }

    fn step_cursor(&mut self, delta: i64) -> bool {
        let before = self.cursor;
        {
            let history = self.history.borrow();
            let Some(last) = history.last_seq() else {
                return false;
            };
            self.cursor.step(delta, history.first_seq(), last);
        }
        before != self.cursor
    }

    /// Moves the cursor to the sample at which `finding` started, when that is still
    /// inside the history.
    fn jump_to_start(&mut self, finding: &Finding) -> bool {
        let before = self.cursor;
        {
            let history = self.history.borrow();
            let Some(last) = history.last_seq() else {
                return false;
            };
            let started = unix_ms(finding.started);
            let oldest = history.time_ms(history.first_seq()).unwrap_or(u64::MAX);
            if started + START_TOLERANCE_MS >= oldest
                && let Some(seq) = history.seq_at_time(started)
            {
                self.cursor.set(seq, last);
            }
        }
        before != self.cursor
    }

    fn select(&mut self, index: usize) -> bool {
        let Some(finding) = self.findings.get(index).cloned() else {
            return false;
        };
        let changed_selection = self.selected != Some(finding.id);
        self.selected = Some(finding.id);
        self.ensure_card_visible(index);
        let moved = self.jump_to_start(&finding);
        changed_selection || moved
    }

    fn select_relative(&mut self, delta: isize) -> bool {
        if self.findings.is_empty() {
            return false;
        }
        let current = self
            .selected
            .and_then(|id| self.findings.iter().position(|f| f.id == id));
        let next = match current {
            Some(index) => index
                .saturating_add_signed(delta)
                .min(self.findings.len() - 1),
            None if delta < 0 => self.findings.len() - 1,
            None => 0,
        };
        self.select(next)
    }

    /// Selects finding `index` (as a click would).
    pub(crate) fn select_finding(&mut self, index: usize) -> bool {
        self.select(index)
    }

    pub(crate) fn finding_command(&self, index: usize, kind: ButtonKind) -> Option<Command> {
        self.card_button(index, kind)?;
        self.button_command(index, kind)
    }

    pub(crate) fn result_button_command(&self, index: usize, kind: ButtonKind) -> Option<Command> {
        self.result_command(index, kind)
    }

    fn button_command(&self, index: usize, kind: ButtonKind) -> Option<Command> {
        let key = diagnosis_text::finding_process(&self.findings.get(index)?.kind)?;
        Some(match kind {
            ButtonKind::Show => Command::ShowProcess(key),
            ButtonKind::End => Command::EndProcessTask(key),
        })
    }

    fn result_command(&self, index: usize, kind: ButtonKind) -> Option<Command> {
        let row = self.result_rows().get(index)?;
        let key = row.key?;
        Some(match kind {
            ButtonKind::Show => Command::ShowProcess(key),
            ButtonKind::End => match row.handle {
                Some(handle) => Command::CloseHandle(key, handle),
                None => Command::EndProcessTask(key),
            },
        })
    }

    fn scroll(&mut self, delta: i16) -> Response {
        let step = -(f32::from(delta) / WHEEL_DELTA) * SCROLL_STEP;
        let over_details = self
            .pointer
            .is_some_and(|p| self.layout.details_body.contains(p));
        let before = (self.findings_scroll, self.details_scroll);
        if over_details {
            self.details_scroll += step;
        } else if self
            .pointer
            .is_some_and(|p| self.layout.findings_body.contains(p))
        {
            self.findings_scroll += step;
        }
        self.clamp_scrolls();
        if before == (self.findings_scroll, self.details_scroll) {
            Response::default()
        } else {
            Response::changed()
        }
    }

    // --- UI Automation ----------------------------------------------------------------

    pub(crate) fn uia_findings(&self, context: &PaintContext<'_>) -> Vec<UiaDiagItem> {
        let now = SystemTime::now();
        let body = self.findings_view();
        self.findings
            .iter()
            .enumerate()
            .map(|(index, finding)| {
                let copy =
                    diagnosis_text::finding_copy(finding, now, context.language, context.numbers);
                let rect = crate::uia::clip_rect(self.card_rect(index), body);
                let help = match diagnosis_text::finding_title_help(&finding.kind) {
                    Some((_, explanation)) => {
                        format!("{} {}", copy.help, context.language.get(explanation))
                    }
                    None => copy.help,
                };
                UiaDiagItem {
                    name: copy.title,
                    help,
                    offscreen: rect.height() <= 0.0,
                    rect,
                    selected: self.selected == Some(finding.id),
                    show: self
                        .card_button(index, ButtonKind::Show)
                        .map(|r| crate::uia::clip_rect(r, body)),
                    end: self
                        .card_button(index, ButtonKind::End)
                        .map(|r| crate::uia::clip_rect(r, body)),
                    close_handle: false,
                }
            })
            .collect()
    }

    pub(crate) fn uia_results(&self) -> Vec<UiaDiagItem> {
        let body = self.details_view();
        self.result_rows()
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let rect = crate::uia::clip_rect(self.result_rect(index), body);
                UiaDiagItem {
                    name: format!("{} ({})", row.name, row.pid),
                    help: row.detail.clone(),
                    offscreen: rect.height() <= 0.0,
                    rect,
                    selected: false,
                    show: self
                        .result_button(index, ButtonKind::Show)
                        .map(|r| crate::uia::clip_rect(r, body)),
                    end: self
                        .result_button(index, ButtonKind::End)
                        .map(|r| crate::uia::clip_rect(r, body)),
                    close_handle: row.handle.is_some(),
                }
            })
            .collect()
    }

    /// The text of the pane at the cursor, for accessibility.
    pub(crate) fn uia_details_text(&self, context: &PaintContext<'_>) -> String {
        if let Some(state) = &self.who {
            return who_header(state, context.language);
        }
        let history = self.history.borrow();
        let Some(seq) = self.cursor_seq(&history) else {
            return String::new();
        };
        let cpu_scale = self.cpu_scale(context);
        let mut text = String::new();
        for metric in ProcessMetric::ALL {
            let entries = history.top_at(seq, metric);
            if entries.is_empty() {
                continue;
            }
            let label = context.language.get(metric_label(metric));
            let list: Vec<String> = entries
                .iter()
                .take(BLOCK_ROWS)
                .map(|entry| {
                    format!(
                        "{} {}",
                        entry.name,
                        entry_value(metric, entry.value, context.numbers, cpu_scale)
                    )
                })
                .collect();
            if !text.is_empty() {
                text.push_str("; ");
            }
            text.push_str(&format!("{label}: {}", list.join(", ")));
        }
        text
    }
}

fn metric_label(metric: ProcessMetric) -> Key {
    match metric {
        ProcessMetric::Cpu => Key::Cpu,
        ProcessMetric::Memory => Key::Memory,
        ProcessMetric::Io => Key::DiskIo,
        ProcessMetric::Gpu => Key::Gpu,
    }
}

/// Formats a quantized top-list value (see [`ProcessMetric`]).
pub(crate) fn entry_value(
    metric: ProcessMetric,
    value: u32,
    numbers: &NumberFormat,
    cpu_scale: f64,
) -> String {
    match metric {
        ProcessMetric::Cpu => numbers.percent(f64::from(value) / 100.0 * cpu_scale),
        ProcessMetric::Gpu => numbers.percent(f64::from(value) / 100.0),
        ProcessMetric::Memory => numbers.memory(u64::from(value) * 1024),
        ProcessMetric::Io => numbers.rate(f64::from(value) * 1024.0),
    }
}

/// The first word of `text` and what follows it.
fn next_word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    if text.is_empty() {
        return None;
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    Some((&text[..end], &text[end..]))
}

fn who_header(state: &WhoState, language: Language) -> String {
    let target = match state {
        WhoState::Searching { target }
        | WhoState::Scanning { target, .. }
        | WhoState::Rows { target, .. }
        | WhoState::Message { target, .. } => target,
    };
    diagnosis_text::fill(language.get(Key::WhoResultsFor), &[("target", target)])
}

/// Device names that make up the system rows of the timeline.
struct RowContext<'a> {
    memory_total: u64,
    disks: Vec<&'a str>,
    networks: Vec<&'a str>,
    gpus: Vec<&'a str>,
}

impl<'a> RowContext<'a> {
    fn new(snapshot: Option<&'a Snapshot>) -> Self {
        let Some(snapshot) = snapshot else {
            return Self {
                memory_total: 0,
                disks: Vec::new(),
                networks: Vec::new(),
                gpus: Vec::new(),
            };
        };
        let system = &snapshot.system;
        Self {
            memory_total: system.memory.physical_total,
            disks: system.disks.iter().map(|d| d.name.as_ref()).collect(),
            networks: system.network.iter().map(|n| n.name.as_ref()).collect(),
            gpus: system.gpus.iter().map(|g| g.name.as_ref()).collect(),
        }
    }

    /// Percent for CPU, memory, disk and GPU; bytes per second for the network.
    fn value(&self, history: &SystemHistory, row: TimelineRow, seq: u64) -> Option<f32> {
        use crate::history::from_centi_percent;
        match row {
            TimelineRow::Cpu => history.cpu_total().get_at(seq).map(from_centi_percent),
            TimelineRow::Memory => {
                let used = history.memory_used().get_at(seq)?;
                (self.memory_total > 0)
                    .then(|| (used as f64 / self.memory_total as f64 * 100.0) as f32)
            }
            TimelineRow::Disk => self
                .disks
                .iter()
                .filter_map(|name| history.disk(name)?.active_percent.get_at(seq))
                .max()
                .map(from_centi_percent),
            TimelineRow::Network => {
                let mut any = false;
                let mut total = 0.0_f32;
                for name in &self.networks {
                    if let Some(net) = history.network(name) {
                        total += net.sent_bytes_per_sec.get_at(seq).unwrap_or(0.0)
                            + net.received_bytes_per_sec.get_at(seq).unwrap_or(0.0);
                        any = true;
                    }
                }
                any.then_some(total)
            }
            TimelineRow::Gpu => self
                .gpus
                .iter()
                .filter_map(|name| history.gpu(name)?.utilization_percent.get_at(seq))
                .max()
                .map(from_centi_percent),
        }
    }

    fn value_text(&self, row: TimelineRow, value: f32, numbers: &NumberFormat) -> String {
        match row {
            TimelineRow::Network => numbers.rate(f64::from(value)),
            _ => numbers.total_percent(f64::from(value)),
        }
    }
}

// --- painting -------------------------------------------------------------------------

fn button(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    rect: Rect,
    label: &str,
    hovered: bool,
    accent: bool,
) -> Result<()> {
    let theme = context.theme;
    gfx.button(rect, hovered);
    if accent {
        gfx.outline(rect, 8.0, theme.accent);
    }
    gfx.text(label, rect, TextStyle::Center, theme.text)
}

/// A round-looking dot of `size` DIPs, filled or hollow.
fn dot(
    gfx: &mut Graphics,
    x: f32,
    y: f32,
    color: Color,
    background: Color,
    hollow: bool,
) -> Result<()> {
    let circle = Rect::new(x, y, x + 8.0, y + 8.0);
    gfx.round(circle, 4.0, color, 1.0);
    if hollow {
        gfx.round(circle.expand(-1.5), 2.5, background, 1.0);
    }
    Ok(())
}

impl DiagnosisView {
    fn paint_timeline(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        history: &SystemHistory,
    ) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let l = &self.layout;
        let axis = self.axis(history);
        let seq = self.cursor_seq(history);

        // Title: what the graphs cover, and the instant of the cursor.
        let span_minutes = axis.map_or(1, |a| (a.span_ms / 60_000).max(1));
        let title = format!(
            "{} ({})",
            lang.get(Key::DiagTimeline),
            diagnosis_text::fill(
                lang.get(Key::DiagLastMinutes),
                &[("count", &span_minutes.to_string())]
            )
        );
        gfx.text(&title, l.title, TextStyle::Section, theme.text)?;
        self.badges.paint(
            gfx,
            context,
            l.title,
            &title,
            TextStyle::Section,
            (Key::DiagTimeline, Key::HelpDiagTimeline),
        )?;
        let Some((axis, seq)) = axis.zip(seq) else {
            return gfx.text(
                lang.get(Key::DiagWaiting),
                Rect::new(l.graph_left, l.rows[0].top, l.graph_right, l.rows[4].bottom),
                TextStyle::Center,
                theme.secondary,
            );
        };
        let cursor_ms = history.time_ms(seq).unwrap_or(axis.end_ms());
        let live = if self.cursor.is_live() {
            format!(
                "{}  ·  {}",
                local_clock(cursor_ms, true),
                lang.get(Key::DiagLive)
            )
        } else {
            local_clock(cursor_ms, true)
        };
        gfx.text(&live, self.live_rect(), TextStyle::Numeric, theme.text)?;

        let rows = RowContext::new(self.snapshot.as_deref());
        let width = l.graph_right - l.graph_left;
        let columns = width.max(1.0) as usize;
        let first_seq = history.first_seq();
        let last_seq = history.last_seq().unwrap_or(0);
        let start_seq = history
            .seq_at_time(axis.start_ms)
            .unwrap_or(first_seq)
            .max(first_seq);
        let mut buckets = vec![f32::NAN; columns];
        let mut points: Vec<Point> = Vec::with_capacity(columns);
        for (index, row) in TimelineRow::ALL.into_iter().enumerate() {
            let rect = l.rows[index];
            let graph = Rect::new(l.graph_left, rect.top, l.graph_right, rect.bottom);
            gfx.fill(graph, theme.surface)?;
            gfx.fill(
                Rect::new(
                    graph.left,
                    graph.bottom - context.dpi.hairline(),
                    graph.right,
                    graph.bottom,
                ),
                theme.border,
            )?;
            // Label and value at the cursor.
            let (label_rect, value_rect) = if rect.height() < COMPACT_ROW {
                (
                    Rect::new(rect.left, rect.top, rect.left + COMPACT_LABEL, rect.bottom),
                    Rect::new(
                        rect.left + COMPACT_LABEL,
                        rect.top,
                        l.graph_left - 8.0,
                        rect.bottom,
                    ),
                )
            } else {
                (
                    Rect::new(
                        rect.left,
                        rect.top + 2.0,
                        l.graph_left - 8.0,
                        rect.top + 18.0,
                    ),
                    Rect::new(
                        rect.left,
                        rect.top + 18.0,
                        l.graph_left - 8.0,
                        rect.bottom - 2.0,
                    ),
                )
            };
            gfx.text(
                lang.get(row.label()),
                label_rect,
                TextStyle::Body,
                theme.text,
            )?;
            let at_cursor = rows.value(history, row, seq).map_or_else(
                || lang.get(Key::Unavailable).to_owned(),
                |v| rows.value_text(row, v, context.numbers),
            );
            gfx.text(&at_cursor, value_rect, TextStyle::Numeric, theme.secondary)?;

            let samples = (start_seq..=last_seq)
                .filter_map(|s| Some((history.time_ms(s)?, rows.value(history, row, s)?)));
            // The network row scales to its busiest moment; the others are percentages.
            let scale = if row == TimelineRow::Network {
                let peak = (start_seq..=last_seq)
                    .filter_map(|s| rows.value(history, row, s))
                    .fold(0.0_f32, f32::max);
                peak.max(MIN_NETWORK_SCALE)
            } else {
                100.0
            };
            fill_columns(&mut buckets, axis, samples, GAP_MS);
            let inner = Rect::new(graph.left, graph.top + 3.0, graph.right, graph.bottom - 2.0);
            let color = row.color(theme);
            let mut run_start = 0;
            while run_start < columns {
                if buckets[run_start].is_nan() {
                    run_start += 1;
                    continue;
                }
                let mut run_end = run_start;
                while run_end + 1 < columns && !buckets[run_end + 1].is_nan() {
                    run_end += 1;
                }
                points.clear();
                for (column, value) in buckets.iter().enumerate().take(run_end + 1).skip(run_start)
                {
                    let level = (value / scale).clamp(0.0, 1.0);
                    points.push(Point {
                        x: graph.left + column as f32 + 0.5,
                        y: inner.bottom - level * inner.height(),
                    });
                }
                if points.len() >= 2 {
                    gfx.polyline_area(inner, &points, inner.bottom, color, 0.30)?;
                    gfx.polyline(inner, &points, 1.0, color)?;
                } else if let Some(point) = points.first() {
                    gfx.fill(
                        Rect::new(point.x - 0.5, point.y, point.x + 0.5, inner.bottom),
                        color,
                    )?;
                }
                run_start = run_end + 1;
            }
        }

        // Time labels.
        let step = tick_step_ms(axis.span_ms);
        let offset = local_offset_ms(axis.end_ms());
        let local_start = axis.start_ms as i64 + offset;
        let mut tick = (local_start / step as i64 + 1) * step as i64 - offset;
        while tick <= axis.end_ms() as i64 {
            let x = l.graph_left + axis.x(tick as u64, width);
            let text = local_clock(tick as u64, step < 60_000);
            let rect = Rect::new(x - 30.0, l.axis.top, x + 30.0, l.axis.bottom);
            if rect.left >= l.graph_left - 8.0 && rect.right <= l.graph_right + 8.0 {
                gfx.fill(
                    Rect::new(x - 0.5, l.rows[4].bottom, x + 0.5, l.rows[4].bottom + 3.0),
                    theme.border,
                )?;
                gfx.text(&text, rect, TextStyle::Center, theme.secondary)?;
            }
            tick += step as i64;
        }

        // The cursor.
        let x = l.graph_left + axis.x(cursor_ms, width);
        gfx.fill(
            Rect::new(x - 0.75, l.rows[0].top, x + 0.75, l.rows[4].bottom),
            theme.accent,
        )
    }

    fn paint_findings(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let l = &self.layout;
        let active = self.findings.iter().filter(|f| f.ended.is_none()).count();
        let header = diagnosis_text::fill(
            lang.get(Key::DiagFindings),
            &[("count", &active.to_string())],
        );
        gfx.text(
            &header,
            Rect::new(
                l.findings_header.left + PAD,
                l.findings_header.top,
                l.findings_header.right,
                l.findings_header.bottom,
            ),
            TextStyle::Section,
            theme.text,
        )?;
        let body = l.findings_body;
        if self.findings.is_empty() {
            return gfx.text(
                lang.get(Key::DiagNoFindings),
                Rect::new(
                    body.left + PAD,
                    body.top,
                    body.right - PAD,
                    (body.top + CARD_HEIGHT).min(self.findings_view().bottom),
                ),
                TextStyle::Body,
                theme.secondary,
            );
        }
        let now = SystemTime::now();
        let view = self.findings_view();
        gfx.clip(view, |gfx| {
            for (index, finding) in self.findings.iter().enumerate() {
                let card = self.card_rect(index);
                // Only the cards that fit completely above the bottom edge are drawn.
                if card.bottom < view.top || card.bottom > view.bottom {
                    continue;
                }
                let selected = self.selected == Some(finding.id);
                let hovered =
                    matches!(self.hover, Hit::Card(i) | Hit::CardButton(i, _) if i == index);
                gfx.card(card.inset(5.0, 2.0));
                if selected || hovered {
                    gfx.highlight(card.inset(1.0, 1.0), selected, selected);
                }
                let FindingCopy { title, help } =
                    diagnosis_text::finding_copy(finding, now, lang, context.numbers);
                let resolved = finding.ended.is_some();
                let dot_color = match finding.severity {
                    Severity::High => theme.warning,
                    _ => theme.accent,
                };
                let background = if selected {
                    theme.selected
                } else {
                    theme.background
                };
                dot(
                    gfx,
                    card.left + PAD,
                    card.top + 14.0,
                    if resolved { theme.secondary } else { dot_color },
                    background,
                    resolved,
                )?;
                let time = unix_ms(finding.ended.unwrap_or(finding.started));
                let since = diagnosis_text::fill(
                    lang.get(if resolved {
                        Key::DiagResolved
                    } else {
                        Key::DiagStarted
                    }),
                    &[("time", &local_clock(time, false))],
                );
                let since_width = 120.0;
                let title_rect = Rect::new(
                    card.left + CARD_TEXT_LEFT,
                    card.top + 6.0,
                    card.right - since_width - PAD - 4.0,
                    card.top + 26.0,
                );
                gfx.text(
                    &title,
                    title_rect,
                    TextStyle::Header,
                    if resolved {
                        theme.secondary
                    } else {
                        theme.text
                    },
                )?;
                if let Some(explained) = diagnosis_text::finding_title_help(&finding.kind) {
                    self.badges.paint(
                        gfx,
                        context,
                        title_rect,
                        &title,
                        TextStyle::Header,
                        explained,
                    )?;
                }
                gfx.text(
                    &since,
                    Rect::new(
                        card.right - since_width - PAD,
                        card.top + 6.0,
                        card.right - PAD,
                        card.top + 26.0,
                    ),
                    TextStyle::Numeric,
                    theme.secondary,
                )?;
                gfx.text(
                    &help,
                    Rect::new(
                        card.left + CARD_TEXT_LEFT,
                        card.top + 26.0,
                        card.right - PAD,
                        card.top + 44.0,
                    ),
                    TextStyle::Body,
                    theme.secondary,
                )?;
                for (kind, key) in [
                    (ButtonKind::Show, Key::DiagShow),
                    (ButtonKind::End, Key::DiagEndTask),
                ] {
                    if let Some(rect) = self.card_button(index, kind) {
                        let hovered = self.hover == Hit::CardButton(index, kind);
                        button(gfx, context, rect, lang.get(key), hovered, false)?;
                    }
                }
            }
            Ok(())
        })
    }

    fn paint_block(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        rect: Rect,
        system_value: Option<String>,
        (metric, entries): (ProcessMetric, &[TopEntry]),
        limit: f32,
    ) -> Result<()> {
        let theme = context.theme;
        let header = Rect::new(rect.left, rect.top, rect.right, rect.top + BLOCK_HEADER);
        // Every line that fits completely above `limit` is drawn; the others are dropped.
        if header.bottom > limit {
            return Ok(());
        }
        gfx.text(
            context.language.get(metric_label(metric)),
            header,
            TextStyle::Section,
            theme.text,
        )?;
        if let Some(value) = system_value {
            gfx.text(&value, header, TextStyle::Numeric, theme.secondary)?;
        }
        gfx.fill(
            Rect::new(
                rect.left,
                header.bottom - context.dpi.hairline(),
                rect.right,
                header.bottom,
            ),
            theme.border,
        )?;
        for (index, entry) in entries.iter().take(BLOCK_ROWS).enumerate() {
            let top = header.bottom + 2.0 + index as f32 * LINE_HEIGHT;
            let line = Rect::new(rect.left, top, rect.right, top + LINE_HEIGHT);
            if line.bottom > limit {
                break;
            }
            let value = entry_value(
                metric,
                entry.value,
                context.numbers,
                self.cpu_scale(context),
            );
            gfx.text(
                &entry.name,
                Rect::new(line.left, line.top, line.right - 72.0, line.bottom),
                TextStyle::Body,
                theme.text,
            )?;
            gfx.text(
                &value,
                Rect::new(line.right - 70.0, line.top, line.right, line.bottom),
                TextStyle::Numeric,
                theme.secondary,
            )?;
        }
        Ok(())
    }

    fn paint_details(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        history: &SystemHistory,
    ) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let l = &self.layout;
        let header = Rect::new(
            l.details_header.left + PAD,
            l.details_header.top,
            l.details_header.right - PAD,
            l.details_header.bottom,
        );
        if let Some(state) = &self.who {
            gfx.text(
                &who_header(state, lang),
                Rect::new(
                    header.left,
                    header.top,
                    header.right - self.widths.close - PAD,
                    header.bottom,
                ),
                TextStyle::Header,
                theme.text,
            )?;
            button(
                gfx,
                context,
                l.close,
                lang.get(if self.is_scanning() {
                    Key::Cancel
                } else {
                    Key::WhoClose
                }),
                self.hover == Hit::CloseResults,
                false,
            )?;
            return self.paint_who(gfx, context, state);
        }
        let Some(seq) = self.cursor_seq(history) else {
            return Ok(());
        };
        let at = history
            .time_ms(seq)
            .map_or_else(String::new, |ms| local_clock(ms, true));
        gfx.text(
            &diagnosis_text::fill(lang.get(Key::DiagAtTime), &[("time", &at)]),
            header,
            TextStyle::Section,
            theme.text,
        )?;
        let body = l.details_body;
        let lists: Vec<(ProcessMetric, Vec<TopEntry>)> = ProcessMetric::ALL
            .into_iter()
            .map(|metric| (metric, history.top_at(seq, metric)))
            .collect();
        if lists.iter().all(|(_, entries)| entries.is_empty()) {
            return gfx.text(
                lang.get(Key::DiagNoProcessData),
                Rect::new(body.left + PAD, body.top, body.right - PAD, body.top + 28.0),
                TextStyle::Body,
                theme.secondary,
            );
        }
        let rows = RowContext::new(self.snapshot.as_deref());
        let show_gpu = self
            .snapshot
            .as_ref()
            .is_none_or(|s| !s.system.gpus.is_empty());
        let width = (body.width() - 3.0 * PAD) / 2.0;
        let block_height = BLOCK_HEADER + 2.0 + BLOCK_ROWS as f32 * LINE_HEIGHT;
        let view = self.details_view();
        gfx.clip(view, |gfx| {
            let mut slot = 0;
            for (metric, entries) in &lists {
                if *metric == ProcessMetric::Gpu && !show_gpu {
                    continue;
                }
                let (column, line) = (slot % 2, slot / 2);
                slot += 1;
                let left = body.left + PAD + column as f32 * (width + PAD);
                let inset = if l.rows[0].height() < COMPACT_ROW {
                    2.0
                } else {
                    4.0
                };
                let top = body.top + inset + line as f32 * (block_height + PAD);
                if top >= view.bottom {
                    continue;
                }
                let row = match metric {
                    ProcessMetric::Cpu => Some(TimelineRow::Cpu),
                    ProcessMetric::Memory => Some(TimelineRow::Memory),
                    ProcessMetric::Io => Some(TimelineRow::Disk),
                    ProcessMetric::Gpu => Some(TimelineRow::Gpu),
                };
                let system_value = row.and_then(|row| {
                    rows.value(history, row, seq)
                        .map(|value| rows.value_text(row, value, context.numbers))
                });
                self.paint_block(
                    gfx,
                    context,
                    Rect::new(left, top, left + width, top + block_height),
                    system_value,
                    (*metric, entries),
                    view.bottom,
                )?;
            }
            Ok(())
        })
    }

    fn paint_who(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        state: &WhoState,
    ) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let body = self.layout.details_body;
        let note = |gfx: &mut Graphics, text: &str| {
            gfx.text(
                text,
                Rect::new(body.left + PAD, body.top, body.right - PAD, body.top + 28.0),
                TextStyle::Body,
                theme.secondary,
            )
        };
        match state {
            WhoState::Searching { .. } => note(gfx, lang.get(Key::WhoSearching)),
            WhoState::Scanning { scanned, total, .. } => {
                if *total == 0 {
                    return note(gfx, lang.get(Key::WhoSearching));
                }
                let numbers = context.numbers;
                let text = lang
                    .get(Key::HandlesScanning)
                    .replace("{done}", &numbers.integer(*scanned))
                    .replace("{total}", &numbers.integer(*total));
                note(gfx, &text)?;
                let track = Rect::new(
                    body.left + PAD,
                    body.top + 32.0,
                    body.right - PAD,
                    body.top + 32.0 + PROGRESS_HEIGHT,
                );
                gfx.fill(track, theme.border)?;
                let fraction = (*scanned as f32 / *total as f32).clamp(0.0, 1.0);
                gfx.fill(
                    Rect::new(
                        track.left,
                        track.top,
                        track.left + track.width() * fraction,
                        track.bottom,
                    ),
                    theme.accent,
                )
            }
            WhoState::Message { message, .. } => note(gfx, lang.get(*message)),
            WhoState::Rows { rows, empty, .. } if rows.is_empty() => note(gfx, lang.get(*empty)),
            WhoState::Rows {
                rows, note: line, ..
            } => gfx.clip(self.details_view(), |gfx| {
                let view = self.details_view();
                if let Some(line) = line {
                    // Two lines at most: the first takes the words that fit.
                    let width = body.width() - 2.0 * PAD;
                    let mut first = String::new();
                    let mut rest = line.as_str();
                    while let Some((word, tail)) = next_word(rest) {
                        let candidate = if first.is_empty() {
                            word.to_owned()
                        } else {
                            format!("{first} {word}")
                        };
                        if !first.is_empty() && gfx.measure(&candidate, TextStyle::Body)? > width {
                            break;
                        }
                        first = candidate;
                        rest = tail;
                    }
                    let top = body.top - self.details_scroll;
                    for (index, text) in [first.as_str(), rest.trim_start()].into_iter().enumerate()
                    {
                        let line_top = top + index as f32 * LINE_HEIGHT + 2.0;
                        if line_top < view.top || line_top + LINE_HEIGHT > view.bottom {
                            continue;
                        }
                        gfx.text(
                            text,
                            Rect::new(
                                body.left + PAD,
                                line_top,
                                body.right - PAD,
                                line_top + LINE_HEIGHT,
                            ),
                            TextStyle::Body,
                            theme.secondary,
                        )?;
                    }
                }
                for (index, row) in rows.iter().enumerate() {
                    let rect = self.result_rect(index);
                    if rect.bottom < view.top || rect.top >= view.bottom {
                        continue;
                    }
                    // Every line that fits completely inside the view is drawn.
                    let fits = |r: Rect| r.top >= view.top && r.bottom <= view.bottom;
                    let buttons_left = self
                        .result_button(index, ButtonKind::Show)
                        .map_or(rect.right - PAD, |r| r.left - BUTTON_GAP);
                    let name = format!("{}  ({})", row.name, row.pid);
                    let name_rect = Rect::new(
                        rect.left + PAD,
                        rect.top + 2.0,
                        buttons_left,
                        rect.top + 17.0,
                    );
                    if fits(name_rect) {
                        gfx.text(&name, name_rect, TextStyle::Header, theme.text)?;
                    }
                    let detail_rect = Rect::new(
                        rect.left + PAD,
                        rect.top + 17.0,
                        buttons_left,
                        rect.bottom - 1.0,
                    );
                    if fits(detail_rect) {
                        gfx.text(&row.detail, detail_rect, TextStyle::Body, theme.secondary)?;
                    }
                    for (kind, key) in [
                        (ButtonKind::Show, Key::DiagShow),
                        (
                            ButtonKind::End,
                            if row.handle.is_some() {
                                Key::HandlesCloseAction
                            } else {
                                Key::DiagEndTask
                            },
                        ),
                    ] {
                        if let Some(button_rect) =
                            self.result_button(index, kind).filter(|r| fits(*r))
                        {
                            let hovered = self.hover == Hit::ResultButton(index, kind);
                            button(gfx, context, button_rect, lang.get(key), hovered, false)?;
                        }
                    }
                    if fits(rect) {
                        gfx.fill(
                            Rect::new(
                                rect.left + PAD,
                                rect.bottom - context.dpi.hairline(),
                                rect.right - PAD,
                                rect.bottom,
                            ),
                            theme.border,
                        )?;
                    }
                }
                Ok(())
            }),
        }
    }

    fn paint_who_bar(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        let lang = context.language;
        let l = &self.layout;
        gfx.card(l.who_bar.inset(5.0, 2.0));
        gfx.text(
            lang.get(Key::WhoUses),
            l.who_label,
            TextStyle::Header,
            theme.text,
        )?;
        self.badges.paint(
            gfx,
            context,
            l.who_label,
            lang.get(Key::WhoUses),
            TextStyle::Header,
            (Key::WhoUses, Key::HelpDiagWhoBar),
        )?;
        gfx.button(l.drop_zone, false);
        let hint = if matches!(self.who, Some(WhoState::Searching { .. })) {
            lang.get(Key::WhoSearching)
        } else {
            lang.get(Key::WhoDrop)
        };
        gfx.text(
            hint,
            l.drop_zone.inset(10.0, 0.0),
            TextStyle::Body,
            theme.secondary,
        )?;
        button(
            gfx,
            context,
            l.handles,
            lang.get(Key::HandlesFind),
            self.hover == Hit::FindHandles,
            false,
        )?;
        button(
            gfx,
            context,
            l.browse,
            lang.get(Key::Browse),
            self.hover == Hit::Browse,
            false,
        )?;
        gfx.text(
            lang.get(Key::WhoPort),
            l.port_label,
            TextStyle::Body,
            theme.text,
        )?;
        gfx.button(l.port, false);
        button(
            gfx,
            context,
            l.find,
            lang.get(Key::WhoFind),
            self.hover == Hit::Find,
            true,
        )
    }
}

impl View for DiagnosisView {
    fn layout(&mut self, bounds: Rect, _dpi: Dpi) {
        let bounds = bounds.inset(EDGE_INSET, 0.0);
        self.bounds = bounds;
        let w = self.widths;
        let left = bounds.left + PAD;
        let right = (bounds.right - PAD).max(left);
        let title = Rect::new(
            left,
            bounds.top + 8.0,
            right,
            bounds.top + 8.0 + TITLE_HEIGHT,
        );
        let rows_top = title.bottom + 2.0;
        // The rows shrink from 36 to 22 DIP when the view is short, which leaves the details
        // card room for its blocks.
        let row_h = ((bounds.height() - 248.0) / 5.0).clamp(MIN_ROW_HEIGHT, ROW_HEIGHT);
        let rows = std::array::from_fn(|i| {
            let top = rows_top + i as f32 * row_h;
            Rect::new(left, top, right, top + row_h)
        });
        // A compact view also trims the axis and the pane headers so the details card keeps
        // room for a block of four lines.
        let (gutter, axis_height, pane_header) = if row_h < COMPACT_ROW {
            (COMPACT_GUTTER, COMPACT_AXIS_HEIGHT, COMPACT_PANE_HEADER)
        } else {
            (GUTTER, AXIS_HEIGHT, PANE_HEADER)
        };
        let graph_left = (left + gutter).min(right);
        let axis = Rect::new(
            graph_left,
            rows[4].bottom,
            right,
            rows[4].bottom + axis_height,
        );

        // The card is the bar inset by 2 DIP, and it ends 4 DIP above the view bottom, which
        // leaves 8 DIP to the status capsule.
        let who_top = (bounds.bottom - WHO_HEIGHT - 2.0).max(axis.bottom + 8.0);
        let who_bar = Rect::new(bounds.left, who_top, bounds.right, who_top + WHO_HEIGHT);
        let body_top = axis.bottom + 10.0;
        let body_bottom = who_top.max(body_top);
        let split = (bounds.left + bounds.width() * SPLIT_FRACTION)
            .min(bounds.right - MIN_DETAILS_WIDTH)
            .max(bounds.left + MIN_FINDINGS_WIDTH.min(bounds.width() / 2.0));
        let findings_header = Rect::new(bounds.left, body_top, split, body_top + pane_header);
        let findings_body = Rect::new(bounds.left, findings_header.bottom, split, body_bottom);
        let details_header = Rect::new(split, body_top, bounds.right, body_top + pane_header);
        let details_body = Rect::new(split, details_header.bottom, bounds.right, body_bottom);

        let centered = |height: f32| who_bar.top + (WHO_HEIGHT - height) / 2.0;
        let field_top = centered(FIELD_HEIGHT);
        let find = Rect::new(right - w.find, field_top, right, field_top + FIELD_HEIGHT);
        let port = Rect::new(
            find.left - 8.0 - PORT_WIDTH,
            field_top,
            find.left - 8.0,
            field_top + FIELD_HEIGHT,
        );
        let port_label = Rect::new(
            port.left - 6.0 - w.port_label,
            field_top,
            port.left - 6.0,
            field_top + FIELD_HEIGHT,
        );
        let browse = Rect::new(
            port_label.left - 16.0 - w.browse,
            field_top,
            port_label.left - 16.0,
            field_top + FIELD_HEIGHT,
        );
        let handles = Rect::new(
            browse.left - 8.0 - w.handles,
            field_top,
            browse.left - 8.0,
            field_top + FIELD_HEIGHT,
        );
        let who_label = Rect::new(
            left,
            field_top,
            left + w.who_label,
            field_top + FIELD_HEIGHT,
        );
        let drop_zone = Rect::new(
            who_label.right + 10.0,
            field_top,
            (handles.left - 8.0).max(who_label.right + 10.0),
            field_top + FIELD_HEIGHT,
        );
        let close_top = details_header.top + (pane_header - BUTTON_HEIGHT) / 2.0;
        let close = Rect::new(
            details_header.right - PAD - w.close,
            close_top,
            details_header.right - PAD,
            close_top + BUTTON_HEIGHT,
        );
        self.layout = Layout {
            title,
            rows,
            graph_left,
            graph_right: right,
            axis,
            findings_header,
            findings_body,
            details_header,
            details_body,
            who_bar,
            who_label,
            drop_zone,
            handles,
            browse,
            port_label,
            port,
            find,
            close,
        };
        self.clamp_scrolls();
    }

    fn help_at(&self, point: Point) -> Option<HelpTarget> {
        if let Some(target) = self.badges.target_at(point) {
            return Some(target);
        }
        let live = self.live_rect();
        if self.cursor.is_live()
            && live.contains(point)
            && self.axis(&self.history.borrow()).is_some()
        {
            return Some(HelpTarget {
                title: Key::DiagLive,
                body: Key::HelpDiagLive,
                anchor: live,
            });
        }
        None
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        self.badges.begin();
        gfx.card(self.timeline_rect());
        gfx.card(self.details_rect());
        let history = self.history.borrow();
        self.paint_timeline(gfx, context, &history)?;
        self.paint_findings(gfx, context)?;
        self.paint_details(gfx, context, &history)?;
        drop(history);
        self.paint_who_bar(gfx, context)
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        match event {
            MouseEvent::Move(point) => {
                self.pointer = Some(point);
                let badge = self.badges.track(Some(point));
                if self.dragging {
                    return if self.move_cursor_to_x(point.x) || badge {
                        Response::changed()
                    } else {
                        Response::default()
                    };
                }
                let hit = self.hit(point);
                if hit != self.hover {
                    self.hover = hit;
                    return Response::changed();
                }
                if badge {
                    return Response::changed();
                }
            }
            MouseEvent::Leave => {
                self.pointer = None;
                if self.badges.track(None) || self.hover != Hit::None {
                    self.hover = Hit::None;
                    return Response::changed();
                }
            }
            MouseEvent::Down(point, _) => {
                self.pointer = Some(point);
                self.badges.track(Some(point));
                match self.hit(point) {
                    Hit::Timeline => {
                        self.dragging = true;
                        self.move_cursor_to_x(point.x);
                        return Response {
                            capture: Capture::Start,
                            ..Response::changed()
                        };
                    }
                    Hit::Card(index) => {
                        self.select(index);
                        return Response::changed();
                    }
                    Hit::CardButton(index, kind) => {
                        self.select(index);
                        return Response {
                            command: self.button_command(index, kind),
                            ..Response::changed()
                        };
                    }
                    Hit::ResultButton(index, kind) => {
                        return Response {
                            command: self.result_command(index, kind),
                            ..Response::default()
                        };
                    }
                    Hit::CloseResults => {
                        self.set_who(None);
                        return Response {
                            command: Some(Command::CloseWhoResults),
                            ..Response::changed()
                        };
                    }
                    Hit::Browse => {
                        return Response {
                            command: Some(Command::BrowseFile),
                            ..Response::default()
                        };
                    }
                    Hit::Find => {
                        return Response {
                            command: Some(Command::QueryPort),
                            ..Response::default()
                        };
                    }
                    Hit::FindHandles => {
                        return Response {
                            command: Some(Command::FindHandles),
                            ..Response::default()
                        };
                    }
                    Hit::None => {}
                }
            }
            MouseEvent::Up(_) | MouseEvent::CaptureLost => {
                if self.dragging {
                    self.dragging = false;
                    return Response {
                        capture: Capture::Release,
                        ..Response::changed()
                    };
                }
            }
            MouseEvent::Wheel {
                delta,
                horizontal: false,
                ..
            } => return self.scroll(delta),
            MouseEvent::DoubleClick(_) | MouseEvent::Wheel { .. } => {}
        }
        Response::default()
    }

    fn key(&mut self, key: Navigation, _modifiers: Modifiers) -> Response {
        let changed = match key {
            Navigation::Left => self.step_cursor(-1),
            Navigation::Right => self.step_cursor(1),
            Navigation::Home => {
                let history = self.history.borrow();
                let before = self.cursor;
                if let Some(last) = history.last_seq() {
                    self.cursor.home(history.first_seq(), last);
                }
                before != self.cursor
            }
            Navigation::End => {
                let before = self.cursor;
                self.cursor.end();
                before != self.cursor
            }
            Navigation::Up => self.select_relative(-1),
            Navigation::Down => self.select_relative(1),
            Navigation::Toggle => {
                if let Some(key) = self.selected_process() {
                    return Response {
                        command: Some(Command::ShowProcess(key)),
                        ..Response::default()
                    };
                }
                false
            }
            Navigation::PageUp | Navigation::PageDown => false,
        };
        if changed {
            Response::changed()
        } else {
            Response::default()
        }
    }

    fn on_snapshot(&mut self, snapshot: Arc<Snapshot>) {
        self.snapshot = Some(snapshot);
    }

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::SystemHistory;
    use rtm_core::{
        diagnostics::FindingKind,
        model::{SamplingMode, SystemStats},
    };
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{Duration, Instant},
    };

    fn history_with(samples: u64, step_ms: u64) -> SharedHistory {
        let history = Rc::new(RefCell::new(SystemHistory::with_capacity(200)));
        for i in 0..samples {
            let snapshot = Snapshot {
                seq: i,
                taken_at: Instant::now(),
                elapsed: Duration::from_millis(step_ms),
                mode: SamplingMode::Full,
                system: SystemStats::default(),
                processes: Vec::new(),
                started: Vec::new(),
                exited: Vec::new(),
            };
            history
                .borrow_mut()
                .push_at(&snapshot, 1_700_000_000_000 + i * step_ms);
        }
        history
    }

    fn view(samples: u64) -> DiagnosisView {
        let mut view = DiagnosisView::new(history_with(samples, 1_000));
        view.layout(Rect::new(0.0, 44.0, 1100.0, 696.0), Dpi::new(96));
        view
    }

    fn finding(id: u64, key: Option<ProcessKey>, started_ms: u64) -> Finding {
        let kind = match key {
            Some(key) => FindingKind::CpuHog {
                key,
                name: Arc::from("busy.exe"),
                percent_of_core: 99.0,
            },
            None => FindingKind::CommitHigh { percent: 93.0 },
        };
        Finding {
            id,
            kind,
            severity: Severity::High,
            started: UNIX_EPOCH + Duration::from_millis(started_ms),
            ended: None,
        }
    }

    #[test]
    fn cursor_follows_live_data_until_moved_and_returns_at_the_newest_sample() {
        let mut cursor = Cursor::default();
        assert!(cursor.is_live());
        assert_eq!(cursor.resolve(10, 50), 50);
        cursor.step(-1, 10, 50);
        assert!(!cursor.is_live());
        assert_eq!(cursor.resolve(10, 50), 49);
        // New samples arrive: the cursor stays on its sample.
        assert_eq!(cursor.resolve(10, 60), 49);
        cursor.step(1, 10, 60);
        assert_eq!(cursor.resolve(10, 60), 50);
        cursor.set(60, 60);
        assert!(cursor.is_live());
        cursor.home(10, 60);
        assert_eq!(cursor.resolve(10, 60), 10);
        cursor.step(-5, 10, 60);
        assert_eq!(cursor.resolve(10, 60), 10);
        // The oldest sample scrolls out of the ring: the cursor clamps to the new oldest.
        assert_eq!(cursor.resolve(25, 80), 25);
        cursor.end();
        assert!(cursor.is_live());
    }

    #[test]
    fn keys_move_the_cursor_one_sample_and_jump_to_the_ends() {
        let mut view = view(100);
        let history = view.history.clone();
        let seq = |view: &DiagnosisView| view.cursor_seq(&history.borrow()).unwrap();
        assert!(view.cursor_is_live());
        assert_eq!(seq(&view), 99);
        assert!(view.key(Navigation::Left, Modifiers::default()).changed);
        assert_eq!(seq(&view), 98);
        assert!(!view.cursor_is_live());
        view.key(Navigation::Home, Modifiers::default());
        assert_eq!(seq(&view), 0);
        assert!(!view.key(Navigation::Left, Modifiers::default()).changed);
        view.key(Navigation::Right, Modifiers::default());
        assert_eq!(seq(&view), 1);
        view.key(Navigation::End, Modifiers::default());
        assert!(view.cursor_is_live());
        assert_eq!(seq(&view), 99);
        assert!(!view.key(Navigation::End, Modifiers::default()).changed);
        // Stepping right from the second to last sample reaches live data again.
        view.key(Navigation::Left, Modifiers::default());
        view.key(Navigation::Right, Modifiers::default());
        assert!(view.cursor_is_live());
    }

    #[test]
    fn clicking_and_dragging_the_timeline_moves_the_cursor_with_capture() {
        let mut view = view(100);
        let history = view.history.clone();
        let l = view.layout;
        let y = l.rows[1].top + 10.0;
        let left = l.graph_left;
        let width = l.graph_right - l.graph_left;
        // 100 samples one second apart span less than a minute, which is stretched over a
        // minute: x maps to time by the minute, and the last sample sits at 99/60 -> right edge.
        let down = view.mouse(MouseEvent::Down(
            Point { x: left + 1.0, y },
            Modifiers::default(),
        ));
        assert_eq!(down.capture, Capture::Start);
        assert!(down.changed);
        assert!(!view.cursor_is_live());
        let seq_a = view.cursor_seq(&history.borrow()).unwrap();
        view.mouse(MouseEvent::Move(Point {
            x: left + width / 2.0,
            y,
        }));
        let seq_b = view.cursor_seq(&history.borrow()).unwrap();
        assert!(seq_b > seq_a);
        let up = view.mouse(MouseEvent::Up(Point {
            x: left + width / 2.0,
            y,
        }));
        assert_eq!(up.capture, Capture::Release);
        // Releasing at the right edge puts the cursor back on live data.
        view.mouse(MouseEvent::Down(
            Point {
                x: left + width - 0.5,
                y,
            },
            Modifiers::default(),
        ));
        view.mouse(MouseEvent::Up(Point { x: left + width, y }));
        assert!(view.cursor_is_live());
    }

    #[test]
    fn findings_select_move_the_cursor_to_their_start_and_offer_buttons() {
        let mut view = view(100);
        let key = ProcessKey {
            pid: 42,
            create_time: 9,
        };
        // Started 30 s before the newest sample (99), inside the history.
        let newest_ms = 1_700_000_000_000 + 99 * 1_000;
        view.set_findings(&[
            finding(1, Some(key), newest_ms - 30_000),
            finding(2, None, newest_ms - 10_000),
            finding(3, Some(key), 1_000),
        ]);
        view.layout(Rect::new(0.0, 44.0, 1100.0, 696.0), Dpi::new(96));
        let history = view.history.clone();
        assert!(view.key(Navigation::Down, Modifiers::default()).changed);
        assert_eq!(view.cursor_seq(&history.borrow()), Some(69));
        assert_eq!(view.selected_process(), Some(key));
        // A system finding has no process and no buttons.
        view.key(Navigation::Down, Modifiers::default());
        assert_eq!(view.selected_process(), None);
        assert!(view.card_button(1, ButtonKind::Show).is_none());
        assert_eq!(view.cursor_seq(&history.borrow()), Some(89));
        // A finding from before the history started leaves the cursor alone.
        view.key(Navigation::Down, Modifiers::default());
        assert_eq!(view.cursor_seq(&history.borrow()), Some(89));
        assert_eq!(view.selected_process(), Some(key));
        // The buttons work by mouse and by key.
        let show = view.card_button(2, ButtonKind::Show).expect("show button");
        let down = view.mouse(MouseEvent::Down(
            Point {
                x: show.left + 2.0,
                y: show.top + 2.0,
            },
            Modifiers::default(),
        ));
        assert_eq!(down.command, Some(Command::ShowProcess(key)));
        let end = view.card_button(2, ButtonKind::End).expect("end button");
        let down = view.mouse(MouseEvent::Down(
            Point {
                x: end.left + 2.0,
                y: end.top + 2.0,
            },
            Modifiers::default(),
        ));
        assert_eq!(down.command, Some(Command::EndProcessTask(key)));
        assert_eq!(
            view.key(Navigation::Toggle, Modifiers::default()).command,
            Some(Command::ShowProcess(key))
        );
        // Up from the first finding stays there; a resolved finding loses its buttons.
        let mut resolved = finding(3, Some(key), 1_000);
        resolved.ended = Some(UNIX_EPOCH);
        view.set_findings(&[resolved]);
        assert!(view.card_button(0, ButtonKind::Show).is_none());
        assert_eq!(view.selected_process(), None);
    }

    #[test]
    fn selection_survives_updates_and_clears_when_the_finding_goes_away() {
        let mut view = view(10);
        view.set_findings(&[finding(7, None, 0), finding(8, None, 0)]);
        view.key(Navigation::Down, Modifiers::default());
        view.key(Navigation::Down, Modifiers::default());
        assert_eq!(view.selected, Some(8));
        view.set_findings(&[finding(8, None, 0)]);
        assert_eq!(view.selected, Some(8));
        view.set_findings(&[finding(9, None, 0)]);
        assert_eq!(view.selected, None);
    }

    #[test]
    fn axis_covers_the_history_between_a_minute_and_an_hour() {
        let young = Axis::new(1_000_000, 1_020_000);
        assert_eq!(young.span_ms, 60_000);
        assert_eq!(young.start_ms, 1_020_000 - 60_000);
        let old = Axis::new(0, 10_000_000);
        assert_eq!(old.span_ms, 3_600_000);
        let axis = Axis::new(0, 600_000);
        assert_eq!(axis.span_ms, 600_000);
        assert_eq!(axis.x(0, 100.0), 0.0);
        assert_eq!(axis.x(600_000, 100.0), 100.0);
        assert_eq!(axis.x(300_000, 100.0), 50.0);
        assert_eq!(axis.x(9_999_999, 100.0), 100.0);
        assert_eq!(axis.time_at(50.0, 100.0), 300_000);
        assert_eq!(axis.time_at(-5.0, 100.0), 0);
        assert_eq!(axis.time_at(500.0, 100.0), 600_000);
    }

    #[test]
    fn columns_keep_spikes_and_show_gaps_honestly() {
        let axis = Axis {
            start_ms: 0,
            span_ms: 100_000,
        };
        let mut out = [0.0_f32; 100];
        // Samples every 5 s up to 30 s, then nothing until 60 s (a gap), then samples again.
        let mut samples: Vec<(u64, f32)> = (0..=6).map(|i| (i * 5_000, 10.0)).collect();
        samples[3].1 = 90.0;
        samples.extend((12..=14).map(|i| (i * 5_000, 20.0)));
        fill_columns(&mut out, axis, samples.into_iter(), GAP_MS);
        // The spike at 15 s is in column 15 (and the span up to the next sample).
        assert_eq!(out[15], 90.0);
        assert_eq!(out[14], 10.0);
        // Contiguous samples fill the columns between them.
        assert_eq!(out[2], 10.0);
        // The last sample before the gap covers only its own column.
        assert_eq!(out[30], 10.0);
        assert!(out[31].is_nan() && out[59].is_nan());
        // After the gap the data resumes, and the last sample covers its own column.
        assert_eq!(out[60], 20.0);
        assert_eq!(out[70], 20.0);
        assert!(out[71].is_nan());
    }

    #[test]
    fn columns_clip_samples_outside_the_axis_and_survive_empty_input() {
        let axis = Axis {
            start_ms: 10_000,
            span_ms: 10_000,
        };
        let mut out = [0.0_f32; 10];
        fill_columns(&mut out, axis, std::iter::empty(), GAP_MS);
        assert!(out.iter().all(|v| v.is_nan()));
        // One sample before the window whose coverage reaches into it, and one after it.
        fill_columns(
            &mut out,
            axis,
            [(8_000, 1.0), (12_000, 2.0), (30_000, 9.0)].into_iter(),
            GAP_MS,
        );
        assert_eq!(out[0], 1.0);
        assert_eq!(out[2], 2.0);
        assert!(out[3].is_nan());
        let mut none: [f32; 0] = [];
        fill_columns(&mut none, axis, [(0, 1.0)].into_iter(), GAP_MS);
    }

    #[test]
    fn ticks_and_clock_text_are_readable() {
        assert_eq!(tick_step_ms(60_000), 10_000);
        assert_eq!(tick_step_ms(600_000), 120_000);
        assert_eq!(tick_step_ms(3_600_000), 600_000);
        assert!(tick_step_ms(60_000 * 600) >= 3_600_000);
        assert_eq!(clock_text(9, 5, None), "09:05");
        assert_eq!(clock_text(14, 32, Some(7)), "14:32:07");
    }

    #[test]
    fn scrolling_stays_inside_the_content() {
        let mut view = view(10);
        let many: Vec<Finding> = (0..30).map(|i| finding(i, None, 0)).collect();
        view.set_findings(&many);
        let body = view.layout.findings_body;
        view.mouse(MouseEvent::Move(Point {
            x: body.left + 20.0,
            y: body.top + 20.0,
        }));
        let wheel = |delta| MouseEvent::Wheel {
            delta,
            horizontal: false,
            lines: None,
        };
        assert!(view.mouse(wheel(-120)).changed);
        assert!(view.findings_scroll > 0.0);
        for _ in 0..200 {
            view.mouse(wheel(-120));
        }
        let max = view.findings_content_height() - view.findings_view().height();
        assert!((view.findings_scroll - max).abs() < 0.01);
        for _ in 0..200 {
            view.mouse(wheel(120));
        }
        assert_eq!(view.findings_scroll, 0.0);
        // Selecting the last finding scrolls it into view.
        for _ in 0..30 {
            view.key(Navigation::Down, Modifiers::default());
        }
        assert!(view.card_rect(29).bottom <= view.findings_view().bottom + 0.01);
    }

    #[test]
    fn who_results_expose_buttons_for_running_processes_only() {
        let mut view = view(10);
        let key = ProcessKey {
            pid: 5,
            create_time: 1,
        };
        view.set_who(Some(WhoState::Rows {
            target: "a.txt".into(),
            rows: vec![
                WhoRow {
                    key: Some(key),
                    pid: 5,
                    name: "five.exe".into(),
                    detail: "x".into(),
                    handle: None,
                },
                WhoRow {
                    key: None,
                    pid: 6,
                    name: "six.exe".into(),
                    detail: "y".into(),
                    handle: Some(rtm_core::handles::HandleTarget {
                        handle: 0x44,
                        ..Default::default()
                    }),
                },
            ],
            empty: Key::WhoNoUsers,
            note: None,
        }));
        assert!(view.has_who());
        assert!(view.result_button(0, ButtonKind::End).is_some());
        assert!(view.result_button(1, ButtonKind::End).is_none());
        let show = view.result_button(0, ButtonKind::Show).unwrap();
        let down = view.mouse(MouseEvent::Down(
            Point {
                x: show.left + 1.0,
                y: show.top + 1.0,
            },
            Modifiers::default(),
        ));
        assert_eq!(down.command, Some(Command::ShowProcess(key)));
        let close = view.layout.close;
        let down = view.mouse(MouseEvent::Down(
            Point {
                x: close.left + 1.0,
                y: close.top + 1.0,
            },
            Modifiers::default(),
        ));
        assert_eq!(down.command, Some(Command::CloseWhoResults));
        assert!(!view.has_who());
    }

    #[test]
    fn the_who_bar_buttons_issue_commands() {
        let mut view = view(10);
        let click = |view: &mut DiagnosisView, rect: Rect| {
            view.mouse(MouseEvent::Down(
                Point {
                    x: rect.left + 2.0,
                    y: rect.top + 2.0,
                },
                Modifiers::default(),
            ))
            .command
        };
        let browse = view.browse_rect();
        let find = view.find_rect();
        assert_eq!(click(&mut view, browse), Some(Command::BrowseFile));
        assert_eq!(click(&mut view, find), Some(Command::QueryPort));
        assert!(view.port_rect().width() > 0.0);
        let handles = view.layout.handles;
        assert_eq!(click(&mut view, handles), Some(Command::FindHandles));
        let field = view.drop_rect();
        assert!(field.width() > 0.0 && field.right <= handles.left);
    }

    #[test]
    fn handle_results_close_handles_and_a_running_search_can_be_cancelled() {
        let mut view = view(10);
        let key = ProcessKey {
            pid: 5,
            create_time: 1,
        };
        view.set_who(Some(WhoState::Scanning {
            target: "x".into(),
            scanned: 10,
            total: 100,
        }));
        assert!(view.is_scanning());
        view.set_who(Some(WhoState::Rows {
            target: "x".into(),
            rows: vec![WhoRow {
                key: Some(key),
                pid: 5,
                name: "five.exe".into(),
                detail: "File · x".into(),
                handle: Some(rtm_core::handles::HandleTarget {
                    handle: 0x44,
                    ..Default::default()
                }),
            }],
            empty: Key::HandlesNone,
            note: Some("3 processes could not be inspected".into()),
        }));
        assert!(!view.is_scanning());
        assert_eq!(
            view.result_command(0, ButtonKind::End),
            Some(Command::CloseHandle(
                key,
                rtm_core::handles::HandleTarget {
                    handle: 0x44,
                    ..Default::default()
                }
            ))
        );
        assert_eq!(
            view.result_command(0, ButtonKind::Show),
            Some(Command::ShowProcess(key))
        );
        // The note takes the first line of the results.
        assert!(view.result_rect(0).top >= view.layout.details_body.top + NOTE_HEIGHT);
        view.remove_handle_row(key, 0x44);
        assert!(view.result_rows().is_empty());
    }

    #[test]
    fn local_time_conversion_is_consistent() {
        let noon_utc = 1_700_000_000_000_u64 / 86_400_000 * 86_400_000 + 12 * 3_600_000;
        let offset = local_offset_ms(noon_utc);
        assert!((-12 * 3_600_000..=14 * 3_600_000).contains(&offset));
        let text = local_clock(noon_utc, true);
        assert_eq!(text.len(), 8, "{text}");
        let expected = ((noon_utc as i64 + offset) % 86_400_000) / 1000;
        let (h, m, s) = (expected / 3600, expected % 3600 / 60, expected % 60);
        assert_eq!(text, format!("{h:02}:{m:02}:{s:02}"));
    }

    #[test]
    fn a_narrow_search_field_gets_the_short_hint() {
        let mut view = view(10);
        view.widths.cue = 1000.0;
        view.widths.cue_short = 50.0;
        view.layout(Rect::new(0.0, 44.0, 1100.0, 696.0), Dpi::new(96));
        assert_eq!(view.drop_cue(), Some(Key::HandlesFieldCueShort));
        view.widths.cue = 50.0;
        assert_eq!(view.drop_cue(), Some(Key::HandlesFieldCue));
        view.widths.cue = 1000.0;
        view.widths.cue_short = 1000.0;
        assert_eq!(view.drop_cue(), None);
    }

    #[test]
    fn the_live_readout_explains_itself_only_while_live() {
        let mut view = view(120);
        let live = view.live_rect();
        let point = Point {
            x: (live.left + live.right) / 2.0,
            y: (live.top + live.bottom) / 2.0,
        };
        assert_eq!(view.help_at(point).map(|t| t.body), Some(Key::HelpDiagLive));
        view.step_cursor(-5);
        assert_eq!(view.help_at(point), None);
    }
}
