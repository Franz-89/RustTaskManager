pub const DEFAULT_WIDTH: i32 = 1100;
pub const DEFAULT_HEIGHT: i32 = 720;
pub const MIN_WIDTH: i32 = 640;
pub const MIN_HEIGHT: i32 = 400;
pub const DEFAULT_DPI: u32 = 96;
pub const TOP: f32 = 48.0;
pub const TOP_PAD: f32 = 12.0;
pub const TAB_PAD: f32 = 16.0;
pub const LENS_PAD: f32 = 3.0;
pub const CARD_RADIUS: f32 = 12.0;
pub const PILL_RADIUS: f32 = 6.0;
pub const PILL_INSET: f32 = 4.0;
pub const FOCUS: f32 = 2.0;
pub const SEGMENT_PAD: f32 = 3.0;
pub const SEARCH_WIDE: f32 = 280.0;
pub const SEARCH_NARROW: f32 = 160.0;
pub const SEARCH_HEIGHT: f32 = 34.0;
pub const SEARCH_LINE_HEIGHT: f32 = 19.0;
pub const MODE_HEIGHT: f32 = 26.0;
pub const MODE_MARGIN: f32 = 8.0;
pub const HEADER: f32 = 28.0;
pub const ROW: f32 = 24.0;
pub const ICON: f32 = 16.0;
pub const ICON_PAD: f32 = 8.0;
pub const ICON_GAP: f32 = 6.0;
pub const INDENT: f32 = 16.0;
pub const CHEVRON: f32 = 10.0;
pub const CELL_PAD: f32 = 8.0;
pub const SELECTION_BAR_PIXELS: i32 = 2;
pub const SCROLL: f32 = 8.0;
pub const SCROLL_HOVER: f32 = 12.0;
pub const STATUS: f32 = 36.0;
pub const SPARKLINE: f32 = 48.0;
pub const BODY_TEXT: f32 = 12.0;
pub const TAB_TEXT: f32 = 13.0;
pub const LARGE_TEXT: f32 = 24.0;
pub const MIN_COLUMN: u16 = 48;
pub const MAX_COLUMN: u16 = 4096;
pub const DEFAULT_MIN_NAME: f32 = 144.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub fn inset(self, x: f32, y: f32) -> Self {
        Self::new(self.left + x, self.top + y, self.right - x, self.bottom - y)
    }

    pub fn expand(self, amount: f32) -> Self {
        self.inset(-amount, -amount)
    }

    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }
    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.left && point.x < self.right && point.y >= self.top && point.y < self.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dpi(u32);

impl Dpi {
    pub fn new(value: u32) -> Self {
        Self(if value == 0 { DEFAULT_DPI } else { value })
    }

    pub fn value(self) -> u32 {
        self.0
    }
    pub fn scale(self) -> f32 {
        self.0 as f32 / DEFAULT_DPI as f32
    }
    pub fn pixels(self, dip: f32) -> i32 {
        (dip * self.scale()).round() as i32
    }
    pub fn dips(self, px: i32) -> f32 {
        px as f32 / self.scale()
    }
    pub fn hairline(self) -> f32 {
        self.dips(1)
    }
}
