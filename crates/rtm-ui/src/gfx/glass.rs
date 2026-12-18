//! Software materials. Only small, quarter-resolution samples survive a frame.
//! The live DIB is both the source of the glass and the destination of compositing.
use super::{Canvas, Color, Dpi, Graphics, Px, Rect, Surface, TextStyle, Theme, blend, pixel};
use crate::metrics::{CARD_RADIUS, FOCUS, PILL_INSET, PILL_RADIUS};
use windows_core::Result;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Glass {
    Floating,
    Header,
    Sheet,
    /// A solid surface with the glass rim and shadow, for opaque controls.
    Field,
}

#[derive(Default)]
pub(super) struct Material {
    theme: Option<Theme>,
    ramp: Vec<u32>,
    offsets: Vec<usize>,
    origin: usize,
    layers: Vec<Layer>,
    scratch: Scratch,
    shadows: Vec<Shadow>,
    quads: Vec<(i32, Vec<u8>)>,
    rims: Vec<Rim>,
}

#[derive(Default)]
struct Scratch {
    capture: Vec<u32>,
    wide: Vec<u64>,
    swap: Vec<u64>,
    texels: Vec<u32>,
    row: Vec<u32>,
}

impl Material {
    pub(super) fn theme(&self) -> Theme {
        self.theme.expect("inside frame")
    }

    pub(super) fn begin(&mut self, width: u32, height: u32, theme: Theme) {
        if self.theme != Some(theme) {
            *self = Self {
                theme: Some(theme),
                ..Self::default()
            };
            // A diagonal gradient is a one-row bitmap. Varying the start of the
            // scanline gives a corner glow without a window-sized background.
            let (w, h) = (width as usize, height as usize);
            self.ramp = (0..2 * w)
                .map(|x| {
                    let t = x as f32 / (2 * w) as f32;
                    let opacity = if theme.dark {
                        0.10 * (1.0 - t).powi(5)
                    } else {
                        0.05 * (1.0 - t)
                    };
                    pixel(theme.background.mix(theme.accent, opacity))
                })
                .collect();
            self.offsets = (0..h).map(|y| y * w / h).collect();
        }
    }

    pub(super) fn clear_band(&mut self, surface: &mut Surface, area: Px, origin: i32) {
        self.origin = origin as usize;
        if self.theme().high_contrast {
            surface.fill(pixel(self.theme().background));
        } else {
            self.restore(surface, area);
        }
    }

    pub(super) fn finish(&mut self) {
        self.layers.retain(|layer| layer.used);
        for layer in &mut self.layers {
            layer.used = false;
        }
    }

    fn restore(&self, surface: &mut Surface, area: Px) {
        if area.is_empty() {
            return;
        }
        let l = area.left as usize;
        let r = area.right as usize;
        for y in area.top..area.bottom {
            let row = &mut surface.row(y)[l..r];
            if self.theme().high_contrast {
                row.fill(pixel(self.theme().background));
            } else {
                let start = self.offsets[self.origin + y as usize];
                row.copy_from_slice(&self.ramp[start + l..start + r]);
            }
        }
    }

    fn quad(&mut self, r: i32) -> usize {
        if let Some(i) = self.quads.iter().position(|q| q.0 == r) {
            return i;
        }
        if self.quads.len() > 24 {
            self.quads.clear();
        }
        let table = (0..r * r)
            .map(|i| coverage(i % r, i / r, r) as u8)
            .collect();
        self.quads.push((r, table));
        self.quads.len() - 1
    }

    fn rim(&mut self, w: i32, h: i32, r: i32) -> usize {
        let dark = self.theme().dark;
        if let Some(i) = self.rims.iter().position(|s| (s.w, s.h, s.r) == (w, h, r)) {
            return i;
        }
        if self.rims.len() > 24 {
            self.rims.clear();
        }
        self.rims.push(Rim::new(w, h, r, dark));
        self.rims.len() - 1
    }

    #[allow(clippy::too_many_arguments)]
    fn shadow(
        &mut self,
        canvas: &mut Canvas<'_>,
        rect: Px,
        clip: Px,
        radius: i32,
        spread: i32,
        offset: i32,
        strength: f32,
    ) {
        let peak = (strength * 255.0).round() as u8;
        let spread = spread.max(1);
        let idx = self
            .shadows
            .iter()
            .position(|s| (s.radius, s.spread, s.peak) == (radius, spread, peak))
            .unwrap_or_else(|| {
                if self.shadows.len() > 24 {
                    self.shadows.clear();
                }
                self.shadows.push(Shadow::new(radius, spread, peak));
                self.shadows.len() - 1
            });
        self.shadows[idx].paint(canvas, rect, clip, offset);
    }

    /// Draws a material over the full `rect`. Every loop is limited to `clip`,
    /// so a clip edge never rounds a corner of the shape.
    pub(super) fn draw(
        &mut self,
        surface: &mut Surface,
        rect: Px,
        clip: Px,
        radius: i32,
        style: Glass,
        dpi: Dpi,
    ) {
        let theme = self.theme();
        let clip = clip.intersect(surface.bounds());
        let radius = limit_radius(rect, radius);
        let vis = rect.intersect(clip);
        let shadow = shadow_style(theme, style, dpi);
        if vis.is_empty() {
            let reach = shadow.map_or(0, |(spread, offset, _)| spread + offset.abs());
            let around = Px {
                left: rect.left - reach,
                top: rect.top - reach,
                right: rect.right + reach,
                bottom: rect.bottom + reach,
            };
            if shadow.is_none() || around.intersect(clip).is_empty() {
                return;
            }
        }
        let glassy = theme.transparent && !theme.high_contrast && style != Glass::Field;
        let layer = (glassy && !vis.is_empty())
            .then(|| self.capture(surface, rect, vis, clip, radius, style, dpi));
        let quad = self.quad(radius);
        let rim = (!theme.high_contrast)
            .then(|| self.rim(rect.right - rect.left, rect.bottom - rect.top, radius));
        if style != Glass::Sheet && radius > 0 {
            // The capture above has seen the rows. Clear the corner blocks so
            // no sharp content survives in the rounded-off cutouts.
            let r = radius;
            let blocks = [
                (rect.left, rect.top, rect.left + r, rect.top + r),
                (rect.right - r, rect.top, rect.right, rect.top + r),
                (rect.left, rect.bottom - r, rect.left + r, rect.bottom),
                (rect.right - r, rect.bottom - r, rect.right, rect.bottom),
            ];
            for (left, top, right, bottom) in blocks {
                let block = Px {
                    left,
                    top,
                    right,
                    bottom,
                }
                .intersect(clip);
                self.restore(surface, block);
            }
        }
        let mut canvas = surface.as_canvas();
        if let Some((spread, offset, strength)) = shadow {
            self.shadow(&mut canvas, rect, clip, radius, spread, offset, strength);
        }
        if vis.is_empty() {
            return;
        }
        if let Some(idx) = layer {
            let Self {
                layers,
                quads,
                scratch,
                ..
            } = self;
            layers[idx].composite(&mut canvas, &mut scratch.row, rect, radius, &quads[quad].1);
        } else {
            fill_solid(
                &mut canvas,
                rect,
                clip,
                radius,
                pixel(theme.surface),
                &self.quads[quad].1,
            );
        }
        if let Some(rim) = rim {
            self.rims[rim].paint(&mut canvas, rect, clip);
        } else {
            rounded(&mut canvas, rect, clip, radius, pixel(theme.border), 255, 1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn capture(
        &mut self,
        surface: &mut Surface,
        rect: Px,
        vis: Px,
        clip: Px,
        radius: i32,
        style: Glass,
        dpi: Dpi,
    ) -> usize {
        let theme = self.theme();
        let rq = dpi.pixels(1.75).max(1) as usize;
        let margin = 6 * rq as i32;
        let area = Px {
            left: rect.left - margin,
            top: rect.top - margin,
            right: rect.right + margin,
            bottom: rect.bottom + margin,
        }
        .intersect(clip);
        let key = Key {
            origin: self.origin,
            rect,
            vis,
            area,
            style,
            radius,
        };
        let idx = self
            .layers
            .iter()
            .position(|l| !l.used && l.key == Some(key))
            .or_else(|| self.layers.iter().position(|l| !l.used))
            .unwrap_or_else(|| {
                self.layers.push(Layer::default());
                self.layers.len() - 1
            });
        let scratch = &mut self.scratch;
        let (gw, gh) = { downsample(surface, area, &mut scratch.capture) };
        let layer = &mut self.layers[idx];
        layer.used = true;
        if layer.key == Some(key) && layer.source == scratch.capture {
            return idx;
        }
        layer.key = Some(key);
        std::mem::swap(&mut layer.source, &mut scratch.capture);
        layer.build(scratch, theme, (gw, gh), rq);
        idx
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    origin: usize,
    rect: Px,
    vis: Px,
    area: Px,
    style: Glass,
    radius: i32,
}

// Spread, vertical offset (physical pixels) and peak alpha of the drop shadow.
fn shadow_style(theme: Theme, style: Glass, dpi: Dpi) -> Option<(i32, i32, f32)> {
    if theme.high_contrast {
        return None;
    }
    let (spread, offset, light, dark) = match style {
        Glass::Header => return None,
        Glass::Floating | Glass::Field => (8.0, 2.5, 0.14, 0.30),
        Glass::Sheet => (24.0, 8.0, 0.18, 0.40),
    };
    Some((
        dpi.pixels(spread),
        dpi.pixels(offset),
        if theme.dark { dark } else { light },
    ))
}

fn limit_radius(rect: Px, r: i32) -> i32 {
    r.min((rect.right - rect.left) / 2)
        .min((rect.bottom - rect.top) / 2)
        .max(0)
}

// At a pixel centre the signed distance to the nearest corner circle is
// the coverage ramp across a one-pixel footprint. Straight spans stay cheap.
fn coverage(dx: i32, dy: i32, r: i32) -> u32 {
    if dx >= r || dy >= r {
        return 255;
    }
    let x = (r - dx) as f32 - 0.5;
    let y = (r - dy) as f32 - 0.5;
    ((r as f32 + 0.5 - (x * x + y * y).sqrt()).clamp(0.0, 1.0) * 255.0 + 0.5) as u32
}

fn rounded(
    canvas: &mut Canvas<'_>,
    rect: Px,
    clip: Px,
    r: i32,
    color: u32,
    alpha: u32,
    stroke: i32,
) {
    let a = rect.intersect(clip);
    if a.is_empty() || alpha == 0 {
        return;
    }
    let r = limit_radius(rect, r);
    for y in a.top..a.bottom {
        let dy = (y - rect.top).min(rect.bottom - 1 - y);
        let edge = if dy < r { r.max(stroke) } else { stroke };
        let l = (rect.left + edge).clamp(a.left, a.right);
        let h = (rect.right - edge).clamp(l, a.right);
        if stroke == 0 || dy < stroke {
            canvas.blend_span(y, l, h, color, alpha);
        }
        let row = canvas.row(y);
        for x in (a.left..l).chain(h..a.right) {
            let dx = (x - rect.left).min(rect.right - 1 - x);
            let mut cov = coverage(dx, dy, r);
            if stroke > 0 && dx >= stroke && dy >= stroke {
                cov = cov.saturating_sub(coverage(dx - stroke, dy - stroke, r - stroke));
            }
            let dst = &mut row[x as usize];
            *dst = blend(*dst, color, (cov * alpha + 127) / 255);
        }
    }
}

// Opaque rounded fill using the cached corner coverage of `r` (r * r bytes).
fn fill_solid(canvas: &mut Canvas<'_>, rect: Px, clip: Px, r: i32, color: u32, quad: &[u8]) {
    let vis = rect.intersect(clip);
    for y in vis.top..vis.bottom {
        let dy = (y - rect.top).min(rect.bottom - 1 - y);
        if dy >= r {
            canvas.blend_span(y, vis.left, vis.right, color, 255);
            continue;
        }
        let row = canvas.row(y);
        let left = vis.left.max(rect.left)..vis.right.min(rect.left + r);
        for x in left {
            let cover = quad[(dy * r + x - rect.left) as usize];
            row[x as usize] = blend(row[x as usize], color, u32::from(cover));
        }
        let right = vis.left.max(rect.right - r)..vis.right.min(rect.right);
        for x in right {
            let cover = quad[(dy * r + rect.right - 1 - x) as usize];
            row[x as usize] = blend(row[x as usize], color, u32::from(cover));
        }
        canvas.blend_span(
            y,
            vis.left.max(rect.left + r),
            vis.right.min(rect.right - r),
            color,
            255,
        );
    }
}

// The rim is two 1 px rings along the perimeter, an outer hairline and an inner
// specular line. Both fold into one (keep, add) pair per pixel, computed once.
struct RimPx {
    x: u16,
    keep: u16,
    add: u32,
}

struct Rim {
    w: i32,
    h: i32,
    r: i32,
    /// Row offset and end index into `pixels`, for each row that has any.
    rows: Vec<(u16, u32)>,
    pixels: Vec<RimPx>,
}

impl Rim {
    fn new(w: i32, h: i32, r: i32, dark: bool) -> Self {
        let mut pixels = Vec::new();
        let mut rows = Vec::new();
        let (fw, fh) = (w as f32, h as f32);
        for y in 0..h {
            let dy = y.min(h - 1 - y);
            let e = if dy < 2 {
                w
            } else if dy < r {
                r
            } else {
                2
            }
            .min(w);
            let before = pixels.len();
            for x in (0..e).chain((w - e).max(e)..w) {
                let dx = x.min(w - 1 - x);
                let inside = |d: i32| {
                    if dx < d || dy < d {
                        0
                    } else {
                        coverage(dx - d, dy - d, r - d)
                    }
                };
                let (outer, one, two) = (coverage(dx, dy, r), inside(1), inside(2));
                let ring = outer.saturating_sub(one) as f32 / 255.0;
                let spec = one.saturating_sub(two) as f32 / 255.0;
                if ring == 0.0 && spec == 0.0 {
                    continue;
                }
                let t = 0.5 * x as f32 / fw + 0.5 * y as f32 / fh;
                let (tone, a1) = if dark {
                    ([255.0; 3], 0.22 - 0.17 * t)
                } else {
                    ([12.0, 26.0, 51.0], 0.10 + 0.10 * t)
                };
                let base = if dark { 0.14 } else { 0.95 };
                let a1 = a1 * ring;
                let a2 = base * (1.0 - 0.8 * x as f32 / fw) * (1.0 - y as f32 / fh) * spec;
                let keep = (((1.0 - a1) * (1.0 - a2)) * 256.0).round() as u16;
                // Headroom keeps the sum below 255 even for a white destination.
                let room = 255 - ((255 * u32::from(keep) + 128) >> 8);
                let [r, g, b] =
                    tone.map(|c| ((c * a1 * (1.0 - a2) + 255.0 * a2).round() as u32).min(room));
                let add = r << 16 | g << 8 | b;
                if keep < 256 || add != 0 {
                    pixels.push(RimPx {
                        x: x as u16,
                        keep,
                        add,
                    });
                }
            }
            if pixels.len() > before {
                rows.push((y as u16, pixels.len() as u32));
            }
        }
        pixels.shrink_to_fit();
        rows.shrink_to_fit();
        Self {
            w,
            h,
            r,
            rows,
            pixels,
        }
    }

    fn paint(&self, canvas: &mut Canvas<'_>, rect: Px, clip: Px) {
        let clip = clip.intersect(canvas.bounds());
        let inside = rect.intersect(clip) == rect;
        let mut start = 0;
        for &(dy, end) in &self.rows {
            let (run, y) = (&self.pixels[start..end as usize], rect.top + i32::from(dy));
            start = end as usize;
            if y < clip.top || y >= clip.bottom {
                continue;
            }
            let row = canvas.row(y);
            for p in run {
                let x = rect.left + i32::from(p.x);
                if !inside && (x < clip.left || x >= clip.right) {
                    continue;
                }
                let dst = &mut row[x as usize];
                let keep = u32::from(p.keep);
                let rb = (((*dst & 0xff00ff) * keep + 0x80_0080) >> 8) & 0xff00ff;
                let g = (((*dst & 0xff00) * keep + 0x8000) >> 8) & 0xff00;
                *dst = (rb + (p.add & 0xff00ff)) | (g + (p.add & 0xff00));
            }
        }
    }
}

// Blends black over `row` with alpha `a` (0..=255), two packed multiplies per pixel.
fn darken(row: &mut [u32], a: u32) {
    let keep = 256 - a;
    for p in row {
        let rb = (((*p & 0xff00ff) * keep + 0x80_0080) >> 8) & 0xff00ff;
        let g = (((*p & 0xff00) * keep + 0x8000) >> 8) & 0xff00;
        *p = rb | g;
    }
}

// One mirrored quadrant of a nine-slice alpha bitmap, measured from the centre
// of a corner circle. Straight edges reuse the first column.
struct Shadow {
    radius: i32,
    spread: i32,
    peak: u8,
    size: i32,
    mask: Vec<u8>,
}
impl Shadow {
    fn new(radius: i32, spread: i32, peak: u8) -> Self {
        let size = radius + spread + 1;
        let mut mask = Vec::with_capacity((size * size) as usize);
        for y in 0..size {
            for x in 0..size {
                let d = ((x * x + y * y) as f32).sqrt() - radius as f32;
                let a = (0.5 - 0.5 * d / spread as f32).clamp(0.0, 1.0);
                mask.push((f32::from(peak) * a * a * (3.0 - 2.0 * a)).round() as u8);
            }
        }
        Self {
            radius,
            spread,
            peak,
            size,
            mask,
        }
    }

    // Paints only outside the opaque core of the shape: nothing is written
    // between the straight edges for rows that the shape itself covers.
    fn paint(&self, canvas: &mut Canvas<'_>, rect: Px, clip: Px, offset: i32) {
        let clip = clip.intersect(canvas.bounds());
        let reach = self.size - 1;
        let (cx0, cx1) = (rect.left + self.radius, rect.right - 1 - self.radius);
        let cy0 = rect.top + offset + self.radius;
        let cy1 = rect.bottom - 1 + offset - self.radius;
        for y in (cy0 - reach).max(clip.top)..=(cy1 + reach).min(clip.bottom - 1) {
            let dy = (cy0 - y).max(y - cy1).max(0);
            let mask = &self.mask[(dy * self.size) as usize..][..self.size as usize];
            let shape_dy = (y - rect.top).min(rect.bottom - 1 - y);
            let in_rows = shape_dy >= 0;
            let covered = in_rows && shape_dy >= self.radius;
            let row = canvas.row(y);
            if !in_rows && mask[0] > 1 {
                let span = cx0.max(clip.left)..(cx1 + 1).min(clip.right);
                if span.start < span.end {
                    darken(
                        &mut row[span.start as usize..span.end as usize],
                        u32::from(mask[0]),
                    );
                }
            }
            let left_end = if covered { rect.left } else { cx0 };
            let right_start = if covered { rect.right } else { cx1 + 1 };
            for x in (cx0 - reach).max(clip.left)..left_end.min(clip.right) {
                let a = mask[(cx0 - x) as usize];
                if a != 0 {
                    darken(&mut row[x as usize..=x as usize], u32::from(a));
                }
            }
            for x in right_start.max(clip.left)..(cx1 + reach + 1).min(clip.right) {
                let a = mask[(x - cx1) as usize];
                if a != 0 {
                    darken(&mut row[x as usize..=x as usize], u32::from(a));
                }
            }
        }
    }
}

#[derive(Default)]
struct Layer {
    key: Option<Key>,
    used: bool,
    /// Quarter-resolution average of the captured pixels, compared every frame.
    source: Vec<u32>,
    /// Blurred, tinted texels, vertically expanded to one row per visible pixel row.
    rows: Vec<u32>,
    /// Texels per row in `rows` (one more than the number of 4 px groups).
    texels: usize,
}

/// Alpha of the tint over the blurred backdrop. It is raised until both text colors
/// keep 4.5:1 against the worst (darkest in light, lightest in dark) backdrop texel.
fn tint_alpha(theme: Theme, style: Glass, worst: Color) -> f32 {
    let mut alpha: f32 = match (style, theme.dark) {
        (Glass::Floating, false) => 0.56,
        (Glass::Floating, true) => 0.50,
        (Glass::Header, false) => 0.62,
        (Glass::Header, true) => 0.56,
        (Glass::Sheet, false) => 0.82,
        (Glass::Sheet, true) => 0.78,
        (Glass::Field, _) => 1.0,
    };
    while alpha < 1.0 {
        let bg = worst.mix(theme.surface, alpha);
        if theme.secondary.contrast(bg) >= 4.5 && theme.text.contrast(bg) >= 4.5 {
            break;
        }
        alpha = (alpha + 0.05).min(1.0);
    }
    alpha
}

// Averages 4x4 tiles of `a`. The ragged last column and row replicate the edge
// instead of reading outside the area.
fn downsample(surface: &mut Surface, a: Px, out: &mut Vec<u32>) -> (usize, usize) {
    const RB: u32 = 0xff00ff;
    const G: u32 = 0xff00;
    let (aw, ah) = ((a.right - a.left) as usize, (a.bottom - a.top) as usize);
    let (w, h) = (aw.div_ceil(4), ah.div_ceil(4));
    out.clear();
    out.resize(w * h, 0);
    let canvas = surface.as_canvas();
    let line = |y: i32| {
        let index = if canvas.bottom_up {
            canvas.height - 1 - y
        } else {
            y
        } as usize;
        let start = index * canvas.stride + a.left as usize;
        &canvas.pixels[start..start + aw]
    };
    let pack = |rb: u32, g: u32| (((rb + 0x80008) >> 4) & RB) | (((g + 0x800) >> 4) & G);
    for (j, dst) in out.chunks_exact_mut(w).enumerate() {
        let y = a.top + 4 * j as i32;
        let last = a.bottom - 1;
        let rows = [
            line(y),
            line((y + 1).min(last)),
            line((y + 2).min(last)),
            line((y + 3).min(last)),
        ];
        let full = aw / 4;
        let tiles = rows[0]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rows[1].as_chunks::<4>().0)
            .zip(rows[2].as_chunks::<4>().0)
            .zip(rows[3].as_chunks::<4>().0);
        for (d, (((r0, r1), r2), r3)) in dst.iter_mut().zip(tiles) {
            let mut rb = 0;
            let mut g = 0;
            for p in [
                r0[0], r0[1], r0[2], r0[3], r1[0], r1[1], r1[2], r1[3], r2[0], r2[1], r2[2], r2[3],
                r3[0], r3[1], r3[2], r3[3],
            ] {
                rb += p & RB;
                g += p & G;
            }
            *d = pack(rb, g);
        }
        if full < w {
            let (mut rb, mut g) = (0, 0);
            for row in rows {
                for k in 0..4 {
                    let p = row[(full * 4 + k).min(aw - 1)];
                    rb += p & RB;
                    g += p & G;
                }
            }
            dst[full] = pack(rb, g);
        }
    }
    (w, h)
}

// Three 21-bit lanes (r, g, b) in a u64: a running box sum of up to 21 taps
// never carries between lanes, and a fixed-point reciprocal divides all at once.
const LANES: u64 = 1 | 1 << 21 | 1 << 42;
const LANE_MASK: u64 = LANES * 0xff;

fn widen(p: u32) -> u64 {
    u64::from((p >> 16) & 0xff) | u64::from((p >> 8) & 0xff) << 21 | u64::from(p & 0xff) << 42
}

fn narrow(v: u64) -> u32 {
    ((v & 0xff) as u32) << 16 | (((v >> 21) & 0xff) as u32) << 8 | ((v >> 42) & 0xff) as u32
}

// One box pass over the rows of `src` (h rows of w), written transposed into
// `dst` (w rows of h). Two passes restore the orientation. Edges replicate.
fn box_pass(src: &[u64], dst: &mut [u64], w: usize, h: usize, r: usize) {
    let n = 2 * r + 1;
    let reciprocal = (4096 + n as u64 / 2) / n as u64;
    for (y, row) in src.chunks_exact(w).enumerate() {
        let mut sum = 0_u64;
        for i in 0..=2 * r {
            sum += row[i.saturating_sub(r).min(w - 1)];
        }
        for x in 0..w {
            dst[x * h + y] = ((sum * reciprocal + (LANES << 11)) >> 12) & LANE_MASK;
            sum = sum + row[(x + r + 1).min(w - 1)] - row[x.saturating_sub(r)];
        }
    }
}

impl Layer {
    // Blur, boost saturation, bake the tint and expand vertically.
    fn build(&mut self, s: &mut Scratch, theme: Theme, (gw, gh): (usize, usize), rq: usize) {
        let Some(Key {
            rect,
            vis,
            area,
            style,
            ..
        }) = self.key
        else {
            return;
        };
        {
            s.wide.clear();
            s.wide.extend(self.source.iter().map(|&p| widen(p)));
            s.swap.clear();
            s.swap.resize(gw * gh, 0);
            for _ in 0..3 {
                box_pass(&s.wide, &mut s.swap, gw, gh, rq);
                box_pass(&s.swap, &mut s.wide, gh, gw, rq);
            }
        }
        // Texel columns are padded by one texel per side, rows are clamped.
        let first = (vis.left - area.left + 2) / 4;
        let last = (vis.right - 1 - area.left + 2) / 4;
        let (ia, tw) = (first - 1, (last - first + 2) as usize);
        let top = ((vis.top - area.top + 2) / 4 - 1).clamp(0, gh as i32 - 1) as usize;
        let bottom = ((vis.bottom - 1 - area.top + 2) / 4).clamp(0, gh as i32 - 1) as usize;
        let th = bottom - top + 1;
        s.texels.clear();
        let mut worst = (if theme.dark { 0 } else { u32::MAX }, 0);
        for j in top..=bottom {
            let row = &s.wide[j * gw..(j + 1) * gw];
            for t in 0..tw as i32 {
                let (r, g, b) = {
                    let p = narrow(row[(ia + t).clamp(0, gw as i32 - 1) as usize]);
                    (p >> 16 & 0xff, p >> 8 & 0xff, p & 0xff)
                };
                let gray = ((r + 2 * g + b) / 4) as i32;
                let [r, g, b] =
                    [r, g, b].map(|v| (v as i32 + (v as i32 - gray)).clamp(0, 255) as u32);
                let luma = r + 2 * g + b;
                let p = r << 16 | g << 8 | b;
                if (theme.dark && luma >= worst.0) || (!theme.dark && luma <= worst.0) {
                    worst = (luma, p);
                }
                s.texels.push(p);
            }
        }
        let alpha = (255.0 * tint_alpha(theme, style, Color::rgb(worst.1))).ceil() as u32;
        let sheen = if theme.dark { 6.0 } else { 10.0 };
        let height = (rect.bottom - rect.top).max(1) as f32;
        for (jj, row) in s.texels.chunks_exact_mut(tw).enumerate() {
            let centre = (area.top + 4 * (top + jj) as i32 + 2 - rect.top) as f32;
            let white = (sheen * (1.0 - (centre / height).clamp(0.0, 1.0))).round() as u32;
            for p in row {
                *p = blend(*p, pixel(theme.surface), alpha);
                if white > 0 {
                    *p = blend(*p, 0xffffff, white);
                }
            }
        }
        let rows = (vis.bottom - vis.top) as usize;
        self.texels = tw;
        self.rows.clear();
        self.rows.resize(rows * tw, 0);
        for (ry, dst) in self.rows.chunks_exact_mut(tw).enumerate() {
            let p = vis.top - area.top + ry as i32 + 2;
            let (above, below) = (
                (p / 4 - 1).clamp(0, gh as i32 - 1),
                (p / 4).clamp(0, gh as i32 - 1),
            );
            let (a, b) = (above as usize - top, below as usize - top);
            debug_assert!(a < th && b < th);
            let weight = (1 + 2 * (p % 4)) as u32;
            let (ra, rb) = (
                &s.texels[a * tw..(a + 1) * tw],
                &s.texels[b * tw..(b + 1) * tw],
            );
            for ((d, &x), &y) in dst.iter_mut().zip(ra).zip(rb) {
                *d = lerp(x, y, weight);
            }
        }
    }

    // Expands each texel row 4x horizontally and writes it into the shape,
    // blending the corner pixels with what was already there.
    fn composite(
        &self,
        canvas: &mut Canvas<'_>,
        buf: &mut Vec<u32>,
        rect: Px,
        r: i32,
        quad: &[u8],
    ) {
        let Some(Key { vis, area, .. }) = self.key else {
            return;
        };
        let tw = self.texels;
        buf.clear();
        buf.resize(4 * (tw - 1), 0);
        let skip = ((vis.left - area.left + 2) % 4) as usize;
        let width = (vis.right - vis.left) as usize;
        for (ry, texels) in self.rows.chunks_exact(tw).enumerate() {
            expand(texels, buf);
            let span = &buf[skip..skip + width];
            let y = vis.top + ry as i32;
            let dy = (y - rect.top).min(rect.bottom - 1 - y);
            let row = &mut canvas.row(y)[vis.left as usize..vis.right as usize];
            if dy >= r {
                row.copy_from_slice(span);
                continue;
            }
            let left_end = (rect.left + r).clamp(vis.left, vis.right);
            let right_start = (rect.right - r).clamp(left_end, vis.right);
            for x in vis.left..left_end {
                let i = (x - vis.left) as usize;
                let cover = quad[(dy * r + x - rect.left) as usize];
                row[i] = blend(row[i], span[i], u32::from(cover));
            }
            let (a, b) = (
                (left_end - vis.left) as usize,
                (right_start - vis.left) as usize,
            );
            row[a..b].copy_from_slice(&span[a..b]);
            for x in right_start..vis.right {
                let i = (x - vis.left) as usize;
                let cover = quad[(dy * r + rect.right - 1 - x) as usize];
                row[i] = blend(row[i], span[i], u32::from(cover));
            }
        }
    }
}

// Fixed point, 1/8-pixel interpolation of packed RGB.
fn lerp(a: u32, b: u32, t: u32) -> u32 {
    let rb = (a & 0xff00ff) * (8 - t) + (b & 0xff00ff) * t + 0x40004;
    let g = (a & 0xff00) * (8 - t) + (b & 0xff00) * t + 0x400;
    ((rb >> 3) & 0xff00ff) | ((g >> 3) & 0xff00)
}

// Each pair of neighbouring texels yields 4 pixels with weights 7/1, 5/3, 3/5
// and 1/7 (in eighths), by incremental packed additions. The wrapping step is
// exact because every true lane value is non-negative and below 2^16.
fn expand(texels: &[u32], out: &mut [u32]) {
    for (pair, dst) in texels.windows(2).zip(out.as_chunks_mut::<4>().0) {
        let (a, b) = (pair[0], pair[1]);
        let (a_rb, b_rb, a_g, b_g) = (a & 0xff00ff, b & 0xff00ff, a & 0xff00, b & 0xff00);
        let mut rb = a_rb * 7 + b_rb + 0x40004;
        let mut g = a_g * 7 + b_g + 0x400;
        let step_rb = b_rb.wrapping_sub(a_rb).wrapping_mul(2);
        let step_g = b_g.wrapping_sub(a_g).wrapping_mul(2);
        for px in dst {
            *px = ((rb >> 3) & 0xff00ff) | ((g >> 3) & 0xff00);
            rb = rb.wrapping_add(step_rb);
            g = g.wrapping_add(step_g);
        }
    }
}

/// Size of a toggle switch at `dpi` in DEVICE PIXELS (40 x 20 DIP scaled). `Graphics::toggle`
/// takes its rect in DIPs: build that from `TOGGLE_WIDTH` / `TOGGLE_HEIGHT`, not from this.
#[cfg_attr(not(test), expect(dead_code, reason = "used by the Settings page"))]
pub fn toggle_size(dpi: Dpi) -> (f32, f32) {
    (
        dpi.pixels(TOGGLE_WIDTH) as f32,
        dpi.pixels(TOGGLE_HEIGHT) as f32,
    )
}

/// Horizontal centre of the toggle knob: `progress` 0 is the left end of the track, 1 the right.
pub fn knob_x(rect: Rect, progress: f32) -> f32 {
    let radius = rect.height() / 2.0;
    let travel = (rect.width() - rect.height()).max(0.0);
    rect.left + radius + travel * progress.clamp(0.0, 1.0)
}

pub(crate) const TOGGLE_WIDTH: f32 = 40.0;
pub(crate) const TOGGLE_HEIGHT: f32 = 20.0;
const KNOB_INSET: f32 = 2.0;
const DISABLED_ALPHA: f32 = 0.4;
/// Width reserved for the control on the right of a setting row.
const SETTING_CONTROL_WIDTH: f32 = 200.0;
const SETTING_GAP: f32 = 16.0;
const SETTING_PAD: f32 = 12.0;
const SETTING_LINE: f32 = 18.0;
const NAV_PAD: f32 = 12.0;

#[derive(Clone, Copy)]
struct ToggleState {
    on: bool,
    progress: f32,
    hover: bool,
    enabled: bool,
}

/// Paints a toggle into `canvas`. `rect` is in DIPs (`TOGGLE_WIDTH` x `TOGGLE_HEIGHT`); `clip`
/// is in device pixels.
fn paint_toggle(
    canvas: &mut Canvas<'_>,
    clip: Px,
    dpi: Dpi,
    theme: Theme,
    rect: Rect,
    state: ToggleState,
) {
    let scale = dpi.scale();
    let area = Px {
        left: (rect.left * scale).round() as i32,
        top: (rect.top * scale).round() as i32,
        right: (rect.right * scale).round() as i32,
        bottom: (rect.bottom * scale).round() as i32,
    };
    let clip = clip.intersect(canvas.bounds());
    let alpha = if state.enabled {
        255
    } else {
        (255.0 * DISABLED_ALPHA).round() as u32
    };
    let track = if state.on { theme.accent } else { theme.border };
    let track = if state.hover && state.enabled {
        track.mix(theme.text, 0.15)
    } else {
        track
    };
    let height = area.bottom - area.top;
    rounded(canvas, area, clip, height / 2, pixel(track), alpha, 0);
    let inset = dpi.pixels(KNOB_INSET);
    let diameter = (height - 2 * inset).max(1);
    let centre = (knob_x(rect, state.progress) * scale).round() as i32;
    let left = centre - diameter / 2;
    let top = area.top + inset;
    let knob = Px {
        left,
        top,
        right: left + diameter,
        bottom: top + diameter,
    };
    let colour = if state.on {
        Color::rgb(0xffffff)
    } else {
        theme.secondary
    };
    rounded(canvas, knob, clip, diameter / 2, pixel(colour), alpha, 0);
}

/// Greedy word wrap of `text` into lines no wider than `width`, using `measure` for widths.
pub(crate) fn wrap_lines(
    text: &str,
    width: f32,
    mut measure: impl FnMut(&str) -> Result<f32>,
) -> Result<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if line.is_empty() || measure(&candidate)? <= width {
                line = candidate;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_owned();
            }
            // A single word wider than the line is cut by characters.
            while measure(&line)? > width {
                let mut cut = 0;
                for (index, ch) in line.char_indices() {
                    let end = index + ch.len_utf8();
                    if end > cut && (cut == 0 || measure(&line[..end])? <= width) {
                        cut = end;
                    } else {
                        break;
                    }
                }
                if cut == 0 || cut >= line.len() {
                    break;
                }
                let rest = line.split_off(cut);
                lines.push(std::mem::replace(&mut line, rest));
            }
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Greedy word wrap with known widths: the word range of every line. `space` is the width of
/// the gap between two words. The layout of the Settings page and `Graphics::setting_row` both
/// wrap with this, so they always agree.
pub(crate) fn wrap_widths(widths: &[f32], space: f32, width: f32) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let (mut start, mut used) = (0, 0.0);
    for (index, &word) in widths.iter().enumerate() {
        if index == start {
            used = word;
        } else if used + space + word <= width {
            used += space + word;
        } else {
            lines.push(start..index);
            start = index;
            used = word;
        }
    }
    if start < widths.len() {
        lines.push(start..widths.len());
    }
    lines
}

impl Graphics {
    /// Widths of the words of `text` and of the gap between words, in body text.
    pub fn word_widths(&mut self, text: &str) -> Result<(Vec<f32>, f32)> {
        let mut widths = Vec::new();
        for word in text.split_whitespace() {
            widths.push(self.measure(word, TextStyle::Body)?);
        }
        let space =
            (self.measure("a a", TextStyle::Body)? - self.measure("aa", TextStyle::Body)?).max(1.0);
        Ok((widths, space))
    }

    // Reserve normal hit/scroll bounds, but continue painting into the
    // chrome. A nested grid inherits its details pane's clip.
    pub fn scroll_layer(&self, body: Rect, header: bool) -> Rect {
        if !self.material.theme().transparent {
            return body;
        }
        let top = if header {
            self.dpi.dips(self.clip.top + self.origin)
        } else {
            0.0
        };
        let end = self.dpi.dips(self.size.1 as i32);
        let bottom = if (body.bottom + crate::metrics::STATUS - end).abs() < 0.5 {
            end
        } else {
            body.bottom
        };
        Rect {
            top,
            bottom,
            ..body
        }
    }
    pub fn restore_ambient(&mut self, rect: Rect) {
        let area = self.to_pixels(rect).intersect(self.clip);
        self.material.restore(&mut self.surface, area);
    }

    pub fn round(&mut self, rect: Rect, r: f32, color: Color, alpha: f32) {
        self.shape(rect, r, color, alpha, 0);
    }

    pub fn outline(&mut self, rect: Rect, r: f32, color: Color) {
        self.shape(rect, r, color, 1.0, 1);
    }

    pub fn outline_alpha(&mut self, rect: Rect, r: f32, color: Color, alpha: f32) {
        self.shape(rect, r, color, alpha, 1);
    }

    fn shape(&mut self, rect: Rect, r: f32, color: Color, alpha: f32, stroke: i32) {
        let area = self.to_pixels(rect);
        let radius = self.dpi.pixels(r);
        rounded(
            &mut self.surface.as_canvas(),
            area,
            self.clip,
            radius,
            pixel(color),
            (255.0 * alpha).round() as u32,
            stroke,
        );
    }

    fn neutral(&self) -> Color {
        Color::rgb(if self.material.theme().dark {
            0xffffff
        } else {
            0
        })
    }

    pub fn card(&mut self, rect: Rect) {
        let t = self.material.theme();
        self.round(rect, CARD_RADIUS, t.surface, 1.0);
        self.outline(rect, CARD_RADIUS, t.border);
    }

    /// The round "i" next to a technical label that has an explanation. Drawn, so it needs
    /// no icon font.
    pub fn info_badge(&mut self, rect: Rect, hover: bool) -> Result<()> {
        let t = self.material.theme();
        let (edge, ink) = if hover {
            (t.accent, t.accent_text)
        } else {
            (t.secondary, t.secondary)
        };
        self.outline(rect, rect.width() / 2.0, edge);
        self.text("i", rect, TextStyle::Center, ink)
    }

    pub fn button(&mut self, rect: Rect, hover: bool) {
        let t = self.material.theme();
        let fill = if hover {
            t.hover
        } else if t.dark {
            t.surface.mix(t.text, 0.06)
        } else {
            t.surface
        };
        self.round(rect, 8.0, fill, 1.0);
        self.outline(rect, 8.0, t.border);
    }

    /// Keyboard focus: a 2 DIP accent ring separated from `rect` by 2 DIP.
    pub fn focus_ring(&mut self, rect: Rect, r: f32) {
        let pad = 2.0 * FOCUS;
        let stroke = self.dpi.pixels(FOCUS).max(1);
        self.shape(
            rect.expand(pad),
            r + pad,
            self.material.theme().accent,
            1.0,
            stroke,
        );
    }

    pub fn highlight(&mut self, rect: Rect, selected: bool, focus: bool) {
        let t = self.material.theme();
        let pill = rect.inset(PILL_INSET, 1.0);
        if selected {
            if !t.high_contrast {
                self.round(
                    pill,
                    PILL_RADIUS,
                    t.accent,
                    if t.dark { 0.30 } else { 0.22 },
                );
            }
            let hairline = if t.high_contrast { 1.0 } else { 0.55 };
            self.outline_alpha(pill, PILL_RADIUS, t.accent, hairline);
            if focus && self.keyboard_focus {
                self.focus_ring(pill, PILL_RADIUS);
            }
        } else if t.high_contrast {
            self.outline(pill, PILL_RADIUS, t.text);
        } else {
            let tone = self.neutral();
            self.round(pill, PILL_RADIUS, tone, 0.06);
        }
    }

    /// The raised pill inside a segmented control.
    pub fn lens(&mut self, rect: Rect, r: f32) {
        let t = self.material.theme();
        if t.high_contrast {
            self.round(rect, r, t.selected, 1.0);
            self.outline(rect, r, t.text);
        } else if t.dark {
            self.round(rect, r, Color::rgb(0xffffff), 0.13);
            let area = self.to_pixels(rect);
            let radius = limit_radius(area, self.dpi.pixels(r));
            let inner = Px {
                left: area.left + 1,
                top: area.top + 1,
                right: area.right - 1,
                bottom: area.bottom - 1,
            };
            let clip = Px {
                bottom: self.clip.bottom.min(area.top + 1 + radius.max(2)),
                ..self.clip
            };
            rounded(
                &mut self.surface.as_canvas(),
                inner,
                clip,
                radius - 1,
                0xffffff,
                46,
                1,
            );
        } else {
            let area = self.to_pixels(rect);
            let radius = limit_radius(area, self.dpi.pixels(r));
            let (spread, offset) = (self.dpi.pixels(4.0), self.dpi.pixels(1.0));
            self.material.shadow(
                &mut self.surface.as_canvas(),
                area,
                self.clip,
                radius,
                spread,
                offset,
                0.12,
            );
            self.round(rect, r, Color::rgb(0xffffff), 0.96);
            self.outline_alpha(rect, r, Color::rgb(0x0c1a33), 0.08);
        }
    }

    /// The capsule track of a segmented control.
    pub fn segmented(&mut self, track: Rect) {
        let t = self.material.theme();
        let r = track.height() / 2.0;
        if t.high_contrast {
            self.outline(track, r, t.border);
        } else {
            let tone = self.neutral();
            self.round(track, r, tone, if t.dark { 0.06 } else { 0.05 });
        }
    }

    pub fn segment(&mut self, rect: Rect, active: bool, hover: bool) {
        let t = self.material.theme();
        let r = rect.height() / 2.0;
        if active {
            self.lens(rect, r);
        } else if hover {
            if t.high_contrast {
                self.outline(rect, r, t.text);
            } else {
                let tone = self.neutral();
                self.round(rect, r, tone, 0.06);
            }
        }
    }

    /// A pill switch. `progress` (0..=1) slides the knob. `rect` is in DIPs: build it from
    /// `TOGGLE_WIDTH` / `TOGGLE_HEIGHT` (not from `toggle_size`, which is in device pixels).
    pub fn toggle(&mut self, rect: Rect, on: bool, progress: f32, hover: bool, enabled: bool) {
        let theme = self.material.theme();
        let rect = Rect {
            top: rect.top - self.dpi.dips(self.origin),
            bottom: rect.bottom - self.dpi.dips(self.origin),
            ..rect
        };
        let (dpi, clip) = (self.dpi, self.clip);
        paint_toggle(
            &mut self.surface.as_canvas(),
            clip,
            dpi,
            theme,
            rect,
            ToggleState {
                on,
                progress,
                hover,
                enabled,
            },
        );
    }

    /// A title with an optional wrapped description, in `description_color` or the secondary
    /// text colour. Returns the free rectangle on the right for the row's control.
    pub fn setting_row(
        &mut self,
        rect: Rect,
        title: &str,
        description: Option<&str>,
        description_color: Option<Color>,
        hover: bool,
    ) -> Result<Rect> {
        let t = self.material.theme();
        if hover {
            if t.high_contrast {
                self.outline(rect, PILL_RADIUS, t.text);
            } else {
                let tone = self.neutral();
                self.round(rect, PILL_RADIUS, tone, 0.06);
            }
        }
        let control = Rect::new(
            (rect.right - SETTING_CONTROL_WIDTH - SETTING_PAD).max(rect.left),
            rect.top,
            rect.right - SETTING_PAD,
            rect.bottom,
        );
        let text_width = (control.left - SETTING_GAP - rect.left - SETTING_PAD).max(0.0);
        let mut lines = Vec::new();
        if let Some(description) = description {
            let words: Vec<&str> = description.split_whitespace().collect();
            let (widths, space) = self.word_widths(description)?;
            lines = wrap_widths(&widths, space, text_width)
                .into_iter()
                .map(|range| words[range].join(" "))
                .collect();
        }
        let block = SETTING_LINE * (1 + lines.len()) as f32;
        let mut y = rect.top + ((rect.height() - block) / 2.0).max(0.0);
        let left = rect.left + SETTING_PAD;
        self.text(
            title,
            Rect::new(left, y, left + text_width, y + SETTING_LINE),
            TextStyle::Body,
            t.text,
        )?;
        for line in &lines {
            y += SETTING_LINE;
            self.text(
                line,
                Rect::new(left, y, left + text_width, y + SETTING_LINE),
                TextStyle::Body,
                description_color.unwrap_or(t.secondary),
            )?;
        }
        Ok(control)
    }

    /// A navigation entry; the selected one sits on a raised lens.
    pub fn nav_item(&mut self, rect: Rect, label: &str, selected: bool, hover: bool) -> Result<()> {
        let t = self.material.theme();
        if selected {
            self.lens(rect, 8.0);
        } else if hover {
            if t.high_contrast {
                self.outline(rect, 8.0, t.text);
            } else {
                let tone = self.neutral();
                self.round(rect, 8.0, tone, 0.06);
            }
        }
        self.text(label, rect.inset(NAV_PAD, 0.0), TextStyle::Body, t.text)
    }

    // Only the opening sheet needs a temporary copy, bounded to the sheet and shadow.
    pub fn sheet(
        &mut self,
        panel: Rect,
        opacity: f32,
        paint: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let t = self.material.theme();
        if !t.high_contrast {
            self.blend_rect(
                self.clip,
                0x080e1a,
                (opacity * if t.dark { 118.0 } else { 72.0 }) as u32,
            );
        }
        let a = self.to_pixels(panel.expand(34.0)).intersect(self.clip);
        if a.is_empty() {
            return Ok(());
        }
        let mut saved = Vec::new();
        if opacity < 1.0 {
            saved.reserve(((a.right - a.left) * (a.bottom - a.top)) as usize);
            for y in a.top..a.bottom {
                saved.extend_from_slice(&self.surface.row(y)[a.left as usize..a.right as usize]);
            }
        }
        self.glass(panel, 16.0, Glass::Sheet);
        paint(self)?;
        if !saved.is_empty() {
            let mut original = saved.into_iter();
            for y in a.top..a.bottom {
                for dst in &mut self.surface.row(y)[a.left as usize..a.right as usize] {
                    *dst = blend(original.next().unwrap(), *dst, (opacity * 255.0) as u32);
                }
            }
        }
        Ok(())
    }
}

/// Diameter of the info badge, in DIPs.
pub const INFO_BADGE_SIZE: f32 = 14.0;
const INFO_BADGE_GAP: f32 = 4.0;

/// Where the info badge of a label goes: `INFO_BADGE_GAP` after its text, centred vertically
/// in `label`, with its edges on whole device pixels.
pub fn info_badge_rect(label: Rect, label_width: f32, dpi: Dpi) -> Rect {
    let snap = |dips: f32| dpi.dips(dpi.pixels(dips));
    let left = snap(label.left + label_width + INFO_BADGE_GAP);
    let top = snap((label.top + label.bottom - INFO_BADGE_SIZE) / 2.0);
    Rect::new(left, top, left + INFO_BADGE_SIZE, top + INFO_BADGE_SIZE)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_word_wider_than_the_line_is_cut_by_characters() {
        let measure = |s: &str| Ok(s.chars().count() as f32 * 10.0);
        let lines = super::wrap_lines("ab abcdefghij k", 40.0, measure).unwrap();
        assert_eq!(lines, ["ab", "abcd", "efgh", "ij k"]);
        assert!(super::wrap_lines("", 40.0, measure).unwrap().is_empty());
    }

    use super::*;

    fn theme(dark: bool, transparent: bool) -> Theme {
        let mut theme = Theme::new(dark, Color::rgb(0x0067c0));
        theme.transparent = transparent;
        theme
    }

    fn surface(pixels: &mut [u32], width: i32, height: i32) -> Surface {
        Surface {
            bits: pixels.as_mut_ptr(),
            stride: width as usize,
            width,
            height,
            bottom_up: false,
        }
    }

    #[test]
    fn info_badge_follows_label_text() {
        let dpi = Dpi::new(96);
        let label = Rect::new(10.0, 20.0, 200.0, 36.0);
        let short = info_badge_rect(label, 40.0, dpi);
        let long = info_badge_rect(label, 70.0, dpi);
        assert_eq!(short.left, 54.0);
        assert_eq!(long.left - short.left, 30.0);
        assert_eq!((short.width(), short.height()), (14.0, 14.0));
        assert_eq!(short.top + short.bottom, label.top + label.bottom);
        let scaled = info_badge_rect(label, 40.0, Dpi::new(144));
        assert_eq!(Dpi::new(144).pixels(scaled.width()), 21);
    }

    #[test]
    fn contrast_on_opposite_backdrops() {
        for dark in [false, true] {
            let theme = Theme::new(dark, Color::rgb(0x0067c0));
            for style in [Glass::Floating, Glass::Header, Glass::Sheet] {
                for value in (0..=255).step_by(5) {
                    let worst = Color::rgb(value * 0x010101);
                    let bg = worst.mix(theme.surface, tint_alpha(theme, style, worst));
                    assert!(theme.secondary.contrast(bg) >= 4.5 && theme.text.contrast(bg) >= 4.5);
                }
            }
        }
    }

    #[test]
    fn toggle_size_scales_with_dpi() {
        assert_eq!(toggle_size(Dpi::new(96)), (40.0, 20.0));
        assert_eq!(toggle_size(Dpi::new(192)), (80.0, 40.0));
    }

    #[test]
    fn knob_moves_from_left_to_right() {
        let rect = Rect::new(10.0, 4.0, 50.0, 24.0);
        let half = rect.height() / 2.0;
        assert!(knob_x(rect, 0.0) - half >= rect.left);
        assert!(knob_x(rect, 0.0) - half < rect.left + 4.0);
        assert!(knob_x(rect, 1.0) + half <= rect.right);
        assert!(knob_x(rect, 1.0) + half > rect.right - 4.0);
        let centre = (rect.left + rect.right) / 2.0;
        assert!((knob_x(rect, 0.5) - centre).abs() <= 0.5);
    }

    #[test]
    fn toggle_on_paints_accent() {
        let theme = Theme::new(false, Color::rgb(0x0067c0));
        let (w, h) = (80, 40);
        let mut pixels = vec![0u32; (w * h) as usize];
        let mut surface = surface(&mut pixels, w, h);
        let rect = Rect::new(10.0, 10.0, 50.0, 30.0);
        paint_toggle(
            &mut surface.as_canvas(),
            Px {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            Dpi::new(96),
            theme,
            rect,
            ToggleState {
                on: true,
                progress: 1.0,
                hover: false,
                enabled: true,
            },
        );
        // Left part of the track, far from the knob, which sits at the right end.
        assert_eq!(pixels[(20 * w + 20) as usize], pixel(theme.accent));
    }

    fn paint_on(w: i32, h: i32, dpi: u32, clip: Px, rect: Rect, theme: Theme) -> Vec<u32> {
        let mut pixels = vec![0u32; (w * h) as usize];
        let mut surface = surface(&mut pixels, w, h);
        paint_toggle(
            &mut surface.as_canvas(),
            clip,
            Dpi::new(dpi),
            theme,
            rect,
            ToggleState {
                on: true,
                progress: 0.0,
                hover: false,
                enabled: true,
            },
        );
        pixels
    }

    #[test]
    fn toggle_track_spans_scaled_device_pixels() {
        let theme = Theme::new(false, Color::rgb(0x0067c0));
        let (w, h) = (200, 100);
        let rect = Rect::new(10.0, 10.0, 10.0 + TOGGLE_WIDTH, 10.0 + TOGGLE_HEIGHT);
        let full = Px {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // Track spans x 20..100 and y 20..60 at 192 dpi. Knob (progress 0) is at the left.
        let p = paint_on(w, h, 192, full, rect, theme);
        let row = |y: i32, x: i32| p[(y * w + x) as usize];
        assert_eq!(row(40, 95), pixel(theme.accent));
        assert_eq!(row(40, 83), pixel(theme.accent));
        assert_eq!(row(40, 105), 0);
        assert_eq!(row(40, 15), 0);
        assert_eq!(row(15, 60), 0);
        assert_eq!(row(65, 60), 0);
    }

    #[test]
    fn toggle_respects_the_clip() {
        let theme = Theme::new(false, Color::rgb(0x0067c0));
        let (w, h) = (80, 40);
        let rect = Rect::new(10.0, 10.0, 50.0, 30.0);
        let clip = Px {
            left: 0,
            top: 0,
            right: 32,
            bottom: h,
        };
        let p = paint_on(w, h, 96, clip, rect, theme);
        assert_eq!(p[(20 * w + 30) as usize], pixel(theme.accent));
        for y in 0..h {
            for x in 32..w {
                assert_eq!(p[(y * w + x) as usize], 0, "({x},{y})");
            }
        }
    }

    #[test]
    fn blur_preserves_constant_edges_and_single_pixel_strips() {
        for (w, h) in [(1, 1), (3, 1), (7, 9)] {
            let input = vec![widen(0xb19d20); w * h];
            let mut out = vec![0; w * h];
            box_pass(&input, &mut out, w, h, 4);
            assert_eq!(input, out);
        }
    }

    #[test]
    fn blur_of_a_step_stays_monotonic_without_overshoot() {
        let w = 40;
        let mut input: Vec<u64> = (0..w)
            .map(|x| widen(if x < 20 { 0x102030 } else { 0xe0d0c0 }))
            .collect();
        let mut tmp = vec![0; w];
        for _ in 0..3 {
            box_pass(&input, &mut tmp, w, 1, 4);
            box_pass(&tmp, &mut input, 1, w, 4);
        }
        let reds: Vec<u32> = input.iter().map(|&v| narrow(v) >> 16).collect();
        assert!(reds.windows(2).all(|p| p[0] <= p[1]));
        assert_eq!((reds[0], reds[w - 1]), (0x10, 0xe0));
    }

    #[test]
    fn constant_source_composites_to_a_constant() {
        for tw in [2, 3, 9] {
            let texels = vec![0x3a7bd5; tw];
            let mut out = vec![0; 4 * (tw - 1)];
            expand(&texels, &mut out);
            assert!(out.iter().all(|&p| p == 0x3a7bd5));
        }
        let (a, b) = (0x000000, 0xffffff);
        let mut out = [0; 4];
        expand(&[a, b], &mut out);
        assert_eq!(out, [0x202020, 0x606060, 0x9f9f9f, 0xdfdfdf]);
    }

    #[test]
    fn corner_coverage_is_symmetric() {
        assert_eq!(coverage(0, 0, 6), 0);
        assert_eq!(coverage(0, 6, 6), 255);
        assert!((1..255).contains(&coverage(1, 1, 6)));
        assert_eq!(coverage(2, 1, 6), coverage(1, 2, 6));
    }

    #[test]
    fn corner_cutouts_lose_the_content_beneath() {
        let (w, h) = (200, 100);
        let rect = Px {
            left: 20,
            top: 10,
            right: 180,
            bottom: 70,
        };
        let corners = [
            (rect.left, rect.top),
            (rect.right - 1, rect.top),
            (rect.left, rect.bottom - 1),
            (rect.right - 1, rect.bottom - 1),
        ];
        for (style, cleared) in [
            (Glass::Floating, true),
            (Glass::Field, true),
            (Glass::Sheet, false),
        ] {
            let mut pixels = vec![0x336699; (w * h) as usize];
            let mut surface = surface(&mut pixels, w, h);
            let mut material = Material::default();
            material.begin(w as u32, h as u32, theme(false, true));
            let clip = Px {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            material.draw(&mut surface, rect, clip, 20, style, Dpi::new(96));
            material.finish();
            for (x, y) in corners {
                // A shadow may darken the pixel; content left in place stays
                // dark red-wise, the near-white ambient does not.
                let red = pixels[(y * w + x) as usize] >> 16 & 0xff;
                assert_eq!(red > 0x33, cleared, "{style:?} corner ({x}, {y})");
            }
        }
    }

    #[test]
    fn clipped_glass_keeps_a_straight_edge_at_the_clip() {
        let (w, h) = (200, 100);
        let mut pixels = vec![0x336699; (w * h) as usize];
        let mut surface = surface(&mut pixels, w, h);
        let mut material = Material::default();
        material.begin(w as u32, h as u32, theme(false, true));
        let rect = Px {
            left: 20,
            top: 10,
            right: 180,
            bottom: 70,
        };
        let clip = Px {
            left: 0,
            top: 0,
            right: w,
            bottom: 40,
        };
        material.draw(&mut surface, rect, clip, 20, Glass::Floating, Dpi::new(96));
        material.finish();
        // Row 39 is above the lower corner arcs: the glass reaches its left edge.
        assert_ne!(pixels[(39 * w + 21) as usize], 0x336699);
        assert_ne!(pixels[(39 * w + 178) as usize], 0x336699);
        // Nothing is written below the clip.
        assert!(
            pixels[(40 * w) as usize..(41 * w) as usize]
                .iter()
                .all(|&p| p == 0x336699)
        );
    }

    #[test]
    fn shadow_mask_stays_inside_its_bounds() {
        let shadow = Shadow::new(20, 12, 77);
        assert_eq!(shadow.mask.len(), (shadow.size * shadow.size) as usize);
        assert!(shadow.mask.iter().all(|&a| a <= 77));
        assert_eq!(shadow.mask[0], 77);
        assert_eq!(*shadow.mask.last().unwrap(), 0);
        // Painting near and across the canvas edges neither panics nor leaves the clip.
        let (w, h) = (90, 70);
        for (left, top) in [(-30, -20), (10, 10), (60, 40), (80, 60)] {
            let mut pixels = vec![0xffffff; (w * h) as usize];
            let mut surface = surface(&mut pixels, w, h);
            let rect = Px {
                left,
                top,
                right: left + 70,
                bottom: top + 50,
            };
            let clip = Px {
                left: 5,
                top: 5,
                right: 85,
                bottom: 65,
            };
            shadow.paint(&mut surface.as_canvas(), rect, clip, 4);
            for (i, &p) in pixels.iter().enumerate() {
                let (x, y) = (i as i32 % w, i as i32 / w);
                let inside = x >= clip.left && x < clip.right && y >= clip.top && y < clip.bottom;
                assert!(inside || p == 0xffffff);
            }
        }
    }

    #[test]
    fn opaque_fallback_and_field_are_solid() {
        let (w, h) = (120, 60);
        for (transparent, style) in [(false, Glass::Floating), (true, Glass::Field)] {
            let mut pixels = vec![0x336699; (w * h) as usize];
            let mut surface = surface(&mut pixels, w, h);
            let mut material = Material::default();
            let theme = theme(false, transparent);
            material.begin(w as u32, h as u32, theme);
            let rect = Px {
                left: 10,
                top: 10,
                right: 110,
                bottom: 50,
            };
            let bounds = surface.bounds();
            material.draw(&mut surface, rect, bounds, 12, style, Dpi::new(96));
            assert_eq!(pixels[(30 * w + 60) as usize], pixel(theme.surface));
        }
    }
}
