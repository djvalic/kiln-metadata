//! JPEG as Pillow 12.0.0 opens it (JpegImagePlugin.py's marker loop:
//! the mode, the ICC profile) and decodes it (JpegDecode.c through the
//! system libjpeg, csrc/kiln_shim.c)

use std::ffi::{c_int, c_ulong};

use super::{IResult, Img, Mode, Pix, Source, bail};

unsafe extern "C" {
    fn kj_decode(
        data: *const u8,
        len: c_ulong,
        scale: c_int,
        gray: c_int,
        out: *mut *mut u8,
        w: *mut c_int,
        h: *mut c_int,
        comps: *mut c_int,
    ) -> c_int;
    fn kj_free(p: *mut u8);
}

pub struct JpegFile {
    data: Vec<u8>,
}

fn be16(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}

/// JpegImageFile._open: markers up to the start of scan
pub fn open(data: Vec<u8>) -> IResult<Img> {
    let mut p = 2; // after SOI's 0xFFD8 (the third 0xFF starts the loop)
    let mut mode: Option<Mode> = None;
    let mut size = (0usize, 0usize);
    let mut icclist: Vec<Vec<u8>> = Vec::new();
    let mut icc: Option<Option<Vec<u8>>> = None;
    loop {
        // the loop reads byte by byte: 0xFF then the marker's second byte
        let Some(&b) = data.get(p) else { return bail("a JPEG without a scan") };
        if b != 0xff {
            p += 1;
            continue;
        }
        let Some(&m) = data.get(p + 1) else { return bail("a truncated JPEG") };
        let marker = 0xff00 | m as usize;
        match marker {
            0xff00 => {
                p += 2;
                continue;
            }
            0xffff => {
                // i in {0, 0xFFFF}: s = b"\xff", the loop goes on at the
                // second 0xFF
                p += 1;
                continue;
            }
            0xffc0..=0xfffe => {}
            _ => return bail("a JPEG without a marker where Pillow wants one"),
        }
        p += 2;
        // the handlers: those with no segment, the skipped ones, SOF, APP,
        // DQT, COM
        let no_segment = matches!(m, 0xc8 | 0xd0..=0xd9 | 0xf0..=0xfd);
        if no_segment {
            continue;
        }
        let Some(n) = be16(&data, p) else { return bail("a truncated JPEG segment") };
        if n < 2 {
            return bail("a JPEG segment with a bad length");
        }
        let Some(s) = data.get(p + 2..p + n) else { return bail("a truncated JPEG segment") };
        p += n;
        match m {
            // SOF0..SOF15 (not DHT, JPG, DAC) and DHP
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf | 0xde => {
                if s.len() < 6 {
                    return bail("a short JPEG frame header");
                }
                size = (be16(s, 3).unwrap(), be16(s, 1).unwrap());
                if s[0] != 8 {
                    return bail("a JPEG with other than 8-bit samples");
                }
                mode = Some(match s[5] {
                    1 => Mode::L,
                    3 => Mode::RGB,
                    _ => return bail("a CMYK or odd JPEG"),
                });
                if !matches!(m, 0xc0 | 0xc1 | 0xc2) {
                    return bail("a JPEG process libjpeg may not decode as Pillow's");
                }
                if !icclist.is_empty() {
                    // sorted by sequence number; all fragments or none
                    icclist.sort();
                    let prof = if icclist[0].get(13).copied() == Some(icclist.len() as u8)
                        && icclist.len() < 256
                    {
                        let mut v = Vec::new();
                        for c in &icclist {
                            v.extend_from_slice(&c[14..]);
                        }
                        Some(v)
                    } else {
                        None
                    };
                    icc = Some(prof);
                    icclist.clear();
                }
            }
            0xda => break,
            0xdb => {
                // DQT: Pillow checks the tables' lengths
                let mut q = s;
                while !q.is_empty() {
                    let prec = if q[0] / 16 == 0 { 1 } else { 2 };
                    let l = 1 + prec * 64;
                    if q.len() < l {
                        return bail("a bad JPEG quantization table");
                    }
                    q = &q[l..];
                }
            }
            0xe1 if s.starts_with(b"Exif\0\0") => return bail("a JPEG with EXIF"),
            0xe2 if s.starts_with(b"ICC_PROFILE\0") => {
                if s.len() < 14 {
                    return bail("a short ICC fragment");
                }
                icclist.push(s.to_vec());
            }
            0xe2 if s.starts_with(b"MPF\0") => return bail("an MPO file"),
            0xed if s.starts_with(b"Photoshop 3.0\0") => return bail("a JPEG with Photoshop data"),
            0xee if s.starts_with(b"Adobe") && s.len() < 7 => return bail("a short Adobe segment"),
            0xe0 if s.starts_with(b"JFIF") && s.len() < 7 => return bail("a short JFIF segment"),
            _ => {}
        }
    }
    let Some(mode) = mode else { return bail("a JPEG scan before a frame header") };
    Ok(Img {
        mode,
        size,
        src: Source::Jpeg(JpegFile { data }),
        im: None,
        palette: Vec::new(),
        transparency: None,
        icc: icc.flatten(),
        jpeg_scale: None,
    })
}

/// ImageFile.load with JpegDecode.c: rawmode "RGB" or "L", the draft
/// scale; the size the draft promised
pub fn load(f: &JpegFile, scale: usize, mode: Mode, size: (usize, usize)) -> IResult<Pix> {
    let (mut out, mut w, mut h, mut comps) = (std::ptr::null_mut(), 0, 0, 0);
    let r = unsafe {
        kj_decode(
            f.data.as_ptr(),
            f.data.len() as c_ulong,
            scale as c_int,
            (mode == Mode::L) as c_int,
            &mut out,
            &mut w,
            &mut h,
            &mut comps,
        )
    };
    if r != 0 {
        return bail(if r == 2 { "a truncated JPEG" } else { "a JPEG libjpeg refuses" });
    }
    let (w, h, comps) = (w as usize, h as usize, comps as usize);
    let raw = unsafe { std::slice::from_raw_parts(out, w * h * comps) }.to_vec();
    unsafe { kj_free(out) };
    if (w, h) != size || comps != if mode == Mode::L { 1 } else { 3 } {
        return bail("a JPEG decoded to another size than Pillow's draft");
    }
    let mut im = Pix::new(mode, w, h);
    if mode == Mode::L {
        im.px.copy_from_slice(&raw);
    } else {
        for i in 0..w * h {
            im.px[i * 4..i * 4 + 4].copy_from_slice(&[raw[i * 3], raw[i * 3 + 1], raw[i * 3 + 2], 255]);
        }
    }
    Ok(im)
}
