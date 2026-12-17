use crate::{
    metrics::{self, Dpi, Point, Rect},
    theme::{Color, Theme},
};
mod glass;
pub(crate) use glass::{
    Glass, TOGGLE_HEIGHT, TOGGLE_WIDTH, info_badge_rect, wrap_lines, wrap_widths,
};
use rtm_core::model::Icon;
use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{ManuallyDrop, size_of},
    sync::{Arc, Mutex},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, E_FAIL, HWND},
        Graphics::{
            DirectWrite::*,
            Gdi::{
                BitBlt, DIBSECTION, GetCurrentObject, GetDC, GetObjectW, HDC, IntersectClipRect,
                OBJ_BITMAP, ReleaseDC, RestoreDC, SRCCOPY, SaveDC, SetPixelV,
            },
        },
    },
    core::{BOOL, IUnknown, IUnknownImpl, PCWSTR, Ref, Result, implement, w},
};

/// Recorded texts kept between frames; the cache grows to cover a frame's texts when more are
/// shown. A live DirectWrite layout holds about 15 KB of private memory, so only its glyph runs
/// (a few hundred bytes) are kept.
const LAYOUT_CAPACITY: usize = 32;
const VARIABLE_FONT: PCWSTR = w!("Segoe UI Variable Text");
const STANDARD_FONT: PCWSTR = w!("Segoe UI");
/// Symbol fonts, newest first: Windows 11 ships the first, Windows 10 the second.
const ICON_FONTS: [PCWSTR; 2] = [w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets")];
/// Size of a glyph of the icon font, in DIPs.
const ICON_SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum TextStyle {
    Body,
    Numeric,
    Header,
    NumericHeader,
    TabularBody,
    Tab,
    Center,
    Large,
    Section,
    /// A glyph of the system icon font (`Graphics::has_icon_font` tells whether there is one).
    Icon,
}

impl TextStyle {
    const ALL: [Self; 10] = [
        Self::Body,
        Self::Numeric,
        Self::Header,
        Self::NumericHeader,
        Self::TabularBody,
        Self::Tab,
        Self::Center,
        Self::Large,
        Self::Section,
        Self::Icon,
    ];

    fn numeric(self) -> bool {
        matches!(
            self,
            Self::Numeric | Self::NumericHeader | Self::TabularBody | Self::Large
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct LayoutShape {
    width: u32,
    height: u32,
    style: TextStyle,
}

/// One glyph run captured from a DirectWrite layout, replayed without the layout.
struct RecordedRun {
    face: IDWriteFontFace,
    em_size: f32,
    x: f32,
    y: f32,
    mode: DWRITE_MEASURING_MODE,
    sideways: BOOL,
    bidi_level: u32,
    /// First entry of this run in the shared glyph arrays of its [`CachedLayout`].
    first: usize,
    count: usize,
    /// First entry in the shared offset array, when the run has glyph offsets.
    offsets: Option<usize>,
}

/// Glyph runs of a laid-out text. Replaying them draws the same pixels as `Draw` on the layout.
#[derive(Default)]
struct Recording {
    runs: Vec<RecordedRun>,
    indices: Vec<u16>,
    advances: Vec<f32>,
    offsets: Vec<DWRITE_GLYPH_OFFSET>,
}

impl Recording {
    fn take_all(&mut self) -> Self {
        std::mem::take(self)
    }
}

/// How far the ink of a layout extends beyond its layout box, in DIPs (positive = outside).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Overhang {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

struct CachedLayout {
    recording: Recording,
    /// Ink extent relative to the layout box, so `text` knows what a draw can touch.
    overhang: Overhang,
    /// Width of the laid-out text, for measuring.
    width: f32,
    last_use: u64,
}

/// Text renderer that only records the glyph runs DirectWrite would draw, at origin (0, 0).
#[implement(IDWriteTextRenderer)]
struct RunRecorder {
    recording: Arc<Mutex<Recording>>,
    pixels_per_dip: f32,
}

impl IDWritePixelSnapping_Impl for RunRecorder_Impl {
    fn IsPixelSnappingDisabled(&self, _context: *const c_void) -> Result<BOOL> {
        Ok(false.into())
    }

    fn GetCurrentTransform(
        &self,
        _context: *const c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> Result<()> {
        // SAFETY: DirectWrite passes a writable matrix for the duration of the call.
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _context: *const c_void) -> Result<f32> {
        Ok(self.pixels_per_dip)
    }
}

impl IDWriteTextRenderer_Impl for RunRecorder_Impl {
    fn DrawGlyphRun(
        &self,
        _context: *const c_void,
        x: f32,
        y: f32,
        mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        _description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        // SAFETY: The glyph run comes from DirectWrite and stays valid for the call.
        let Some(run) = (unsafe { run.as_ref() }) else {
            return Ok(());
        };
        let Some(face) = run.fontFace.as_ref() else {
            return Ok(());
        };
        let count = run.glyphCount as usize;
        if count == 0 || run.glyphIndices.is_null() || run.glyphAdvances.is_null() {
            return Ok(());
        }
        let Ok(mut recording) = self.recording.lock() else {
            return Err(E_FAIL.into());
        };
        let first = recording.indices.len();
        // SAFETY: A glyph run holds `glyphCount` indices and advances, and the same number of
        // offsets when the pointer is not null; all stay valid for the call.
        let offsets = unsafe {
            recording
                .indices
                .extend_from_slice(std::slice::from_raw_parts(run.glyphIndices, count));
            recording
                .advances
                .extend_from_slice(std::slice::from_raw_parts(run.glyphAdvances, count));
            (!run.glyphOffsets.is_null()).then(|| {
                let start = recording.offsets.len();
                recording
                    .offsets
                    .extend_from_slice(std::slice::from_raw_parts(run.glyphOffsets, count));
                start
            })
        };
        recording.runs.push(RecordedRun {
            face: face.clone(),
            em_size: run.fontEmSize,
            x,
            y,
            mode,
            sideways: run.isSideways,
            bidi_level: run.bidiLevel,
            first,
            count,
            offsets,
        });
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _underline: *const DWRITE_UNDERLINE,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _strikethrough: *const DWRITE_STRIKETHROUGH,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        context: *const c_void,
        x: f32,
        y: f32,
        object: Ref<IDWriteInlineObject>,
        sideways: BOOL,
        right_to_left: BOOL,
        effect: Ref<IUnknown>,
    ) -> Result<()> {
        // The only inline object in use is the ellipsis trimming sign.
        let Some(object) = object.as_ref() else {
            return Ok(());
        };
        let renderer: IDWriteTextRenderer = self.to_interface();
        // SAFETY: The object and context are valid for the callback, and the renderer is this
        // live object.
        unsafe {
            object.Draw(
                Some(context),
                &renderer,
                x,
                y,
                sideways.as_bool(),
                right_to_left.as_bool(),
                effect.as_ref(),
            )
        }
    }
}

struct Text {
    factory: IDWriteFactory,
    family: PCWSTR,
    icon_family: Option<PCWSTR>,
    formats: Vec<IDWriteTextFormat>,
    tabular: IDWriteTypography,
    layouts: HashMap<LayoutShape, HashMap<String, CachedLayout>>,
    layout_count: usize,
    usage: u64,
    frame_start: u64,
    pixels_per_dip: f32,
}

impl Text {
    fn new(pixels_per_dip: f32) -> Result<Self> {
        // SAFETY: DirectWrite creates and owns its factory, collection, and typography
        // objects. The font family is a static NUL-terminated string.
        let (factory, family, icon_family, tabular) = unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            factory.GetSystemFontCollection(&mut fonts, false)?;
            let mut found = Default::default();
            if let Some(fonts) = &fonts {
                fonts.FindFamilyName(VARIABLE_FONT, &mut 0, &mut found)?;
            }
            let family = if found.as_bool() {
                VARIABLE_FONT
            } else {
                STANDARD_FONT
            };
            let mut icon_family = None;
            if let Some(fonts) = &fonts {
                for name in ICON_FONTS {
                    let mut present = Default::default();
                    if fonts.FindFamilyName(name, &mut 0, &mut present).is_ok() && present.as_bool()
                    {
                        icon_family = Some(name);
                        break;
                    }
                }
            }
            let tabular = factory.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            (factory, family, icon_family, tabular)
        };
        let mut text = Self {
            factory,
            family,
            icon_family,
            tabular,
            formats: Vec::new(),
            layouts: HashMap::new(),
            layout_count: 0,
            usage: 0,
            frame_start: 0,
            pixels_per_dip,
        };
        text.rebuild_formats()?;
        Ok(text)
    }

    fn rebuild_formats(&mut self) -> Result<()> {
        self.formats = TextStyle::ALL
            .into_iter()
            .map(|style| {
                let (size, weight) = match style {
                    TextStyle::Header | TextStyle::NumericHeader => {
                        (metrics::BODY_TEXT, DWRITE_FONT_WEIGHT_SEMI_BOLD)
                    }
                    TextStyle::Large => (metrics::LARGE_TEXT, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                    TextStyle::Tab => (metrics::TAB_TEXT, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                    TextStyle::Section => (15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                    TextStyle::Icon => (ICON_SIZE, DWRITE_FONT_WEIGHT_NORMAL),
                    _ => (metrics::BODY_TEXT, DWRITE_FONT_WEIGHT_NORMAL),
                };
                let alignment = if matches!(style, TextStyle::Numeric | TextStyle::NumericHeader) {
                    DWRITE_TEXT_ALIGNMENT_TRAILING
                } else if matches!(style, TextStyle::Center | TextStyle::Icon) {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                };
                // SAFETY: Both strings are static and NUL terminated, and the trimming structure
                // and its sign are valid for the duration of their calls.
                unsafe {
                    let family = match (style, self.icon_family) {
                        (TextStyle::Icon, Some(icons)) => icons,
                        _ => self.family,
                    };
                    let format = self.factory.CreateTextFormat(
                        family,
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!(""),
                    )?;
                    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    format.SetTextAlignment(alignment)?;
                    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    let ellipsis = self.factory.CreateEllipsisTrimmingSign(&format)?;
                    format.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            ..Default::default()
                        },
                        &ellipsis,
                    )?;
                    Ok(format)
                }
            })
            .collect::<Result<_>>()?;
        self.layouts.clear();
        self.layout_count = 0;
        Ok(())
    }

    /// Returns the recorded glyph runs of `text`, laying it out and recording it on a miss.
    fn layout(
        &mut self,
        text: &str,
        width: f32,
        height: f32,
        style: TextStyle,
    ) -> Result<&CachedLayout> {
        self.usage += 1;
        let shape = LayoutShape {
            width: width.to_bits(),
            height: height.to_bits(),
            style,
        };
        let bucket = self.layouts.entry(shape).or_default();
        if !bucket.contains_key(text) {
            let utf16: Vec<_> = text.encode_utf16().collect();
            // SAFETY: DirectWrite copies the string. The typography range covers exactly
            // the provided UTF-16 code units.
            let layout = unsafe {
                let layout = self.factory.CreateTextLayout(
                    &utf16,
                    &self.formats[style as usize],
                    width,
                    height,
                )?;
                if style.numeric() {
                    layout.SetTypography(
                        &self.tabular,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: utf16.len() as u32,
                        },
                    )?;
                }
                layout
            };
            let recording = Arc::new(Mutex::new(Recording::default()));
            let recorder: IDWriteTextRenderer = RunRecorder {
                recording: Arc::clone(&recording),
                pixels_per_dip: self.pixels_per_dip,
            }
            .into();
            let mut size = DWRITE_TEXT_METRICS::default();
            // SAFETY: The recorder ignores the null context and lives through the synchronous
            // Draw call, and the metrics output is writable.
            let ink = unsafe {
                layout.Draw(None, &recorder, 0.0, 0.0)?;
                layout.GetMetrics(&mut size)?;
                layout.GetOverhangMetrics()?
            };
            drop(recorder);
            let mut recording = recording.lock().map_err(|_| E_FAIL)?.take_all();
            recording.runs.shrink_to_fit();
            recording.indices.shrink_to_fit();
            recording.advances.shrink_to_fit();
            recording.offsets.shrink_to_fit();
            bucket.insert(
                text.to_owned(),
                CachedLayout {
                    recording,
                    overhang: Overhang {
                        left: ink.left,
                        top: ink.top,
                        right: ink.right,
                        bottom: ink.bottom,
                    },
                    width: size.width,
                    last_use: self.usage,
                },
            );
            self.layout_count += 1;
        }
        let entry = bucket.get_mut(text).ok_or(E_FAIL)?;
        entry.last_use = self.usage;
        Ok(entry)
    }

    /// Drops the least recently used layouts beyond the capacity. The capacity covers one
    /// frame of layouts plus a small margin, so a large window does not rebuild them every frame.
    fn evict(&mut self) {
        let frame_layouts = (self.usage - self.frame_start) as usize;
        self.frame_start = self.usage;
        let capacity = LAYOUT_CAPACITY.max(frame_layouts + frame_layouts / 8);
        if self.layout_count <= capacity {
            return;
        }
        let mut stamps: Vec<_> = self
            .layouts
            .values()
            .flat_map(|bucket| bucket.values().map(|entry| entry.last_use))
            .collect();
        let cutoff = *stamps.select_nth_unstable(self.layout_count - capacity).1;
        self.layouts.retain(|_, bucket| {
            bucket.retain(|_, entry| entry.last_use >= cutoff);
            !bucket.is_empty()
        });
        self.layout_count = self.layouts.values().map(HashMap::len).sum();
    }
}

/// Pixel rectangle with exclusive right and bottom edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Px {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Px {
    fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

/// Extra pixels around the ink: horizontally for the ClearType spread and glyph snapping,
/// vertically for antialiasing.
const INK_MARGIN_X: i32 = 2;

/// Pixels a text draw can touch: the layout box at (`left`, `top`) DIPs, sized `width` x `height`,
/// grown by its ink `overhang` and a small antialias margin, scaled to pixels.
fn ink_reach(left: f32, top: f32, width: f32, height: f32, overhang: Overhang, scale: f32) -> Px {
    Px {
        left: ((left - overhang.left) * scale).floor() as i32 - INK_MARGIN_X,
        top: ((top - overhang.top) * scale).floor() as i32 - 1,
        right: ((left + width + overhang.right) * scale).ceil() as i32 + INK_MARGIN_X,
        bottom: ((top + height + overhang.bottom) * scale).ceil() as i32 + 1,
    }
}

/// The parts of `reach` outside `clip` as four disjoint rectangles (top, bottom, left, right;
/// empty ones included), so only those pixels need saving around a draw that may overflow.
fn outside_strips(reach: Px, clip: Px) -> [Px; 4] {
    let none = Px {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if reach.is_empty() {
        return [none; 4];
    }
    let inside = reach.intersect(clip);
    if inside.is_empty() {
        return [reach, none, none, none];
    }
    [
        Px {
            bottom: inside.top,
            ..reach
        },
        Px {
            top: inside.bottom,
            ..reach
        },
        Px {
            right: inside.left,
            top: inside.top,
            bottom: inside.bottom,
            ..reach
        },
        Px {
            left: inside.right,
            top: inside.top,
            bottom: inside.bottom,
            ..reach
        },
    ]
}

/// The 32-bit top-down or bottom-up pixel memory behind the DirectWrite bitmap target.
struct Surface {
    bits: *mut u32,
    stride: usize,
    width: i32,
    height: i32,
    bottom_up: bool,
}

impl Surface {
    fn bounds(&self) -> Px {
        Px {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    /// Sets every pixel, including any row padding.
    fn fill(&mut self, value: u32) {
        // SAFETY: `bits` points to `height` rows of `stride` pixels owned by the GDI bitmap.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.stride * self.height as usize) }
            .fill(value);
    }

    /// Appends the pixels of `area` (inside the surface) to `out`, row by row.
    fn copy_out(&mut self, area: Px, out: &mut Vec<u32>) {
        for y in area.top..area.bottom {
            out.extend_from_slice(&self.row(y)[area.left as usize..area.right as usize]);
        }
    }

    /// Writes back pixels saved by [`Self::copy_out`]; returns how many were consumed.
    fn copy_back(&mut self, area: Px, saved: &[u32]) -> usize {
        let width = (area.right - area.left) as usize;
        for (index, y) in (area.top..area.bottom).enumerate() {
            self.row(y)[area.left as usize..area.right as usize]
                .copy_from_slice(&saved[index * width..(index + 1) * width]);
        }
        width * (area.bottom - area.top) as usize
    }

    /// Returns the pixels of row `y`, which must lie inside the surface.
    fn row(&mut self, y: i32) -> &mut [u32] {
        debug_assert!(y >= 0 && y < self.height);
        let index = if self.bottom_up {
            (self.height - 1 - y) as usize
        } else {
            y as usize
        };
        // SAFETY: `bits` points to `height` rows of `stride >= width` pixels owned by the GDI
        // bitmap behind the target, which outlives this surface and is re-read after resizing.
        unsafe {
            std::slice::from_raw_parts_mut(self.bits.add(index * self.stride), self.width as usize)
        }
    }
    /// Exposes the surface pixel memory as a pure [`Canvas`] for the duration of a call.
    fn as_canvas(&mut self) -> Canvas<'_> {
        // SAFETY: `bits` points to `height` rows of `stride >= width` pixels owned by the GDI
        // bitmap behind the target, which outlives the returned borrow.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(self.bits, self.stride * self.height as usize)
        };
        Canvas {
            pixels,
            stride: self.stride,
            width: self.width,
            height: self.height,
            bottom_up: self.bottom_up,
        }
    }
}

/// Pure slice-backed pixel buffer used by graph rasterizers so they can be unit-tested
/// without a Win32 DIB or DirectWrite target.
struct Canvas<'a> {
    pixels: &'a mut [u32],
    stride: usize,
    width: i32,
    height: i32,
    bottom_up: bool,
}

impl Canvas<'_> {
    fn bounds(&self) -> Px {
        Px {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    fn row(&mut self, y: i32) -> &mut [u32] {
        debug_assert!(y >= 0 && y < self.height);
        let index = if self.bottom_up {
            (self.height - 1 - y) as usize
        } else {
            y as usize
        };
        let start = index * self.stride;
        &mut self.pixels[start..start + self.width as usize]
    }

    fn blend_span(&mut self, y: i32, x0: i32, x1: i32, color: u32, alpha: u32) {
        if alpha == 0 || x0 >= x1 {
            return;
        }
        let row = &mut self.row(y)[x0 as usize..x1 as usize];
        if alpha >= 255 {
            row.fill(color);
        } else {
            let (sr, sg, sb) = unpack_rgb(color);
            for dst in row {
                *dst = fast_blend(*dst, sr, sg, sb, alpha);
            }
        }
    }

    fn stroke_rect(&mut self, rect: Px, clip: Px, color: u32) {
        let bounds = clip.intersect(self.bounds());
        if rect.is_empty() || bounds.is_empty() {
            return;
        }
        let x0 = rect.left.max(bounds.left);
        let x1 = rect.right.min(bounds.right);
        if x0 < x1 {
            if rect.top >= bounds.top && rect.top < bounds.bottom {
                self.blend_span(rect.top, x0, x1, color, 255);
            }
            let bottom = rect.bottom - 1;
            if bottom > rect.top && bottom >= bounds.top && bottom < bounds.bottom {
                self.blend_span(bottom, x0, x1, color, 255);
            }
        }
        let y0 = (rect.top + 1).max(bounds.top);
        let y1 = (rect.bottom - 1).min(bounds.bottom);
        if y0 < y1 {
            let left_in = rect.left >= bounds.left && rect.left < bounds.right;
            let right_x = rect.right - 1;
            let right_in = right_x > rect.left && right_x >= bounds.left && right_x < bounds.right;
            for y in y0..y1 {
                let row = self.row(y);
                if left_in {
                    row[rect.left as usize] = color;
                }
                if right_in {
                    row[right_x as usize] = color;
                }
            }
        }
    }

    fn horizontal_grid(&mut self, rect: Px, clip: Px, divisions: usize, color: u32, alpha: u32) {
        if divisions < 2 || alpha == 0 {
            return;
        }
        let visible = rect.intersect(clip).intersect(self.bounds());
        if visible.is_empty() {
            return;
        }
        let span = (rect.bottom - rect.top - 1).max(0) as f32;
        for step in 1..divisions {
            let y = rect.top + (span * step as f32 / divisions as f32).round() as i32;
            if y >= visible.top && y < visible.bottom {
                self.blend_span(y, visible.left, visible.right, color, alpha);
            }
        }
    }

    fn polyline_area(
        &mut self,
        points: &[Point],
        baseline_y: f32,
        clip: Px,
        color: u32,
        alpha: u32,
        top_y: &mut Vec<f32>,
    ) {
        let clip = clip.intersect(self.bounds());
        if points.len() < 2 || clip.is_empty() || alpha == 0 {
            return;
        }
        let (mut min_xf, mut max_xf) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in points {
            min_xf = min_xf.min(p.x);
            max_xf = max_xf.max(p.x);
        }
        let x_min = (min_xf.floor() as i32).max(clip.left);
        let x_max = (max_xf.ceil() as i32).min(clip.right);
        if x_min >= x_max {
            return;
        }
        let cols = (x_max - x_min) as usize;
        top_y.clear();
        top_y.resize(cols, f32::INFINITY);

        for segment in points.windows(2) {
            let (a, b) = if segment[0].x <= segment[1].x {
                (segment[0], segment[1])
            } else {
                (segment[1], segment[0])
            };
            let c0 = (a.x.floor() as i32).max(x_min);
            let c1 = (b.x.floor() as i32 + 1).min(x_max);
            if c0 >= c1 {
                continue;
            }
            let dx = b.x - a.x;
            if dx.abs() < 1e-4 {
                let min_y = a.y.min(b.y);
                for col in c0..c1 {
                    let slot = &mut top_y[(col - x_min) as usize];
                    if min_y < *slot {
                        *slot = min_y;
                    }
                }
            } else {
                let inv_dx = 1.0 / dx;
                let dy = b.y - a.y;
                for col in c0..c1 {
                    let t = ((col as f32 + 0.5 - a.x) * inv_dx).clamp(0.0, 1.0);
                    let y = a.y + dy * t;
                    let slot = &mut top_y[(col - x_min) as usize];
                    if y < *slot {
                        *slot = y;
                    }
                }
            }
        }

        let mut min_y = f32::INFINITY;
        for &y in top_y.iter() {
            if y < min_y {
                min_y = y;
            }
        }
        if !min_y.is_finite() {
            return;
        }
        let y_start = (min_y.floor() as i32).max(clip.top);
        let y_end = (baseline_y.ceil() as i32).min(clip.bottom);
        if y_start >= y_end {
            return;
        }

        let (sr, sg, sb) = unpack_rgb(color);
        for y in y_start..y_end {
            let alpha = (alpha as f32
                * ((baseline_y - y as f32) / (baseline_y - min_y)).clamp(0.0, 1.0))
            .round() as u32;
            let pre_r = sr * alpha + 128;
            let pre_g = sg * alpha + 128;
            let pre_b = sb * alpha + 128;
            let inv_a = 255 - alpha;
            let yf = y as f32;
            let y1f = (y + 1) as f32;
            let row_bottom = y1f.min(baseline_y);
            let full_cov = (row_bottom - yf).clamp(0.0, 1.0);
            let full_row = full_cov >= 0.999;
            let row = &mut self.row(y)[x_min as usize..x_max as usize];
            for (dst, &ty) in row.iter_mut().zip(top_y.iter()) {
                if ty >= row_bottom {
                    continue;
                }
                if full_row && ty <= yf {
                    let d = *dst;
                    let r = {
                        let x = pre_r + ((d >> 16) & 0xff) * inv_a;
                        (x + (x >> 8)) >> 8
                    };
                    let g = {
                        let x = pre_g + ((d >> 8) & 0xff) * inv_a;
                        (x + (x >> 8)) >> 8
                    };
                    let b = {
                        let x = pre_b + (d & 0xff) * inv_a;
                        (x + (x >> 8)) >> 8
                    };
                    *dst = (r << 16) | (g << 8) | b;
                } else {
                    let cov = if ty <= yf {
                        full_cov
                    } else {
                        (row_bottom - ty).clamp(0.0, 1.0)
                    };
                    let eff = (alpha as f32 * cov + 0.5) as u32;
                    if eff > 0 {
                        *dst = fast_blend(*dst, sr, sg, sb, eff);
                    }
                }
            }
        }
    }

    fn polyline(
        &mut self,
        points: &[Point],
        width_px: f32,
        clip: Px,
        color: u32,
        dash_px: Option<(f32, f32)>,
    ) {
        let clip = clip.intersect(self.bounds());
        if points.len() < 2 || clip.is_empty() {
            return;
        }
        let width = width_px.max(1.0);
        let (sr, sg, sb) = unpack_rgb(color);
        let mut dist_along = 0.0_f32;

        for segment in points.windows(2) {
            let (x0, y0) = (segment[0].x, segment[0].y);
            let (x1, y1) = (segment[1].x, segment[1].y);
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len_sq = dx * dx + dy * dy;
            if len_sq < 1e-6 {
                continue;
            }
            let seg_len = len_sq.sqrt();

            // Quick reject outside clip bounds.
            let pad = width + 2.0;
            if x0.max(x1) + pad < clip.left as f32
                || x0.min(x1) - pad > clip.right as f32
                || y0.max(y1) + pad < clip.top as f32
                || y0.min(y1) - pad > clip.bottom as f32
            {
                dist_along += seg_len;
                continue;
            }

            // Step along the major axis using exact 1D interval coverage on the minor axis
            // (generalized Xiaolin Wu): zero sqrt/div in the pixel loop and uniform optical
            // thickness at every angle and DPI scale.
            let steep = dy.abs() > dx.abs();
            let (a0, b0, a1, b1, a_clip0, a_clip1, b_clip0, b_clip1) = if steep {
                (y0, x0, y1, x1, clip.top, clip.bottom, clip.left, clip.right)
            } else {
                (x0, y0, x1, y1, clip.left, clip.right, clip.top, clip.bottom)
            };
            let reversed = a0 > a1;
            let (a_start, b_start, a_end, b_end) = if reversed {
                (a1, b1, a0, b0)
            } else {
                (a0, b0, a1, b1)
            };

            let da = a_end - a_start;
            let slope = (b_end - b_start) / da;
            let step_len = (1.0 + slope * slope).sqrt();
            let half_b = 0.5 * width * step_len;

            let i_start = (a_start.floor() as i32).max(a_clip0);
            let i_end = ((a_end - 1e-5).floor() as i32 + 1).min(a_clip1);
            let mut b = b_start + (i_start as f32 + 0.5 - a_start) * slope;

            for a in i_start..i_end {
                let a_cov = (a_end.min((a + 1) as f32) - a_start.max(a as f32)).clamp(0.0, 1.0);
                if a_cov > 0.0 {
                    let draw = match dash_px {
                        Some((dash, gap)) => {
                            let period = dash + gap;
                            if period > 0.0 {
                                let along = if reversed {
                                    (a_end - (a as f32 + 0.5)).max(0.0) * step_len
                                } else {
                                    ((a as f32 + 0.5) - a_start).max(0.0) * step_len
                                };
                                (dist_along + along) % period <= dash
                            } else {
                                true
                            }
                        }
                        None => true,
                    };
                    if draw {
                        let b_lo = b - half_b;
                        let b_hi = b + half_b;
                        // clip bounds are >= 0, so truncating positive floats avoids libm calls.
                        let p0 = if b_lo <= 0.0 {
                            b_clip0
                        } else {
                            (b_lo as i32).max(b_clip0)
                        };
                        let p1 = if b_hi <= 0.0 {
                            0
                        } else {
                            let f = b_hi as i32;
                            (if b_hi > f as f32 { f + 1 } else { f }).min(b_clip1)
                        };
                        let scale_cov = a_cov * 255.0;
                        if !steep {
                            for py in p0..p1 {
                                let cov = b_hi.min((py + 1) as f32) - b_lo.max(py as f32);
                                let alpha = (cov * scale_cov + 0.5) as u32;
                                if alpha >= 255 {
                                    self.row(py)[a as usize] = color;
                                } else if alpha > 0 {
                                    let row = self.row(py);
                                    row[a as usize] =
                                        fast_blend(row[a as usize], sr, sg, sb, alpha);
                                }
                            }
                        } else if p0 < p1 {
                            let row = self.row(a);
                            for px in p0..p1 {
                                let cov = b_hi.min((px + 1) as f32) - b_lo.max(px as f32);
                                let alpha = (cov * scale_cov + 0.5) as u32;
                                if alpha >= 255 {
                                    row[px as usize] = color;
                                } else if alpha > 0 {
                                    row[px as usize] =
                                        fast_blend(row[px as usize], sr, sg, sb, alpha);
                                }
                            }
                        }
                    }
                }
                b += slope;
            }
            dist_along += seg_len;
        }
    }
}

pub struct Graphics {
    window: HWND,
    target: IDWriteBitmapRenderTarget,
    dc: HDC,
    params: IDWriteRenderingParams,
    surface: Surface,
    clip: Px,
    size: (u32, u32),
    dpi: Dpi,
    text: Text,
    graph_y: Vec<f32>,
    graph_pts: Vec<Point>,
    material: glass::Material,
    origin: i32,
    /// Scratch for the pixels `text` saves outside the clip; reused to avoid allocations.
    text_saved: Vec<u32>,
    pub keyboard_focus: bool,
}

// A band holds the complete top chrome and header, with space for row content.
// The last band always holds the entire status capsule and its shadow.
fn band_height(height: u32, dpi: Dpi) -> u32 {
    height.max(1).min(dpi.pixels(144.0).max(1) as u32)
}

impl Graphics {
    pub(crate) fn new(window: HWND, size: (u32, u32), dpi: Dpi) -> Result<Self> {
        let text = Text::new(dpi.scale())?;
        // SAFETY: The factory is live. The bitmap target owns its memory DC and DIB section,
        // and the rendering parameters are system defaults.
        let (target, params) = unsafe {
            let interop = text.factory.GetGdiInterop()?;
            let target =
                interop.CreateBitmapRenderTarget(None, size.0.max(1), band_height(size.1, dpi))?;
            target.SetPixelsPerDip(dpi.scale())?;
            (target, text.factory.CreateRenderingParams()?)
        };
        // SAFETY: The target is live.
        let dc = unsafe { target.GetMemoryDC() };
        let surface = Self::read_surface(dc)?;
        let clip = surface.bounds();
        Ok(Self {
            window,
            target,
            dc,
            params,
            surface,
            clip,
            size,
            dpi,
            text,
            graph_y: Vec::new(),
            graph_pts: Vec::new(),
            material: glass::Material::default(),
            origin: 0,
            text_saved: Vec::new(),
            keyboard_focus: false,
        })
    }

    fn read_surface(dc: HDC) -> Result<Surface> {
        let mut section = DIBSECTION::default();
        // SAFETY: The memory DC holds the target's DIB section; the buffer is writable and its
        // size is passed to GetObjectW.
        let copied = unsafe {
            GetObjectW(
                GetCurrentObject(dc, OBJ_BITMAP),
                size_of::<DIBSECTION>() as i32,
                Some((&mut section as *mut DIBSECTION).cast()),
            )
        };
        if copied == 0 || section.dsBm.bmBits.is_null() || section.dsBm.bmBitsPixel != 32 {
            return Err(E_FAIL.into());
        }
        let mut surface = Surface {
            bits: section.dsBm.bmBits.cast(),
            stride: section.dsBm.bmWidthBytes as usize / 4,
            width: section.dsBm.bmWidth,
            height: section.dsBm.bmHeight,
            bottom_up: false,
        };
        // The bitmap header is not a reliable orientation indicator for this DIB, so ask GDI
        // where its top-left pixel lands in memory.
        const PROBE: u32 = 0x0003_0201;
        // SAFETY: The DC is live and (0, 0) lies inside every bitmap of at least 1x1 pixel.
        let _ = unsafe { SetPixelV(dc, 0, 0, COLORREF(0x0001_0203)) };
        surface.bottom_up = surface.height > 1
            && surface.row(0)[0] != PROBE
            && surface.row(surface.height - 1)[0] == PROBE;
        Ok(surface)
    }

    pub(crate) fn resize(&mut self, size: (u32, u32), dpi: Dpi) -> Result<()> {
        if size == self.size && dpi == self.dpi {
            return Ok(());
        }
        self.clear_theme_cache();
        self.size = size;
        if dpi != self.dpi {
            self.dpi = dpi;
            // SAFETY: The target is live.
            unsafe { self.target.SetPixelsPerDip(dpi.scale())? };
            self.text.pixels_per_dip = dpi.scale();
            self.text.rebuild_formats()?;
        }
        self.clip = self.surface.bounds();
        Ok(())
    }

    pub(crate) fn clear_theme_cache(&mut self) {
        self.material = glass::Material::default();
    }

    pub(crate) fn glass(&mut self, rect: Rect, radius: f32, style: Glass) {
        let area = self.to_pixels(rect);
        self.material.draw(
            &mut self.surface,
            area,
            self.clip,
            self.dpi.pixels(radius),
            style,
            self.dpi,
        );
    }

    /// Whether the system has a symbol font for `TextStyle::Icon`.
    pub(crate) fn has_icon_font(&self) -> bool {
        self.text.icon_family.is_some()
    }

    pub(crate) fn variable_font(&self) -> bool {
        self.text.family == VARIABLE_FONT
    }

    pub(crate) fn frame(
        &mut self,
        theme: &Theme,
        banded: bool,
        mut paint: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let (width, height) = (self.size.0.max(1), self.size.1.max(1));
        let band = if banded {
            band_height(height, self.dpi)
        } else {
            height
        };
        if (width, band) != (self.surface.width as u32, self.surface.height as u32) {
            // SAFETY: No DIB slice survives Resize. Refresh the surface before drawing.
            unsafe { self.target.Resize(width, band)? };
            self.surface = Self::read_surface(self.dc)?;
        }
        self.material.begin(width, height, *theme);
        // SAFETY: This UI thread owns the live window. ReleaseDC below also runs on errors.
        let dc = unsafe { GetDC(Some(self.window)) };
        if dc.is_invalid() {
            return Err(E_FAIL.into());
        }
        let result = (|| {
            let mut y = 0;
            while y < height {
                let remaining = height - y;
                let rows = if remaining <= band {
                    remaining
                } else {
                    band.min(remaining - self.dpi.pixels(52.0) as u32)
                };
                self.origin = y as i32;
                self.clip = Px {
                    bottom: rows as i32,
                    ..self.surface.bounds()
                };
                self.material
                    .clear_band(&mut self.surface, self.clip, self.origin);
                paint(self)?;
                // SAFETY: Both DCs are live. The source rectangle fits the DIB.
                unsafe {
                    BitBlt(
                        dc,
                        0,
                        self.origin,
                        width as i32,
                        rows as i32,
                        Some(self.dc),
                        0,
                        0,
                        SRCCOPY,
                    )?
                };
                y += rows;
            }
            Ok(())
        })();
        // SAFETY: Balances GetDC above, including failed paint and copy paths.
        unsafe { ReleaseDC(Some(self.window), dc) };
        self.origin = 0;
        self.material.finish();
        self.text.evict();
        result
    }

    pub fn intersects(&self, rect: Rect) -> bool {
        !self.to_pixels(rect).intersect(self.clip).is_empty()
    }

    fn to_pixels(&self, rect: Rect) -> Px {
        let scale = self.dpi.scale();
        Px {
            left: (rect.left * scale).round() as i32,
            top: (rect.top * scale).round() as i32 - self.origin,
            right: (rect.right * scale).round() as i32,
            bottom: (rect.bottom * scale).round() as i32 - self.origin,
        }
    }

    fn blend_rect(&mut self, area: Px, color: u32, alpha: u32) {
        let area = area.intersect(self.clip).intersect(self.surface.bounds());
        if area.is_empty() || alpha == 0 {
            return;
        }
        for y in area.top..area.bottom {
            let row = &mut self.surface.row(y)[area.left as usize..area.right as usize];
            if alpha >= 255 {
                row.fill(color);
            } else {
                for destination in row {
                    *destination = blend(*destination, color, alpha);
                }
            }
        }
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: u32, alpha: u32) {
        if x >= self.clip.left && x < self.clip.right && y >= self.clip.top && y < self.clip.bottom
        {
            let row = self.surface.row(y);
            row[x as usize] = blend(row[x as usize], color, alpha);
        }
    }

    pub fn fill(&mut self, rect: Rect, color: Color) -> Result<()> {
        self.tint(rect, color, 1.0)
    }

    pub fn tint(&mut self, rect: Rect, color: Color, opacity: f32) -> Result<()> {
        if rect.width() == 0.0 || rect.height() == 0.0 || opacity <= 0.0 {
            return Ok(());
        }
        let alpha = (opacity.min(1.0) * 255.0).round() as u32;
        self.blend_rect(self.to_pixels(rect), pixel(color), alpha);
        Ok(())
    }

    /// Draws a 1-pixel border around `rect`, clipped to the current clip rectangle.
    pub fn stroke_rect(&mut self, rect: Rect, color: Color) -> Result<()> {
        let px = self.to_pixels(rect);
        let clip = self.clip;
        self.surface.as_canvas().stroke_rect(px, clip, pixel(color));
        Ok(())
    }

    /// Draws `divisions - 1` evenly spaced interior horizontal 1-pixel grid lines
    /// inside `rect`, clipped to `rect` and the current clip rectangle.
    pub fn horizontal_grid(
        &mut self,
        rect: Rect,
        divisions: usize,
        color: Color,
        opacity: f32,
    ) -> Result<()> {
        if divisions < 2 || opacity <= 0.0 {
            return Ok(());
        }
        let px = self.to_pixels(rect);
        let clip = self.clip;
        let alpha = (opacity.min(1.0) * 255.0).round() as u32;
        self.surface
            .as_canvas()
            .horizontal_grid(px, clip, divisions, pixel(color), alpha);
        Ok(())
    }

    /// Draws an alpha-blended filled area under `points` down to `baseline_y` (in DIPs),
    /// clipped to `clip_rect`.
    pub fn polyline_area(
        &mut self,
        clip_rect: Rect,
        points: &[Point],
        baseline_y: f32,
        color: Color,
        opacity: f32,
    ) -> Result<()> {
        if points.len() < 2 || opacity <= 0.0 || self.material.theme().high_contrast {
            return Ok(());
        }
        let scale = self.dpi.scale();
        let clip = self.clip.intersect(self.to_pixels(clip_rect));
        if clip.is_empty() {
            return Ok(());
        }
        self.graph_pts.clear();
        self.graph_pts.extend(points.iter().map(|p| Point {
            x: p.x * scale,
            y: p.y * scale - self.origin as f32,
        }));
        let alpha = (opacity.min(1.0) * 255.0).round() as u32;
        let mut canvas = self.surface.as_canvas();
        canvas.polyline_area(
            &self.graph_pts,
            baseline_y * scale - self.origin as f32,
            clip,
            pixel(color),
            alpha,
            &mut self.graph_y,
        );
        Ok(())
    }

    /// Draws an anti-aliased polyline through `points` (in DIPs), clipped to `clip_rect`.
    pub fn polyline(
        &mut self,
        clip_rect: Rect,
        points: &[Point],
        width: f32,
        color: Color,
    ) -> Result<()> {
        self.polyline_styled(clip_rect, points, width, color, None)
    }

    /// Draws an anti-aliased dashed polyline through `points` (in DIPs), clipped to `clip_rect`.
    pub fn polyline_dashed(
        &mut self,
        clip_rect: Rect,
        points: &[Point],
        width: f32,
        color: Color,
        dash: f32,
        gap: f32,
    ) -> Result<()> {
        self.polyline_styled(clip_rect, points, width, color, Some((dash, gap)))
    }

    fn polyline_styled(
        &mut self,
        clip_rect: Rect,
        points: &[Point],
        width: f32,
        color: Color,
        dash: Option<(f32, f32)>,
    ) -> Result<()> {
        if points.len() < 2 {
            return Ok(());
        }
        let scale = self.dpi.scale();
        let clip = self.clip.intersect(self.to_pixels(clip_rect));
        if clip.is_empty() {
            return Ok(());
        }
        self.graph_pts.clear();
        self.graph_pts.extend(points.iter().map(|p| Point {
            x: p.x * scale,
            y: p.y * scale - self.origin as f32,
        }));
        let dash_px = dash.map(|(d, g)| ((d * scale).max(1.0), (g * scale).max(1.0)));
        self.surface.as_canvas().polyline(
            &self.graph_pts,
            width * scale,
            clip,
            pixel(color),
            dash_px,
        );
        Ok(())
    }

    pub fn line(&mut self, start: Point, end: Point, width: f32, color: Color) -> Result<()> {
        let scale = self.dpi.scale();
        let thickness = (width * scale).round().max(1.0) as i32;
        let rgb = pixel(color);
        let (x0, y0, x1, y1) = (
            start.x * scale,
            start.y * scale - self.origin as f32,
            end.x * scale,
            end.y * scale - self.origin as f32,
        );
        let (dx, dy) = (x1 - x0, y1 - y0);
        if dx.abs() < 0.01 || dy.abs() < 0.01 {
            let left = x0.min(x1).round() as i32;
            let top = y0.min(y1).round() as i32;
            let area = if dx.abs() < 0.01 {
                Px {
                    left: left - thickness / 2,
                    top,
                    right: left - thickness / 2 + thickness,
                    bottom: y0.max(y1).round() as i32,
                }
            } else {
                Px {
                    left,
                    top: top - thickness / 2,
                    right: x0.max(x1).round() as i32,
                    bottom: top - thickness / 2 + thickness,
                }
            };
            self.blend_rect(area, rgb, 255);
            return Ok(());
        }
        // Xiaolin Wu's antialiased line, repeated side by side for thicker strokes.
        let steep = dy.abs() > dx.abs();
        let (a0, b0, a1, b1) = if steep {
            (y0, x0, y1, x1)
        } else {
            (x0, y0, x1, y1)
        };
        let (a0, b0, a1, b1) = if a0 > a1 {
            (a1, b1, a0, b0)
        } else {
            (a0, b0, a1, b1)
        };
        let gradient = (b1 - b0) / (a1 - a0);
        for a in a0.round() as i32..=a1.round() as i32 {
            let b = b0 + gradient * (a as f32 - a0) - (thickness - 1) as f32 / 2.0;
            let base = b.floor();
            let fraction = ((b - base) * 255.0).round() as u32;
            for offset in 0..thickness {
                let row = base as i32 + offset;
                let (x, y) = if steep { (row, a) } else { (a, row) };
                let (x2, y2) = if steep { (row + 1, a) } else { (a, row + 1) };
                let covered = if offset == 0 { 255 - fraction } else { 255 };
                self.blend_pixel(x, y, rgb, covered);
                if offset == thickness - 1 {
                    self.blend_pixel(x2, y2, rgb, fraction);
                }
            }
        }
        Ok(())
    }

    pub fn clip(&mut self, rect: Rect, paint: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let previous = self.clip;
        let area = previous.intersect(self.to_pixels(rect));
        if area.is_empty() {
            return Ok(());
        }
        self.clip = area;
        // SAFETY: SaveDC/RestoreDC balance on the target's memory DC even if painting fails.
        let saved = unsafe {
            let saved = SaveDC(self.dc);
            let _ = IntersectClipRect(self.dc, area.left, area.top, area.right, area.bottom);
            saved
        };
        let result = paint(self);
        // SAFETY: Balances the SaveDC above.
        unsafe {
            let _ = RestoreDC(self.dc, saved);
        }
        self.clip = previous;
        result
    }

    pub fn text(&mut self, text: &str, rect: Rect, style: TextStyle, color: Color) -> Result<()> {
        if text.is_empty() || rect.width() < 1.0 || rect.height() < 1.0 {
            return Ok(());
        }
        let area = self.clip.intersect(self.to_pixels(rect));
        if area.is_empty() {
            return Ok(());
        }
        // The GDI clip of the memory DC does not stop glyphs from being blended, so the pixels of
        // the strips of the text's real ink outside the clip are saved before drawing and put
        // back after. Text whose ink stays inside the clip pays nothing.
        let entry = self.text.layout(text, rect.width(), rect.height(), style)?;
        let reach = ink_reach(
            rect.left,
            rect.top - self.dpi.dips(self.origin),
            rect.width(),
            rect.height(),
            entry.overhang,
            self.dpi.scale(),
        )
        .intersect(self.surface.bounds());
        let strips = outside_strips(reach, self.clip);
        let mut saved = std::mem::take(&mut self.text_saved);
        saved.clear();
        for strip in strips.iter().filter(|strip| !strip.is_empty()) {
            self.surface.copy_out(*strip, &mut saved);
        }
        let result = Self::draw_runs(
            &self.target,
            &self.params,
            &entry.recording,
            rect,
            self.dpi.dips(self.origin),
            color,
        );
        let mut at = 0;
        for strip in strips.iter().filter(|strip| !strip.is_empty()) {
            at += self.surface.copy_back(*strip, &saved[at..]);
        }
        self.text_saved = saved;
        result
    }

    fn draw_runs(
        target: &IDWriteBitmapRenderTarget,
        params: &IDWriteRenderingParams,
        recording: &Recording,
        rect: Rect,
        origin_dips: f32,
        color: Color,
    ) -> Result<()> {
        let color = COLORREF(color.colorref());
        for run in &recording.runs {
            // SAFETY: The arrays hold `count` entries from `first` (and the offsets from their own
            // start), as recorded, and live in the cache entry for this call. The font face is
            // bitwise-copied into a ManuallyDrop, so no reference is released, and the target and
            // rendering parameters are live COM objects. The memory DC clip does not limit the
            // glyphs; `text` puts back the pixels outside the clip.
            unsafe {
                let glyph_run = DWRITE_GLYPH_RUN {
                    fontFace: ManuallyDrop::new(Some(std::ptr::read(&run.face))),
                    fontEmSize: run.em_size,
                    glyphCount: run.count as u32,
                    glyphIndices: recording.indices.as_ptr().add(run.first),
                    glyphAdvances: recording.advances.as_ptr().add(run.first),
                    glyphOffsets: run
                        .offsets
                        .map_or(std::ptr::null(), |at| recording.offsets.as_ptr().add(at)),
                    isSideways: run.sideways,
                    bidiLevel: run.bidi_level,
                };
                target.DrawGlyphRun(
                    rect.left + run.x,
                    rect.top + run.y - origin_dips,
                    run.mode,
                    &glyph_run,
                    params,
                    color,
                    None,
                )?;
            }
        }
        Ok(())
    }

    pub fn measure(&mut self, text: &str, style: TextStyle) -> Result<f32> {
        let entry = self
            .text
            .layout(text, f32::from(metrics::MAX_COLUMN), metrics::TOP, style)?;
        Ok(entry.width.round())
    }

    pub fn icon(&mut self, icon: &Arc<Icon>, rect: Rect) -> Result<()> {
        let Some(pitch) = icon.width.checked_mul(4) else {
            return Ok(());
        };
        if pitch == 0
            || icon.height == 0
            || (pitch as usize).checked_mul(icon.height as usize) != Some(icon.bgra.len())
        {
            return Ok(());
        }
        let area = self.to_pixels(rect);
        let visible = area.intersect(self.clip).intersect(self.surface.bounds());
        if visible.is_empty() || area.is_empty() {
            return Ok(());
        }
        let (width, height) = (icon.width as usize, icon.height as usize);
        let x_step = width as f32 / (area.right - area.left) as f32;
        let y_step = height as f32 / (area.bottom - area.top) as f32;
        let sample = |x: usize, y: usize| -> [f32; 4] {
            let at = (y * width + x) * 4;
            [
                f32::from(icon.bgra[at]),
                f32::from(icon.bgra[at + 1]),
                f32::from(icon.bgra[at + 2]),
                f32::from(icon.bgra[at + 3]),
            ]
        };
        for y in visible.top..visible.bottom {
            let source_y = ((y - area.top) as f32 + 0.5) * y_step - 0.5;
            let y0 = source_y.floor().clamp(0.0, (height - 1) as f32);
            let y1 = (y0 + 1.0).min((height - 1) as f32);
            let fy = (source_y - y0).clamp(0.0, 1.0);
            let row = &mut self.surface.row(y)[visible.left as usize..visible.right as usize];
            for (offset, destination) in row.iter_mut().enumerate() {
                let x = visible.left + offset as i32;
                let source_x = ((x - area.left) as f32 + 0.5) * x_step - 0.5;
                let x0 = source_x.floor().clamp(0.0, (width - 1) as f32);
                let x1 = (x0 + 1.0).min((width - 1) as f32);
                let fx = (source_x - x0).clamp(0.0, 1.0);
                let (top_left, top_right) = (
                    sample(x0 as usize, y0 as usize),
                    sample(x1 as usize, y0 as usize),
                );
                let (bottom_left, bottom_right) = (
                    sample(x0 as usize, y1 as usize),
                    sample(x1 as usize, y1 as usize),
                );
                let mut mixed = [0.0_f32; 4];
                for channel in 0..4 {
                    let top = top_left[channel] + (top_right[channel] - top_left[channel]) * fx;
                    let bottom =
                        bottom_left[channel] + (bottom_right[channel] - bottom_left[channel]) * fx;
                    mixed[channel] = top + (bottom - top) * fy;
                }
                // The source is premultiplied BGRA: result = source + destination * (1 - alpha).
                let inverse = 1.0 - mixed[3] / 255.0;
                let [db, dg, dr] = [
                    (*destination & 0xff) as f32,
                    ((*destination >> 8) & 0xff) as f32,
                    ((*destination >> 16) & 0xff) as f32,
                ];
                let blue = (mixed[0] + db * inverse).round().min(255.0) as u32;
                let green = (mixed[1] + dg * inverse).round().min(255.0) as u32;
                let red = (mixed[2] + dr * inverse).round().min(255.0) as u32;
                *destination = (red << 16) | (green << 8) | blue;
            }
        }
        Ok(())
    }
}

/// Drawing no longer depends on a graphics device, so nothing can be lost; kept for callers.
pub(crate) fn is_device_lost(_error: &windows_core::Error) -> bool {
    false
}

fn pixel(color: Color) -> u32 {
    let [red, green, blue, _] = color.0.to_be_bytes();
    (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)
}

#[inline]
fn unpack_rgb(color: u32) -> (u32, u32, u32) {
    ((color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff)
}

#[inline]
fn fast_blend(destination: u32, src_r: u32, src_g: u32, src_b: u32, alpha: u32) -> u32 {
    let inv = 255 - alpha;
    let dr = (destination >> 16) & 0xff;
    let dg = (destination >> 8) & 0xff;
    let db = destination & 0xff;
    let r = {
        let x = src_r * alpha + dr * inv + 128;
        (x + (x >> 8)) >> 8
    };
    let g = {
        let x = src_g * alpha + dg * inv + 128;
        (x + (x >> 8)) >> 8
    };
    let b = {
        let x = src_b * alpha + db * inv + 128;
        (x + (x >> 8)) >> 8
    };
    (r << 16) | (g << 8) | b
}

fn blend(destination: u32, source: u32, alpha: u32) -> u32 {
    let (sr, sg, sb) = unpack_rgb(source);
    fast_blend(destination, sr, sg, sb, alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_canvas(pixels: &mut [u32], width: i32, height: i32) -> Canvas<'_> {
        Canvas {
            pixels,
            stride: width as usize,
            width,
            height,
            bottom_up: false,
        }
    }

    #[test]
    fn blends_channels_by_alpha() {
        assert_eq!(blend(0x0000_0000, 0x00ff_ffff, 255), 0x00ff_ffff);
        assert_eq!(blend(0x00ff_ffff, 0x0000_0000, 0), 0x00ff_ffff);
        assert_eq!(blend(0x0000_0000, 0x00ff_8000, 128), 0x0080_4000);
        // Verify fast_blend matches exact integer rounding across full alpha range.
        for alpha in 0..=255 {
            for &(dst, src) in &[
                (0x0012_3456, 0x00fe_dcba),
                (0x00ff_ffff, 0x0000_0000),
                (0x0000_0000, 0x00ff_ffff),
            ] {
                let exact = {
                    let ch = |shift: u32| {
                        let (d, s) = ((dst >> shift) & 0xff, (src >> shift) & 0xff);
                        (s * alpha + d * (255 - alpha) + 127) / 255
                    };
                    (ch(16) << 16) | (ch(8) << 8) | ch(0)
                };
                assert_eq!(blend(dst, src, alpha), exact, "alpha={alpha}");
            }
        }
    }

    #[test]
    fn converts_rgba_colors_to_pixels() {
        assert_eq!(pixel(Color::rgb(0x12_34_56)), 0x0012_3456);
    }

    #[test]
    fn intersects_pixel_rectangles() {
        let a = Px {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        let b = Px {
            left: 5,
            top: 8,
            right: 20,
            bottom: 20,
        };
        let both = a.intersect(b);
        assert_eq!(
            both,
            Px {
                left: 5,
                top: 8,
                right: 10,
                bottom: 10
            }
        );
        assert!(!both.is_empty());
        assert!(
            a.intersect(Px {
                left: 12,
                top: 0,
                right: 20,
                bottom: 5
            })
            .is_empty()
        );
    }

    #[test]
    fn horizontal_grid_draws_interior_lines_clipped_to_rect() {
        let mut pixels = vec![0x0000_0000; 20 * 21];
        let rect = Px {
            left: 2,
            top: 0,
            right: 18,
            bottom: 21,
        };
        let clip = Px {
            left: 4,
            top: 0,
            right: 14,
            bottom: 21,
        };
        let mut canvas = test_canvas(&mut pixels, 20, 21);
        canvas.horizontal_grid(rect, clip, 4, 0x00ff_ffff, 255);

        // Interior lines at y = 5, 10, 15 only within x in 4..14.
        for y in 0..21 {
            let expected_row = matches!(y, 5 | 10 | 15);
            for x in 0..20 {
                let expected = if expected_row && (4..14).contains(&x) {
                    0x00ff_ffff
                } else {
                    0
                };
                assert_eq!(pixels[(y * 20 + x) as usize], expected, "at ({x}, {y})");
            }
        }
    }

    #[test]
    fn polyline_area_fills_under_segments_and_respects_clip() {
        let mut pixels = vec![0x0000_0000; 20 * 20];
        let clip = Px {
            left: 2,
            top: 2,
            right: 18,
            bottom: 16,
        };
        let points = [
            Point { x: 0.0, y: 10.0 },
            Point { x: 10.0, y: 10.0 },
            Point { x: 20.0, y: 10.0 },
        ];
        let mut scratch = Vec::new();
        let mut canvas = test_canvas(&mut pixels, 20, 20);
        canvas.polyline_area(&points, 18.0, clip, 0x0000_ff00, 128, &mut scratch);

        // Above y = 10 is untouched.
        assert_eq!(pixels[9 * 20 + 5], 0);
        // Inside clip and below y = 10 is alpha-blended.
        let expected = blend(0, 0x0000_ff00, 128);
        assert_eq!(pixels[10 * 20 + 5], expected);
        assert_eq!(pixels[15 * 20 + 10], blend(0, 0x0000_ff00, 48));
        // Outside clip (left, right, bottom) stays untouched.
        assert_eq!(pixels[12 * 20 + 1], 0);
        assert_eq!(pixels[12 * 20 + 18], 0);
        assert_eq!(pixels[16 * 20 + 10], 0);
    }

    #[test]
    fn polyline_draws_antialiased_segments_clipped_to_rect() {
        let mut pixels = vec![0x0000_0000; 32 * 32];
        let clip = Px {
            left: 4,
            top: 4,
            right: 28,
            bottom: 28,
        };
        let points = [
            Point { x: 0.0, y: 10.5 },
            Point { x: 16.5, y: 10.5 },
            Point { x: 31.5, y: 25.5 },
        ];
        let mut canvas = test_canvas(&mut pixels, 32, 32);
        canvas.polyline(&points, 1.0, clip, 0x00ff_0000, None);

        // Crisp horizontal segment centered on row 10.
        assert_eq!(pixels[10 * 32 + 10], 0x00ff_0000);
        assert_eq!(pixels[9 * 32 + 10], 0);
        assert_eq!(pixels[11 * 32 + 10], 0);
        // Clipped left/right stay untouched.
        assert_eq!(pixels[10 * 32 + 3], 0);
        assert_eq!(pixels[25 * 32 + 29], 0);
        // Diagonal segment lights pixel centers on the diagonal and has anti-aliased neighbors.
        assert_eq!(pixels[17 * 32 + 23], 0x00ff_0000);
        let neighbor = pixels[18 * 32 + 23] >> 16;
        assert!(
            neighbor > 0 && neighbor < 255,
            "expected partial AA coverage, got {neighbor}"
        );
    }

    #[test]
    fn stroke_rect_and_dashed_polyline_clip_properly() {
        let mut pixels = vec![0x0000_0000; 24 * 12];
        let clip = Px {
            left: 2,
            top: 2,
            right: 22,
            bottom: 10,
        };
        {
            let mut canvas = test_canvas(&mut pixels, 24, 12);
            canvas.stroke_rect(clip, clip, 0x00ff_ffff);
        }
        assert_eq!(pixels[2 * 24 + 2], 0x00ff_ffff);
        assert_eq!(pixels[9 * 24 + 21], 0x00ff_ffff);
        assert_eq!(pixels[5 * 24 + 10], 0);

        let line = [Point { x: 2.0, y: 5.5 }, Point { x: 22.0, y: 5.5 }];
        {
            let mut canvas = test_canvas(&mut pixels, 24, 12);
            canvas.polyline(&line, 1.0, clip, 0x0000_ff00, Some((4.0, 4.0)));
        }
        let lit = (3..21)
            .filter(|&x| pixels[5 * 24 + x] == 0x0000_ff00)
            .count();
        assert!(lit > 4 && lit < 15, "expected dashed pixels, got {lit}");
    }

    #[test]
    fn ink_reach_grows_the_box_by_overhang_and_a_margin() {
        let overhang = Overhang {
            left: 1.0,
            top: 2.0,
            right: 0.5,
            bottom: 0.0,
        };
        let reach = ink_reach(10.0, 20.0, 30.0, 8.0, overhang, 2.0);
        assert_eq!(
            reach,
            Px {
                left: 16,
                top: 35,
                right: 83,
                bottom: 57,
            }
        );
        // No overhang: just the box plus the antialias pixel.
        let plain = ink_reach(10.0, 20.0, 30.0, 8.0, Overhang::default(), 1.0);
        assert_eq!(
            plain,
            Px {
                left: 8,
                top: 19,
                right: 42,
                bottom: 29,
            }
        );
    }

    #[test]
    fn reach_inside_the_clip_needs_no_strips() {
        let clip = Px {
            left: 0,
            top: 0,
            right: 100,
            bottom: 40,
        };
        let reach = ink_reach(10.0, 10.0, 30.0, 10.0, Overhang::default(), 1.0);
        assert!(outside_strips(reach, clip).iter().all(|s| s.is_empty()));
        let crossing = ink_reach(10.0, 10.0, 30.0, 10.0, Overhang::default(), 1.0);
        let tight = Px { top: 12, ..clip };
        assert!(
            outside_strips(crossing, tight)
                .iter()
                .any(|s| !s.is_empty())
        );
    }

    /// Draws text of several shapes through a clip and checks nothing outside the clip changes.
    #[test]
    fn text_never_changes_pixels_outside_the_clip() {
        const SENTINEL: u32 = 0x0012_3456;
        let mut g = Graphics::new(HWND::default(), (240, 80), Dpi::new(96)).unwrap();
        let long = "A very long process name that cannot possibly fit inside its box";
        let cases = [
            // Ellipsis trimming wider than the box, rect inside the clip.
            (
                long,
                TextStyle::Body,
                (30.0, 12.0, 120.0, 30.0),
                (20.0, 5.0, 130.0, 40.0),
            ),
            // Same, rect crossing the clip on every side.
            (
                long,
                TextStyle::Body,
                (10.0, 2.0, 150.0, 45.0),
                (40.0, 10.0, 110.0, 35.0),
            ),
            // Centered and right-aligned, rect crossing the clip.
            (
                "Centered text",
                TextStyle::Center,
                (10.0, 5.0, 150.0, 40.0),
                (50.0, 12.0, 100.0, 30.0),
            ),
            (
                "123,456 KB",
                TextStyle::Numeric,
                (10.0, 5.0, 150.0, 40.0),
                (50.0, 12.0, 100.0, 30.0),
            ),
            // Rect shorter than the line height.
            (
                "Tiny box",
                TextStyle::Center,
                (40.0, 20.0, 110.0, 24.0),
                (45.0, 21.0, 105.0, 23.0),
            ),
            (
                "Large",
                TextStyle::Large,
                (40.0, 15.0, 150.0, 25.0),
                (60.0, 18.0, 120.0, 22.0),
            ),
        ];
        for (index, (text, style, r, c)) in cases.into_iter().enumerate() {
            let rect = Rect {
                left: r.0,
                top: r.1,
                right: r.2,
                bottom: r.3,
            };
            let clip = Rect {
                left: c.0,
                top: c.1,
                right: c.2,
                bottom: c.3,
            };
            g.surface.fill(SENTINEL);
            g.clip(clip, |g| g.text(text, rect, style, Color::rgb(0xff_ff_ff)))
                .unwrap();
            let inside = g.to_pixels(clip);
            let mut changed_inside = 0;
            for y in 0..g.surface.height {
                for x in 0..g.surface.width {
                    let value = g.surface.row(y)[x as usize];
                    let in_clip = x >= inside.left
                        && x < inside.right
                        && y >= inside.top
                        && y < inside.bottom;
                    if in_clip {
                        changed_inside += usize::from(value != SENTINEL);
                    } else {
                        assert_eq!(value, SENTINEL, "case {index}: pixel ({x}, {y}) changed");
                    }
                }
            }
            assert!(changed_inside > 0, "case {index}: nothing was drawn inside");
        }
    }

    #[test]
    fn outside_strips_cover_exactly_the_part_outside_the_clip() {
        let px = |left, top, right, bottom| Px {
            left,
            top,
            right,
            bottom,
        };
        let covered = |reach: Px, clip: Px| -> Vec<(i32, i32)> {
            let mut points = Vec::new();
            for strip in outside_strips(reach, clip) {
                for y in strip.top..strip.bottom.max(strip.top) {
                    for x in strip.left..strip.right.max(strip.left) {
                        points.push((x, y));
                    }
                }
            }
            points.sort_unstable();
            points
        };
        let expected = |reach: Px, clip: Px| -> Vec<(i32, i32)> {
            let mut points = Vec::new();
            for y in reach.top..reach.bottom {
                for x in reach.left..reach.right {
                    let inside =
                        x >= clip.left && x < clip.right && y >= clip.top && y < clip.bottom;
                    if !inside {
                        points.push((x, y));
                    }
                }
            }
            points.sort_unstable();
            points
        };
        let reach = px(10, 10, 30, 20);
        // Inside, each edge crossed, corners, fully outside, and empty.
        for clip in [
            px(0, 0, 100, 100),
            px(15, 0, 100, 100),
            px(0, 0, 25, 100),
            px(0, 12, 100, 100),
            px(0, 0, 100, 15),
            px(15, 12, 25, 15),
            px(25, 15, 100, 100),
            px(40, 40, 50, 50),
            px(0, 0, 0, 0),
        ] {
            assert_eq!(covered(reach, clip), expected(reach, clip), "{clip:?}");
        }
        assert!(covered(reach, px(0, 0, 100, 100)).is_empty());
        assert!(covered(px(5, 5, 5, 9), px(0, 0, 100, 100)).is_empty());
    }

    #[test]
    fn renders_twelve_per_core_graphs_and_sparklines_on_1100x720() {
        let mut pixels = vec![0x00ff_ffff_u32; 1100 * 720];
        let mut scratch = Vec::new();
        // Realistic 60-point and 120-point CPU traces (smooth waves + spikes).
        let make_trace = |n: usize| -> Vec<Point> {
            (0..n)
                .map(|i| {
                    let t = i as f32 * 0.25;
                    let y = 55.0 + 25.0 * t.sin() + 12.0 * (t * 2.7).cos();
                    Point {
                        x: i as f32,
                        y: y.clamp(5.0, 95.0),
                    }
                })
                .collect()
        };
        for count in [60_usize, 120] {
            let points = make_trace(count);
            let mut scaled = vec![Point::default(); count];
            let frames = 50;
            let mut area_ns = 0_u128;
            let mut line_ns = 0_u128;
            let total_start = std::time::Instant::now();
            for _ in 0..frames {
                let mut canvas = test_canvas(&mut pixels, 1100, 720);
                // 7 sparklines (72x48)
                for s in 0..7 {
                    let rect = Px {
                        left: 12,
                        top: 52 + s * 64,
                        right: 84,
                        bottom: 100 + s * 64,
                    };
                    for (dst, src) in scaled.iter_mut().zip(&points) {
                        dst.x = rect.left as f32 + src.x * (72.0 / (count - 1) as f32);
                        dst.y = rect.top as f32 + src.y * (48.0 / 100.0);
                    }
                    let t0 = std::time::Instant::now();
                    canvas.polyline_area(
                        &scaled,
                        rect.bottom as f32,
                        rect,
                        0x0000_67c0,
                        51,
                        &mut scratch,
                    );
                    area_ns += t0.elapsed().as_nanos();
                    let t1 = std::time::Instant::now();
                    canvas.polyline(&scaled, 1.0, rect, 0x0000_67c0, None);
                    line_ns += t1.elapsed().as_nanos();
                    canvas.stroke_rect(rect, rect, 0x00e4_e5e8);
                }
                // 12 per-core graphs (4x3 grid inside 828x480)
                for core in 0..12 {
                    let c = core % 4;
                    let r = core / 4;
                    let rect = Px {
                        left: 256 + c * 207,
                        top: 100 + r * 160,
                        right: 256 + c * 207 + 201,
                        bottom: 100 + r * 160 + 154,
                    };
                    for (dst, src) in scaled.iter_mut().zip(&points) {
                        dst.x = rect.left as f32 + src.x * (201.0 / (count - 1) as f32);
                        dst.y = rect.top as f32 + src.y * (154.0 / 100.0);
                    }
                    canvas.horizontal_grid(rect, rect, 2, 0x00e4_e5e8, 180);
                    let t0 = std::time::Instant::now();
                    canvas.polyline_area(
                        &scaled,
                        rect.bottom as f32,
                        rect,
                        0x0000_67c0,
                        51,
                        &mut scratch,
                    );
                    area_ns += t0.elapsed().as_nanos();
                    let t1 = std::time::Instant::now();
                    canvas.polyline(&scaled, 1.0, rect, 0x0000_67c0, None);
                    line_ns += t1.elapsed().as_nanos();
                    canvas.stroke_rect(rect, rect, 0x00e4_e5e8);
                }
            }
            let total_us = total_start.elapsed().as_micros() / frames;
            eprintln!(
                "12 per-core + 7 sparklines ({count} pts): total={total_us} us/frame (area={} us, line={} us)",
                area_ns / 1000 / frames,
                line_ns / 1000 / frames
            );
        }
        assert!(pixels.iter().any(|&p| p != 0x00ff_ffff));
    }
}
