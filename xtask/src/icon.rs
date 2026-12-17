//! `cargo xtask icon`: writes `crates/rtm/assets/rtm.ico` from the tray icon artwork.

use std::{error::Error, fs, path::Path};

/// Sizes stored in the icon; the largest one is PNG-encoded, the others are 32-bpp DIBs.
const SIZES: [u32; 5] = [16, 24, 32, 48, 256];

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/rtm/assets/rtm.ico");
    let images: Vec<(u32, Vec<u32>)> = SIZES
        .iter()
        .map(|&size| (size, rtm_ui::render_icon_rgba(size, false)))
        .collect();
    fs::write(&path, encode_ico(&images))?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Builds an ICO file from `(size, 0xAARRGGBB top-down pixels)`. Sizes of 256 or more are stored
/// as PNG, smaller ones as 32-bpp DIBs with an all-opaque AND mask.
pub(crate) fn encode_ico(images: &[(u32, Vec<u32>)]) -> Vec<u8> {
    let payloads: Vec<Vec<u8>> = images
        .iter()
        .map(|(size, pixels)| {
            if *size >= 256 {
                encode_png(*size, pixels)
            } else {
                encode_dib(*size, pixels)
            }
        })
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for ((size, _), payload) in images.iter().zip(&payloads) {
        let dimension = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dimension, dimension, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += payload.len();
    }
    for payload in payloads {
        out.extend_from_slice(&payload);
    }
    out
}

fn encode_dib(size: u32, pixels: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(size * 2).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for row in pixels.chunks(size as usize).rev() {
        for &pixel in row {
            out.extend_from_slice(&pixel.to_le_bytes());
        }
    }
    let mask_row = (size as usize).div_ceil(32) * 4;
    out.resize(out.len() + mask_row * size as usize, 0);
    out
}

/// Encodes an RGBA PNG using stored (uncompressed) deflate blocks, to avoid a PNG dependency.
fn encode_png(size: u32, pixels: &[u32]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((size as usize * 4 + 1) * size as usize);
    for row in pixels.chunks(size as usize) {
        raw.push(0);
        for &pixel in row {
            let [a, r, g, b] = pixel.to_be_bytes();
            raw.extend_from_slice(&[r, g, b, a]);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend_from_slice(&(block.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&size.to_be_bytes());
    header.extend_from_slice(&size.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &header);
    png_chunk(&mut out, b"IDAT", &zlib);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ico_directory_lists_every_image_with_valid_offsets() {
        let images: Vec<(u32, Vec<u32>)> = SIZES
            .iter()
            .map(|&size| (size, vec![0xff10_2030; (size * size) as usize]))
            .collect();
        let ico = encode_ico(&images);
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 5, 0]);
        let entry = |index: usize| &ico[6 + index * 16..22 + index * 16];
        assert_eq!(entry(0)[0], 16);
        assert_eq!(entry(4)[0], 0, "256 is stored as 0");
        for index in 0..5 {
            let bytes = entry(index);
            let length = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
            assert!(offset + length <= ico.len());
        }
        let png_offset = u32::from_le_bytes(entry(4)[12..16].try_into().unwrap()) as usize;
        assert_eq!(&ico[png_offset..png_offset + 8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn checksums_match_known_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
