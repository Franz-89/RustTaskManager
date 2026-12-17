//! Executable icon extraction (32×32) and conversion to premultiplied top-down BGRA.

use std::{ffi::c_void, mem::size_of, ptr::null_mut, sync::Arc};

use windows_sys::Win32::{
    Foundation::FALSE,
    Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, HBITMAP, HDC, ReleaseDC,
    },
    UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW},
};

use crate::model::Icon;

use super::process_info::to_wide_nul;

/// Target icon dimension in pixels.
const ICON_SIZE: i32 = 32;

/// Upper bound on extracted bitmap dimension to guard against malformed icons.
const MAX_ICON_DIM: u32 = 512;

struct OwnedIcon(HICON);

impl OwnedIcon {
    fn new(handle: HICON) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn raw(&self) -> HICON {
        self.0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid icon handle owned by this guard.
        unsafe {
            DestroyIcon(self.0);
        }
    }
}

struct OwnedBitmap(HBITMAP);

impl OwnedBitmap {
    fn new(handle: HBITMAP) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn raw(&self) -> HBITMAP {
        self.0
    }
}

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid GDI bitmap handle owned by this guard.
        unsafe {
            DeleteObject(self.0);
        }
    }
}

struct ScreenDc(HDC);

impl ScreenDc {
    fn acquire() -> Option<Self> {
        // SAFETY: Passing null acquires a DC for the entire screen.
        let hdc = unsafe { GetDC(null_mut()) };
        if hdc.is_null() { None } else { Some(Self(hdc)) }
    }

    fn raw(&self) -> HDC {
        self.0
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: `self.0` was acquired with `GetDC(null_mut())`.
        unsafe {
            ReleaseDC(null_mut(), self.0);
        }
    }
}

/// Extracts the first 32×32 icon from an executable file and converts it to
/// premultiplied top-down BGRA pixels. Returns `None` if the file has no icon.
pub(crate) fn extract_icon(path: &str) -> Option<Arc<Icon>> {
    let wide_path = to_wide_nul(path);
    let mut hicon: HICON = null_mut();
    let mut icon_id: u32 = 0;

    // SAFETY: `wide_path` is NUL-terminated UTF-16 and `hicon`/`icon_id` are valid pointers
    // for 1 requested icon.
    let extracted = unsafe {
        PrivateExtractIconsW(
            wide_path.as_ptr(),
            0,
            ICON_SIZE,
            ICON_SIZE,
            &mut hicon,
            &mut icon_id,
            1,
            0,
        )
    };
    if extracted == 0 || extracted == u32::MAX {
        return None;
    }

    let icon = OwnedIcon::new(hicon)?;
    hicon_to_bgra(icon.raw()).map(Arc::new)
}

fn hicon_to_bgra(hicon: HICON) -> Option<Icon> {
    let mut info = ICONINFO {
        fIcon: 0,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: null_mut(),
        hbmColor: null_mut(),
    };

    // SAFETY: `hicon` is a valid icon handle and `info` is writable.
    if unsafe { GetIconInfo(hicon, &mut info) } == FALSE {
        return None;
    }

    // Wrap both bitmaps immediately so they are always destroyed on every exit path.
    let color_bmp = OwnedBitmap::new(info.hbmColor);
    let mask_bmp = OwnedBitmap::new(info.hbmMask);

    let dc = ScreenDc::acquire()?;

    if let Some(color) = color_bmp {
        let (width, height) = bitmap_dimensions(color.raw())?;
        let mut color_pixels = read_top_down_bgra(dc.raw(), color.raw(), width, height)?;
        let mask_pixels = mask_bmp
            .as_ref()
            .and_then(|m| read_top_down_bgra(dc.raw(), m.raw(), width, height));

        compose_color_icon(&mut color_pixels, mask_pixels.as_deref());
        Some(Icon {
            width,
            height,
            bgra: color_pixels.into_boxed_slice(),
        })
    } else if let Some(mask) = mask_bmp {
        // Monochrome icon: `hbmMask` stores the AND mask in the top half and the XOR mask
        // in the bottom half, so its height is `2 * icon_height`.
        let (width, double_height) = bitmap_dimensions(mask.raw())?;
        if double_height < 2 || !double_height.is_multiple_of(2) {
            return None;
        }
        let height = double_height / 2;
        let combined = read_top_down_bgra(dc.raw(), mask.raw(), width, double_height)?;
        let pixel_count = (width as usize).checked_mul(height as usize)?;
        let bgra = compose_monochrome_icon(&combined, pixel_count);
        Some(Icon {
            width,
            height,
            bgra: bgra.into_boxed_slice(),
        })
    } else {
        None
    }
}

fn bitmap_dimensions(hbm: HBITMAP) -> Option<(u32, u32)> {
    let mut bm = BITMAP {
        bmType: 0,
        bmWidth: 0,
        bmHeight: 0,
        bmWidthBytes: 0,
        bmPlanes: 0,
        bmBitsPixel: 0,
        bmBits: null_mut(),
    };
    // SAFETY: `hbm` is a valid bitmap handle and `bm` has size `size_of::<BITMAP>()`.
    let written = unsafe {
        GetObjectW(
            hbm,
            size_of::<BITMAP>() as i32,
            (&mut bm as *mut BITMAP).cast::<c_void>(),
        )
    };
    if written == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        return None;
    }
    let width = bm.bmWidth as u32;
    let height = bm.bmHeight.unsigned_abs();
    if width > MAX_ICON_DIM || height > MAX_ICON_DIM * 2 {
        return None;
    }
    Some((width, height))
}

fn read_top_down_bgra(hdc: HDC, hbm: HBITMAP, width: u32, height: u32) -> Option<Vec<u8>> {
    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut pixels = vec![0u8; byte_len];

    // SAFETY: `BITMAPINFO` is a plain C struct where zero-initialization is valid.
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        // Negative height requests a top-down DIB directly.
        biHeight: -(height as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };

    // SAFETY: `hdc` and `hbm` are valid GDI handles; `pixels` holds `width * height * 4`
    // bytes matching the 32-bpp `bmi` specification.
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            height,
            pixels.as_mut_ptr().cast::<c_void>(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }
    Some(pixels)
}

/// Premultiplies one 8-bit color channel by an 8-bit alpha value, rounding to nearest.
///
/// The result is guaranteed to be `<= a`, as required by Direct2D premultiplied alpha.
#[inline]
pub(crate) fn premultiply_channel(c: u8, a: u8) -> u8 {
    ((u16::from(c) * u16::from(a) + 127) / 255) as u8
}

/// Converts raw top-down BGRA pixels of a color icon into premultiplied BGRA in place.
///
/// If the color bitmap already contains any non-zero alpha byte, its alpha channel is
/// preserved and RGB channels are premultiplied. Otherwise (icons without an alpha
/// channel), opacity is taken from the 32-bpp expanded AND mask (`0` = opaque, non-zero
/// = transparent), or set to opaque if no mask was supplied.
pub(crate) fn compose_color_icon(color_bgra: &mut [u8], mask_bgra: Option<&[u8]>) {
    let (pixels, _) = color_bgra.as_chunks_mut::<4>();
    let has_alpha = pixels.iter().any(|px| px[3] != 0);
    if has_alpha {
        for px in pixels {
            let a = px[3];
            px[0] = premultiply_channel(px[0], a);
            px[1] = premultiply_channel(px[1], a);
            px[2] = premultiply_channel(px[2], a);
        }
    } else if let Some(mask) = mask_bgra {
        let (mask_pixels, _) = mask.as_chunks::<4>();
        for (px, m) in pixels.iter_mut().zip(mask_pixels) {
            // In an expanded 1-bpp AND mask, 0 (black) is opaque and 0xFF (white) is transparent.
            if m[0] != 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                px[3] = 0;
            } else {
                px[3] = 255;
            }
        }
    } else {
        for px in pixels {
            px[3] = 255;
        }
    }
}

/// Composes a monochrome icon from its top-down double-height mask bitmap (top half AND
/// mask, bottom half XOR mask) into premultiplied top-down BGRA.
pub(crate) fn compose_monochrome_icon(mask_and_xor: &[u8], pixel_count: usize) -> Vec<u8> {
    let half_bytes = pixel_count * 4;
    let mut out = vec![0u8; half_bytes];
    if mask_and_xor.len() < half_bytes * 2 {
        return out;
    }
    let (and_half, xor_half) = mask_and_xor.split_at(half_bytes);
    let (dst_pixels, _) = out.as_chunks_mut::<4>();
    let (and_pixels, _) = and_half.as_chunks::<4>();
    let (xor_pixels, _) = xor_half.as_chunks::<4>();
    for ((dst, and_px), xor_px) in dst_pixels.iter_mut().zip(and_pixels).zip(xor_pixels) {
        if and_px[0] == 0 {
            dst[0] = xor_px[0];
            dst[1] = xor_px[1];
            dst[2] = xor_px[2];
            dst[3] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_channel_exact_bounds_and_rounding() {
        assert_eq!(premultiply_channel(255, 0), 0);
        assert_eq!(premultiply_channel(0, 255), 0);
        assert_eq!(premultiply_channel(200, 255), 200);
        assert_eq!(premultiply_channel(255, 128), 128);
        assert_eq!(premultiply_channel(100, 128), 50);

        for c in 0..=255u8 {
            for a in 0..=255u8 {
                assert!(premultiply_channel(c, a) <= a);
            }
        }
    }

    #[test]
    fn compose_color_icon_premultiplies_when_alpha_present() {
        // Two pixels: semi-transparent red (BGRA = 0,0,255,128) and transparent blue.
        let mut color = vec![0, 0, 255, 128, 255, 0, 0, 0];
        // Mask says everything transparent, but must be ignored because alpha is present.
        let mask = vec![255, 255, 255, 0, 255, 255, 255, 0];
        compose_color_icon(&mut color, Some(&mask));
        assert_eq!(color, vec![0, 0, 128, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn compose_color_icon_uses_mask_when_alpha_missing() {
        // Two pixels with alpha == 0: first opaque in mask (black), second transparent (white).
        let mut color = vec![10, 20, 30, 0, 40, 50, 60, 0];
        let mask = vec![0, 0, 0, 0, 255, 255, 255, 0];
        compose_color_icon(&mut color, Some(&mask));
        assert_eq!(color, vec![10, 20, 30, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn compose_monochrome_icon_applies_and_xor_halves() {
        // 2 pixels: pixel 0 opaque white (AND=0, XOR=255), pixel 1 transparent (AND=255, XOR=0).
        let combined = [
            // AND half
            0, 0, 0, 0, 255, 255, 255, 0, // XOR half
            255, 255, 255, 0, 0, 0, 0, 0,
        ];
        assert_eq!(
            compose_monochrome_icon(&combined, 2),
            vec![255, 255, 255, 255, 0, 0, 0, 0]
        );
    }

    #[test]
    fn live_extract_icon_from_explorer() {
        let icon = extract_icon(r"C:\Windows\explorer.exe");
        if let Some(icon) = icon {
            assert_eq!(icon.width, 32);
            assert_eq!(icon.height, 32);
            assert_eq!(icon.bgra.len(), 32 * 32 * 4);
        }
    }
}
