use crate::{
    metrics::{self, Dpi, Point, Rect},
    theme::Color,
};
use rtm_core::model::Icon;
use std::{collections::HashMap, ffi::c_void, mem::size_of, sync::Arc};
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

/// Layouts kept between frames; the cache grows to cover a frame's layouts when more are shown.
const LAYOUT_CAPACITY: usize = 192;
const VARIABLE_FONT: PCWSTR = w!("Segoe UI Variable Text");
const STANDARD_FONT: PCWSTR = w!("Segoe UI");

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
}

impl TextStyle {
    const ALL: [Self; 8] = [
        Self::Body,
        Self::Numeric,
        Self::Header,
        Self::NumericHeader,
        Self::TabularBody,
        Self::Tab,
        Self::Center,
        Self::Large,
    ];

    fn numeric(self) -> bool {
        matches!(
            self,
            Self::Numeric | Self::NumericHeader | Self::TabularBody
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct LayoutShape {
    width: u32,
    height: u32,
    style: TextStyle,
}

struct CachedLayout {
    layout: IDWriteTextLayout,
    last_use: u64,
}

struct Text {
    factory: IDWriteFactory,
    family: PCWSTR,
    formats: Vec<IDWriteTextFormat>,
    tabular: IDWriteTypography,
    layouts: HashMap<LayoutShape, HashMap<String, CachedLayout>>,
    layout_count: usize,
    usage: u64,
    frame_start: u64,
}

impl Text {
    fn new() -> Result<Self> {
        // SAFETY: DirectWrite creates and owns its factory, collection, and typography
        // objects. The font family is a static NUL-terminated string.
        let (factory, family, tabular) = unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            factory.GetSystemFontCollection(&mut fonts, false)?;
            let mut found = Default::default();
            if let Some(fonts) = fonts {
                fonts.FindFamilyName(VARIABLE_FONT, &mut 0, &mut found)?;
            }
            let family = if found.as_bool() {
                VARIABLE_FONT
            } else {
                STANDARD_FONT
            };
            let tabular = factory.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            (factory, family, tabular)
        };
        let mut text = Self {
            factory,
            family,
            tabular,
            formats: Vec::new(),
            layouts: HashMap::new(),
            layout_count: 0,
            usage: 0,
            frame_start: 0,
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
                    TextStyle::Tab => (metrics::TAB_TEXT, DWRITE_FONT_WEIGHT_NORMAL),
                    _ => (metrics::BODY_TEXT, DWRITE_FONT_WEIGHT_NORMAL),
                };
                let alignment = if matches!(style, TextStyle::Numeric | TextStyle::NumericHeader) {
                    DWRITE_TEXT_ALIGNMENT_TRAILING
                } else if style == TextStyle::Center {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                };
                // SAFETY: Both strings are static and NUL terminated, and the trimming structure
                // and its sign are valid for the duration of their calls.
                unsafe {
                    let format = self.factory.CreateTextFormat(
                        self.family,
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

    fn layout(
        &mut self,
        text: &str,
        width: f32,
        height: f32,
        style: TextStyle,
    ) -> Result<&IDWriteTextLayout> {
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
            bucket.insert(
                text.to_owned(),
                CachedLayout {
                    layout,
                    last_use: self.usage,
                },
            );
            self.layout_count += 1;
        }
        let entry = bucket.get_mut(text).ok_or(E_FAIL)?;
        entry.last_use = self.usage;
        Ok(&entry.layout)
    }

    /// Drops the least recently used layouts beyond the capacity. The capacity covers one
    /// and a half frames of layouts so a large window does not rebuild them every frame.
    fn evict(&mut self) {
        let frame_layouts = (self.usage - self.frame_start) as usize;
        self.frame_start = self.usage;
        let capacity = LAYOUT_CAPACITY.max(frame_layouts + frame_layouts / 2);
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

/// Per-draw state handed to the text renderer through DirectWrite's context pointer.
struct DrawContext {
    color: COLORREF,
}

/// Draws DirectWrite glyph runs into the GDI-compatible bitmap of [`Graphics`].
#[implement(IDWriteTextRenderer)]
struct GlyphRenderer {
    target: IDWriteBitmapRenderTarget,
    params: IDWriteRenderingParams,
}

impl IDWritePixelSnapping_Impl for GlyphRenderer_Impl {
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
        // SAFETY: The target is a live COM object owned by this renderer.
        Ok(unsafe { self.target.GetPixelsPerDip() })
    }
}

impl IDWriteTextRenderer_Impl for GlyphRenderer_Impl {
    fn DrawGlyphRun(
        &self,
        context: *const c_void,
        x: f32,
        y: f32,
        mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        _description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        // SAFETY: Graphics::text passes a pointer to a DrawContext that outlives the Draw call.
        let color = unsafe { (context as *const DrawContext).as_ref() }
            .map_or(COLORREF(0), |context| context.color);
        // SAFETY: The glyph run comes from DirectWrite and stays valid for the call, and the
        // target and rendering parameters are live COM objects.
        unsafe {
            self.target
                .DrawGlyphRun(x, y, mode, run, &self.params, color, None)
        }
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
        // The only inline object in use is the ellipsis trimming sign: draw it with this renderer.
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
}

pub struct Graphics {
    window: HWND,
    target: IDWriteBitmapRenderTarget,
    dc: HDC,
    renderer: IDWriteTextRenderer,
    surface: Surface,
    clip: Px,
    size: (u32, u32),
    dpi: Dpi,
    text: Text,
}

impl Graphics {
    pub(crate) fn new(window: HWND, size: (u32, u32), dpi: Dpi) -> Result<Self> {
        let text = Text::new()?;
        // SAFETY: The factory is live. The bitmap target owns its memory DC and DIB section,
        // and the rendering parameters are system defaults.
        let (target, params) = unsafe {
            let interop = text.factory.GetGdiInterop()?;
            let target = interop.CreateBitmapRenderTarget(None, size.0.max(1), size.1.max(1))?;
            target.SetPixelsPerDip(dpi.scale())?;
            (target, text.factory.CreateRenderingParams()?)
        };
        let renderer = GlyphRenderer {
            target: target.clone(),
            params,
        }
        .into();
        // SAFETY: The target is live.
        let dc = unsafe { target.GetMemoryDC() };
        let surface = Self::read_surface(dc)?;
        let clip = surface.bounds();
        Ok(Self {
            window,
            target,
            dc,
            renderer,
            surface,
            clip,
            size,
            dpi,
            text,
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
        if size != self.size {
            // SAFETY: No pixel slice outlives a frame, and the surface is re-read afterwards.
            unsafe { self.target.Resize(size.0.max(1), size.1.max(1))? };
            self.surface = Self::read_surface(self.dc)?;
            self.size = size;
        }
        if dpi != self.dpi {
            self.dpi = dpi;
            // SAFETY: The target is live.
            unsafe { self.target.SetPixelsPerDip(dpi.scale())? };
            self.text.rebuild_formats()?;
        }
        self.clip = self.surface.bounds();
        Ok(())
    }

    pub(crate) fn clear_theme_cache(&mut self) {}

    pub(crate) fn variable_font(&self) -> bool {
        self.text.family == VARIABLE_FONT
    }

    pub(crate) fn frame(
        &mut self,
        background: Color,
        paint: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        self.clip = self.surface.bounds();
        let fill = pixel(background);
        self.surface.fill(fill);
        paint(self)?;
        self.text.evict();
        // SAFETY: The window belongs to this thread; the window DC is released after the copy
        // and the memory DC stays valid while the target lives.
        unsafe {
            let window_dc = GetDC(Some(self.window));
            if window_dc.is_invalid() {
                return Err(E_FAIL.into());
            }
            let copied = BitBlt(
                window_dc,
                0,
                0,
                self.surface.width,
                self.surface.height,
                Some(self.dc),
                0,
                0,
                SRCCOPY,
            );
            ReleaseDC(Some(self.window), window_dc);
            copied
        }
    }

    fn to_pixels(&self, rect: Rect) -> Px {
        let scale = self.dpi.scale();
        Px {
            left: (rect.left * scale).round() as i32,
            top: (rect.top * scale).round() as i32,
            right: (rect.right * scale).round() as i32,
            bottom: (rect.bottom * scale).round() as i32,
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

    pub fn line(&mut self, start: Point, end: Point, width: f32, color: Color) -> Result<()> {
        let scale = self.dpi.scale();
        let thickness = (width * scale).round().max(1.0) as i32;
        let rgb = pixel(color);
        let (x0, y0, x1, y1) = (
            start.x * scale,
            start.y * scale,
            end.x * scale,
            end.y * scale,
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
        let layout = self.text.layout(text, rect.width(), rect.height(), style)?;
        let context = DrawContext {
            color: COLORREF(color.colorref()),
        };
        // SAFETY: The context outlives the synchronous Draw call. The layout trims its text to
        // the cell width, and enclosing `clip` calls restrict the memory DC.
        unsafe {
            layout.Draw(
                Some((&context as *const DrawContext).cast()),
                &self.renderer,
                rect.left,
                rect.top,
            )
        }
    }

    pub fn measure(&mut self, text: &str, style: TextStyle) -> Result<f32> {
        let layout = self
            .text
            .layout(text, f32::from(metrics::MAX_COLUMN), metrics::TOP, style)?;
        let mut size = DWRITE_TEXT_METRICS::default();
        // SAFETY: The metrics output is writable.
        unsafe { layout.GetMetrics(&mut size)? };
        Ok(size.width.round())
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

fn blend(destination: u32, source: u32, alpha: u32) -> u32 {
    let channel = |shift: u32| {
        let (d, s) = ((destination >> shift) & 0xff, (source >> shift) & 0xff);
        (s * alpha + d * (255 - alpha) + 127) / 255
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blends_channels_by_alpha() {
        assert_eq!(blend(0x0000_0000, 0x00ff_ffff, 255), 0x00ff_ffff);
        assert_eq!(blend(0x00ff_ffff, 0x0000_0000, 0), 0x00ff_ffff);
        assert_eq!(blend(0x0000_0000, 0x00ff_8000, 128), 0x0080_4000);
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
}
