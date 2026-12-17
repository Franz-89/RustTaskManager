//! Glass tooltips: a one-shot delay timer, then a floating card next to the hovered target.

use crate::{
    gfx::{Glass, Graphics, TextStyle, info_badge_rect, wrap_lines},
    metrics::{Dpi, Point, Rect},
    strings::Key,
    table::PaintContext,
};
use std::cell::{Cell, RefCell};
use windows_core::Result;

/// Timer id of the one-shot hover delay; killed as soon as it fires.
pub const TOOLTIP_TIMER: usize = 9;
pub const TOOLTIP_DELAY_MS: u32 = 500;

const MAX_WIDTH: f32 = 320.0;
const PAD: f32 = 10.0;
const LINE: f32 = 18.0;
const GAP: f32 = 6.0;
const RADIUS: f32 = 8.0;

/// What a view explains at a point: a title, a body and the rectangle it belongs to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HelpTarget {
    pub title: Key,
    pub body: Key,
    pub anchor: Rect,
}

/// The target a hover may track: none while a mouse button is held (a press or a drag).
pub fn hover_target(target: Option<HelpTarget>, buttons_held: bool) -> Option<HelpTarget> {
    if buttons_held { None } else { target }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooltipAction {
    None,
    StartTimer,
    Hide,
}

#[derive(Default)]
pub struct Tooltip {
    pending: Option<HelpTarget>,
    shown: Option<HelpTarget>,
}

impl Tooltip {
    /// Reports what is under the pointer now.
    pub fn hover(&mut self, target: Option<HelpTarget>) -> TooltipAction {
        let Some(target) = target else {
            if self.pending.is_none() && self.shown.is_none() {
                return TooltipAction::None;
            }
            self.pending = None;
            self.shown = None;
            return TooltipAction::Hide;
        };
        if self.pending == Some(target) || self.shown == Some(target) {
            return TooltipAction::None;
        }
        self.shown = None;
        self.pending = Some(target);
        TooltipAction::StartTimer
    }

    /// The delay elapsed. True when a tooltip is visible now.
    pub fn fire(&mut self) -> bool {
        if let Some(target) = self.pending.take() {
            self.shown = Some(target);
        }
        self.shown.is_some()
    }

    /// Drops everything. True when a visible tooltip went away (a repaint is needed).
    pub fn hide(&mut self) -> bool {
        self.pending = None;
        self.shown.take().is_some()
    }

    pub fn visible(&self) -> Option<HelpTarget> {
        self.shown
    }
}

/// How far past the drawn circle a badge still counts as hovered, in DIPs.
const BADGE_SLOP: f32 = 2.0;

/// The info badges a view painted last, so `help_at` can find them again, and the pointer
/// that decides which one is drawn highlighted.
#[derive(Default)]
pub struct Badges {
    slots: RefCell<Vec<(Rect, HelpTarget)>>,
    pointer: Cell<Option<Point>>,
}

impl Badges {
    /// Forgets the badges of the previous paint. Call it first thing in `paint`.
    pub fn begin(&self) {
        self.slots.borrow_mut().clear();
    }

    /// Registers the badge of a label whose text is `text_width` wide and returns its rectangle.
    /// `None` when the label cell has no room for it.
    pub fn add(
        &self,
        label: Rect,
        text_width: f32,
        dpi: Dpi,
        title: Key,
        body: Key,
    ) -> Option<Rect> {
        let badge = info_badge_rect(label, text_width, dpi);
        if badge.right > label.right {
            return None;
        }
        self.slots.borrow_mut().push((
            badge,
            HelpTarget {
                title,
                body,
                anchor: badge,
            },
        ));
        Some(badge)
    }

    /// Measures `text`, registers the badge after it and draws it.
    pub fn paint(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        label: Rect,
        text: &str,
        style: TextStyle,
        (title, body): (Key, Key),
    ) -> Result<()> {
        let width = gfx.measure(text, style)?;
        if let Some(badge) = self.add(label, width, context.dpi, title, body) {
            gfx.info_badge(badge, self.is_hovered(badge))?;
        }
        Ok(())
    }

    /// Whether the pointer is over `badge`.
    pub fn is_hovered(&self, badge: Rect) -> bool {
        self.pointer
            .get()
            .is_some_and(|point| badge.expand(BADGE_SLOP).contains(point))
    }

    /// The explanation of the badge under `point`.
    pub fn target_at(&self, point: Point) -> Option<HelpTarget> {
        self.slots
            .borrow()
            .iter()
            .find(|(badge, _)| badge.expand(BADGE_SLOP).contains(point))
            .map(|&(_, target)| target)
    }

    /// Follows the pointer. True when another badge (or none) is highlighted now.
    pub fn track(&self, point: Option<Point>) -> bool {
        let over = |point: Option<Point>| point.and_then(|p| self.target_at(p));
        let changed = over(self.pointer.get()) != over(point);
        self.pointer.set(point);
        changed
    }
}

/// Below the anchor; above when there is no room below; shifted to stay inside `bounds`.
pub fn placement(anchor: Rect, size: (f32, f32), bounds: Rect, gap: f32) -> Rect {
    let (width, height) = size;
    let left = anchor.left.min(bounds.right - width).max(bounds.left);
    let below = anchor.bottom + gap;
    let top = if below + height <= bounds.bottom {
        below
    } else {
        let above = anchor.top - gap - height;
        if above >= bounds.top { above } else { below }
    };
    // Taller than both sides allow: stay inside the window at the cost of covering the anchor.
    let top = top.min(bounds.bottom - height).max(bounds.top);
    Rect::new(left, top, left + width, top + height)
}

/// The wrapped title and body of a tooltip, and the width of its widest line.
#[derive(Debug, PartialEq)]
struct TooltipText {
    title: Vec<String>,
    body: Vec<String>,
    widest: f32,
}

impl TooltipText {
    /// Wraps the title and the body to `width`; `measure` gives the width of a line in a style.
    fn wrap(
        title: &str,
        body: &str,
        width: f32,
        mut measure: impl FnMut(&str, TextStyle) -> Result<f32>,
    ) -> Result<Self> {
        let title = wrap_lines(title, width, |s| measure(s, TextStyle::Header))?;
        let body = wrap_lines(body, width, |s| measure(s, TextStyle::Body))?;
        let mut widest = 0.0_f32;
        for line in &title {
            widest = widest.max(measure(line, TextStyle::Header)?);
        }
        for line in &body {
            widest = widest.max(measure(line, TextStyle::Body)?);
        }
        Ok(Self {
            title,
            body,
            widest,
        })
    }

    fn height(&self) -> f32 {
        LINE * (self.title.len() + self.body.len()) as f32 + 2.0 * PAD
    }
}

pub fn paint_tooltip(
    gfx: &mut Graphics,
    context: &PaintContext<'_>,
    target: HelpTarget,
    bounds: Rect,
) -> Result<()> {
    let text_width = MAX_WIDTH - 2.0 * PAD;
    let text = TooltipText::wrap(
        context.language.get(target.title),
        context.language.get(target.body),
        text_width,
        |s, style| gfx.measure(s, style),
    )?;
    let width = (text.widest.min(text_width) + 2.0 * PAD).ceil();
    let rect = placement(target.anchor, (width, text.height()), bounds, GAP);
    let theme = context.theme;
    gfx.glass(rect, RADIUS, Glass::Floating);
    let left = rect.left + PAD;
    let mut y = rect.top + PAD;
    for (lines, style, color) in [
        (&text.title, TextStyle::Header, theme.text),
        (&text.body, TextStyle::Body, theme.secondary),
    ] {
        for line in lines {
            gfx.text(
                line,
                Rect::new(left, y, left + text_width, y + LINE),
                style,
                color,
            )?;
            y += LINE;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::Key;

    fn target(left: f32) -> HelpTarget {
        HelpTarget {
            title: Key::Title,
            body: Key::Title,
            anchor: Rect::new(left, 10.0, left + 40.0, 30.0),
        }
    }

    const BOUNDS: Rect = Rect::new(0.0, 0.0, 800.0, 600.0);

    #[test]
    fn a_held_button_suppresses_the_hover_target() {
        assert_eq!(hover_target(Some(target(0.0)), false), Some(target(0.0)));
        assert_eq!(hover_target(Some(target(0.0)), true), None);
        assert_eq!(hover_target(None, false), None);
    }

    #[test]
    fn hover_new_target_starts_timer() {
        let mut tip = Tooltip::default();
        assert_eq!(tip.hover(Some(target(0.0))), TooltipAction::StartTimer);
        assert_eq!(tip.visible(), None);
    }

    #[test]
    fn same_target_does_not_restart() {
        let mut tip = Tooltip::default();
        tip.hover(Some(target(0.0)));
        assert_eq!(tip.hover(Some(target(0.0))), TooltipAction::None);
        assert!(tip.fire());
        assert_eq!(tip.hover(Some(target(0.0))), TooltipAction::None);
        assert_eq!(tip.hover(Some(target(100.0))), TooltipAction::StartTimer);
        assert_eq!(tip.visible(), None);
    }

    #[test]
    fn leaving_hides() {
        let mut tip = Tooltip::default();
        assert_eq!(tip.hover(None), TooltipAction::None);
        tip.hover(Some(target(0.0)));
        tip.fire();
        assert_eq!(tip.hover(None), TooltipAction::Hide);
        assert_eq!(tip.visible(), None);
        assert!(!tip.hide());
    }

    #[test]
    fn fire_shows_pending_only() {
        let mut tip = Tooltip::default();
        assert!(!tip.fire());
        tip.hover(Some(target(0.0)));
        tip.hover(None);
        assert!(!tip.fire());
        tip.hover(Some(target(0.0)));
        assert!(tip.fire());
        assert_eq!(tip.visible(), Some(target(0.0)));
        assert!(tip.hide());
    }

    #[test]
    fn hide_cancels_pending_and_visible_tooltips() {
        let mut tip = Tooltip::default();
        // Pending only: nothing to repaint, but the target is gone and the timer must not show it.
        tip.hover(Some(target(0.0)));
        assert!(!tip.hide());
        assert!(!tip.fire());
        // Visible: the repaint is requested and a later hover starts the delay again.
        tip.hover(Some(target(0.0)));
        tip.fire();
        assert!(tip.hide());
        assert_eq!(tip.visible(), None);
        assert_eq!(tip.hover(Some(target(0.0))), TooltipAction::StartTimer);
    }

    /// Ten DIPs per character, whatever the style.
    fn ten_per_char(s: &str, _: TextStyle) -> Result<f32> {
        Ok(s.chars().count() as f32 * 10.0)
    }

    #[test]
    fn a_long_title_wraps_and_the_card_grows_to_fit() {
        let short = TooltipText::wrap("Title", "body", 100.0, ten_per_char).unwrap();
        assert_eq!(short.title, ["Title"]);
        assert_eq!(short.height(), LINE * 2.0 + 2.0 * PAD);
        let long = TooltipText::wrap("A very long title", "body", 100.0, ten_per_char).unwrap();
        assert!(long.title.len() > 1);
        assert!(
            long.title
                .iter()
                .all(|line| line.len() as f32 * 10.0 <= 100.0)
        );
        assert_eq!(
            long.height(),
            LINE * (long.title.len() + 1) as f32 + 2.0 * PAD
        );
        assert!(long.height() > short.height());
        assert!(long.widest <= 100.0);
    }

    #[test]
    fn badges_are_found_by_point_and_track_the_pointer() {
        let badges = Badges::default();
        let label = Rect::new(0.0, 0.0, 100.0, 16.0);
        let dpi = Dpi::new(96);
        let badge = badges
            .add(label, 40.0, dpi, Key::Title, Key::Title)
            .expect("fits");
        let centre = Point {
            x: (badge.left + badge.right) / 2.0,
            y: (badge.top + badge.bottom) / 2.0,
        };
        assert_eq!(badges.target_at(centre).map(|t| t.anchor), Some(badge));
        assert_eq!(badges.target_at(Point { x: 5.0, y: 8.0 }), None);
        assert!(badges.track(Some(centre)));
        assert!(!badges.track(Some(centre)));
        assert!(badges.track(None));
        // No room after a long label.
        assert_eq!(badges.add(label, 95.0, dpi, Key::Title, Key::Title), None);
        badges.begin();
        assert_eq!(badges.target_at(centre), None);
    }

    #[test]
    fn placement_prefers_below() {
        let anchor = Rect::new(100.0, 100.0, 140.0, 120.0);
        let r = placement(anchor, (200.0, 50.0), BOUNDS, 6.0);
        assert_eq!((r.left, r.top), (100.0, 126.0));
        assert_eq!((r.width(), r.height()), (200.0, 50.0));
    }

    #[test]
    fn placement_flips_above_at_bottom_edge() {
        let anchor = Rect::new(100.0, 560.0, 140.0, 580.0);
        let r = placement(anchor, (200.0, 50.0), BOUNDS, 6.0);
        assert_eq!(r.top, 504.0);
    }

    #[test]
    fn placement_clamps_vertically_when_nothing_fits() {
        let anchor = Rect::new(100.0, 250.0, 140.0, 270.0);
        let r = placement(
            anchor,
            (200.0, 500.0),
            Rect::new(0.0, 0.0, 800.0, 600.0),
            6.0,
        );
        assert_eq!((r.top, r.bottom), (100.0, 600.0));
        let r = placement(anchor, (200.0, 700.0), BOUNDS, 6.0);
        assert_eq!(r.top, 0.0);
    }

    #[test]
    fn placement_clamps_horizontally() {
        let right = Rect::new(780.0, 100.0, 800.0, 120.0);
        let r = placement(right, (200.0, 50.0), BOUNDS, 6.0);
        assert_eq!((r.left, r.right), (600.0, 800.0));
        let left = Rect::new(-20.0, 100.0, 0.0, 120.0);
        assert_eq!(placement(left, (200.0, 50.0), BOUNDS, 6.0).left, 0.0);
    }
}
