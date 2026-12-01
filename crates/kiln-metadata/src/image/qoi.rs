//! QoiImagePlugin.py (Pillow 12.0.0): the header and QoiDecoder.decode,
//! decoded at open (the result is the same; a short file is left to
//! metadata.py)

use super::{IResult, Img, Mode, Pix, Source, bail};

pub fn open(data: &[u8]) -> IResult<Img> {
    if data.len() < 14 {
        return bail("a short QOI header");
    }
    let w = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let h = u32::from_be_bytes(data[8..12].try_into().unwrap()) as usize;
    // channels: 3 is RGB, anything else RGBA
    let mode = if data[12] == 3 { Mode::RGB } else { Mode::RGBA };
    if w == 0 || h == 0 || w.saturating_mul(h) > super::MAX_IMAGE_PIXELS {
        return bail("a QOI image of no pixels or over Pillow's pixel limit");
    }
    let im = decode(&data[14..], w, h, mode)?;
    Ok(Img {
        mode,
        size: (w, h),
        src: Source::Loaded,
        im: Some(im),
        palette: Vec::new(),
        transparency: None,
        icc: None,
        jpeg_scale: None,
    })
}

/// QoiDecoder.decode, then set_as_raw (the "raw" decoder ignores data
/// beyond the image)
fn decode(d: &[u8], w: usize, h: usize, mode: Mode) -> IResult<Pix> {
    let bands = if mode == Mode::RGB { 3 } else { 4 };
    let dest_length = w * h * bands;
    let mut seen: [Option<[u8; 4]>; 64] = [None; 64];
    let mut prev = [0u8, 0, 0, 255];
    let mut data: Vec<u8> = Vec::with_capacity(dest_length);
    let mut p = 0;
    let mut next = |n: usize| -> IResult<&[u8]> {
        if p + n > d.len() {
            return bail("a truncated QOI image");
        }
        p += n;
        Ok(&d[p - n..p])
    };
    while data.len() < dest_length {
        let byte = next(1)?[0];
        let value: [u8; 4];
        if byte == 0b1111_1110 {
            let rgb = next(3)?;
            value = [rgb[0], rgb[1], rgb[2], prev[3]];
        } else if byte == 0b1111_1111 {
            let v = next(4)?;
            value = [v[0], v[1], v[2], v[3]];
        } else {
            match byte >> 6 {
                0 => value = seen[(byte & 0b0011_1111) as usize].unwrap_or([0, 0, 0, 0]),
                1 => {
                    value = [
                        prev[0].wrapping_add((byte & 0b0011_0000) >> 4).wrapping_sub(2),
                        prev[1].wrapping_add((byte & 0b0000_1100) >> 2).wrapping_sub(2),
                        prev[2].wrapping_add(byte & 0b0000_0011).wrapping_sub(2),
                        prev[3],
                    ]
                }
                2 => {
                    let second = next(1)?[0];
                    let dg = (byte & 0b0011_1111) as i32 - 32;
                    let dr = ((second & 0b1111_0000) >> 4) as i32 - 8;
                    let db = (second & 0b0000_1111) as i32 - 8;
                    let f = |c: u8, diff: i32| (c as i32 + dg + diff).rem_euclid(256) as u8;
                    value = [f(prev[0], dr), f(prev[1], 0), f(prev[2], db), prev[3]];
                }
                _ => {
                    // QOI_OP_RUN: the previous pixel, not added to the index
                    let run = (byte & 0b0011_1111) as usize + 1;
                    for _ in 0..run {
                        data.extend_from_slice(&prev[..bands]);
                    }
                    continue;
                }
            }
        }
        // _add_to_previous_pixels
        prev = value;
        let hv = (value[0] as usize * 3 + value[1] as usize * 5 + value[2] as usize * 7 + value[3] as usize * 11) % 64;
        seen[hv] = Some(value);
        data.extend_from_slice(&value[..bands]);
    }
    // unpack "RGB" (pad 255) or "RGBA"
    let mut im = Pix::new(mode, w, h);
    for i in 0..w * h {
        let s = &data[i * bands..i * bands + bands];
        let px = if bands == 3 { [s[0], s[1], s[2], 255] } else { [s[0], s[1], s[2], s[3]] };
        im.px[i * 4..i * 4 + 4].copy_from_slice(&px);
    }
    Ok(im)
}
