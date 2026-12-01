//! Pillow's libImaging/Resample.c (8 bits per channel), Reduce.c,
//! Geometry.c's NEAREST affine scale, Crop.c and Convert.c's
//! premultiplication, with C's types: float boxes, double filters, int
//! fixed-point sums, UINT32 reduce sums.

use super::{Mode, Pix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Bicubic,
    Lanczos,
}

impl Filter {
    /// Image._filters_support / the C filter's support
    pub fn support(self) -> f64 {
        match self {
            Filter::Nearest => 0.0,
            Filter::Bicubic => 2.0,
            Filter::Lanczos => 3.0,
        }
    }

    fn eval(self, x: f64) -> f64 {
        match self {
            Filter::Bicubic => bicubic_filter(x),
            Filter::Lanczos => lanczos_filter(x),
            Filter::Nearest => unreachable!(),
        }
    }
}

/// bicubic_filter (a = -0.5)
fn bicubic_filter(x: f64) -> f64 {
    let a = -0.5;
    let x = if x < 0.0 { -x } else { x };
    if x < 1.0 {
        return ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0;
    }
    if x < 2.0 {
        return (((x - 5.0) * x + 8.0) * x - 4.0) * a;
    }
    0.0
}

/// sinc_filter: libm sin, as the C
fn sinc_filter(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x * std::f64::consts::PI;
    x.sin() / x
}

/// lanczos_filter (truncated sinc)
fn lanczos_filter(x: f64) -> f64 {
    if (-3.0..3.0).contains(&x) {
        return sinc_filter(x) * sinc_filter(x / 3.0);
    }
    0.0
}

const PRECISION_BITS: u32 = 32 - 8 - 2;

/// clip8: the lookup table of (in >> PRECISION_BITS)
#[inline]
fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// precompute_coeffs: (ksize, bounds as (xmin, xmax) pairs, coefficients)
fn precompute_coeffs(in_size: i32, in0: f32, in1: f32, out_size: i32, f: Filter) -> (usize, Vec<i32>, Vec<f64>) {
    let scale = (in1 - in0) as f64 / out_size as f64;
    let filterscale = if scale < 1.0 { 1.0 } else { scale };
    let support = f.support() * filterscale;
    let ksize = (support.ceil() as i32 * 2 + 1) as usize;
    let mut kk = vec![0.0f64; out_size as usize * ksize];
    let mut bounds = vec![0i32; out_size as usize * 2];
    for xx in 0..out_size {
        let center = in0 as f64 + (xx as f64 + 0.5) * scale;
        let mut ww = 0.0f64;
        let ss = 1.0 / filterscale;
        let mut xmin = (center - support + 0.5) as i32;
        if xmin < 0 {
            xmin = 0;
        }
        let mut xmax = (center + support + 0.5) as i32;
        if xmax > in_size {
            xmax = in_size;
        }
        xmax -= xmin;
        let k = &mut kk[xx as usize * ksize..(xx as usize + 1) * ksize];
        for x in 0..xmax {
            let w = f.eval(((x + xmin) as f64 - center + 0.5) * ss);
            k[x as usize] = w;
            ww += w;
        }
        for x in 0..xmax {
            if ww != 0.0 {
                k[x as usize] /= ww;
            }
        }
        bounds[xx as usize * 2] = xmin;
        bounds[xx as usize * 2 + 1] = xmax;
    }
    (ksize, bounds, kk)
}

/// normalize_coeffs_8bpc
fn normalize(kk: &[f64]) -> Vec<i32> {
    let one = (1i32 << PRECISION_BITS) as f64;
    kk.iter().map(|&k| if k < 0.0 { (-0.5 + k * one) as i32 } else { (0.5 + k * one) as i32 }).collect()
}

/// ImagingResampleHorizontal_8bpc
fn horizontal(out: &mut Pix, inp: &Pix, offset: usize, ksize: usize, bounds: &[i32], kk: &[i32]) {
    let half = 1i32 << (PRECISION_BITS - 1);
    let bands = inp.mode.bands();
    let ow = out.w;
    for yy in 0..out.h {
        let src = inp.row(yy + offset);
        let dst = out.row_mut(yy);
        for xx in 0..ow {
            let xmin = bounds[xx * 2] as usize;
            let xmax = bounds[xx * 2 + 1] as usize;
            let k = &kk[xx * ksize..];
            if inp.mode.pixel_size() == 1 {
                let mut ss0 = half;
                for x in 0..xmax {
                    ss0 = ss0.wrapping_add((src[x + xmin] as i32).wrapping_mul(k[x]));
                }
                dst[xx] = clip8(ss0);
                continue;
            }
            let mut ss = [half; 4];
            for x in 0..xmax {
                let p = &src[(x + xmin) * 4..(x + xmin) * 4 + 4];
                for c in 0..4 {
                    ss[c] = ss[c].wrapping_add((p[c] as i32).wrapping_mul(k[x]));
                }
            }
            dst[xx * 4..xx * 4 + 4].copy_from_slice(&pack_bands(bands, ss));
        }
    }
}

/// The 8bpc passes' output pixel: 2 bands are (b0, 0, 0, b3), 3 bands
/// (b0, b1, b2, 0)
fn pack_bands(bands: usize, ss: [i32; 4]) -> [u8; 4] {
    match bands {
        2 => [clip8(ss[0]), 0, 0, clip8(ss[3])],
        3 => [clip8(ss[0]), clip8(ss[1]), clip8(ss[2]), 0],
        _ => [clip8(ss[0]), clip8(ss[1]), clip8(ss[2]), clip8(ss[3])],
    }
}

/// ImagingResampleVertical_8bpc
fn vertical(out: &mut Pix, inp: &Pix, ksize: usize, bounds: &[i32], kk: &[i32]) {
    let half = 1i32 << (PRECISION_BITS - 1);
    let bands = inp.mode.bands();
    let ps = inp.mode.pixel_size();
    for yy in 0..out.h {
        let k = &kk[yy * ksize..];
        let ymin = bounds[yy * 2] as usize;
        let ymax = bounds[yy * 2 + 1] as usize;
        for xx in 0..out.w {
            if ps == 1 {
                let mut ss0 = half;
                for y in 0..ymax {
                    ss0 = ss0.wrapping_add((inp.row(y + ymin)[xx] as i32).wrapping_mul(k[y]));
                }
                out.row_mut(yy)[xx] = clip8(ss0);
                continue;
            }
            let mut ss = [half; 4];
            for y in 0..ymax {
                let p = &inp.row(y + ymin)[xx * 4..xx * 4 + 4];
                for c in 0..4 {
                    ss[c] = ss[c].wrapping_add((p[c] as i32).wrapping_mul(k[y]));
                }
            }
            out.row_mut(yy)[xx * 4..xx * 4 + 4].copy_from_slice(&pack_bands(bands, ss));
        }
    }
}

/// ImagingResample / ImagingResampleInner
pub fn resample(inp: &Pix, xsize: usize, ysize: usize, f: Filter, b: [f32; 4]) -> Pix {
    let need_horizontal = xsize != inp.w || b[0] != 0.0 || b[2] != xsize as f32;
    let need_vertical = ysize != inp.h || b[1] != 0.0 || b[3] != ysize as f32;
    let (ksize_h, bounds_h, kk_h) = precompute_coeffs(inp.w as i32, b[0], b[2], xsize as i32, f);
    let (ksize_v, mut bounds_v, kk_v) = precompute_coeffs(inp.h as i32, b[1], b[3], ysize as i32, f);
    let ybox_first = bounds_v[0];
    let ybox_last = bounds_v[ysize * 2 - 2] + bounds_v[ysize * 2 - 1];
    let mut cur: Option<Pix> = None;
    if need_horizontal {
        for i in 0..ysize {
            bounds_v[i * 2] -= ybox_first;
        }
        let mut tmp = Pix::new(inp.mode, xsize, (ybox_last - ybox_first) as usize);
        horizontal(&mut tmp, inp, ybox_first as usize, ksize_h, &bounds_h, &normalize(&kk_h));
        cur = Some(tmp);
    }
    if need_vertical {
        let src = cur.as_ref().unwrap_or(inp);
        let mut out = Pix::new(src.mode, src.w, ysize);
        vertical(&mut out, src, ksize_v, &bounds_v, &normalize(&kk_v));
        return out;
    }
    cur.unwrap_or_else(|| inp.clone())
}

/// ImagingCrop (inside the image)
pub fn crop(inp: &Pix, x0: usize, y0: usize, w: usize, h: usize) -> Pix {
    let ps = inp.mode.pixel_size();
    let mut out = Pix::new(inp.mode, w, h);
    for y in 0..h {
        out.row_mut(y).copy_from_slice(&inp.row(y + y0)[x0 * ps..(x0 + w) * ps]);
    }
    out
}

/// _resize with NEAREST: ImagingTransformAffine's pure scale
/// (ImagingScaleAffine, fill=1)
pub fn nearest(inp: &Pix, size: (usize, usize), b: [f32; 4]) -> Pix {
    let (xsize, ysize) = size;
    let a0 = (b[2] - b[0]) as f64 / xsize as f64;
    let a4 = (b[3] - b[1]) as f64 / ysize as f64;
    let (a2, a5) = (b[0] as f64, b[1] as f64);
    let ps = inp.mode.pixel_size();
    let mut out = Pix::new(inp.mode, xsize, ysize);
    // COORD(v): -1 below 0, else (int)v
    let coord = |v: f64| if v < 0.0 { -1 } else { v as i64 };
    let mut xintab = vec![0usize; xsize];
    let (mut xmin, mut xmax) = (xsize, 0usize);
    let mut xo = a2 + a0 * 0.5;
    for (x, slot) in xintab.iter_mut().enumerate() {
        let xin = coord(xo);
        if xin >= 0 && (xin as usize) < inp.w {
            xmax = x + 1;
            if x < xmin {
                xmin = x;
            }
            *slot = xin as usize;
        }
        xo += a0;
    }
    let mut yo = a5 + a4 * 0.5;
    for y in 0..ysize {
        let yi = coord(yo);
        if yi >= 0 && (yi as usize) < inp.h {
            let src = inp.row(yi as usize);
            let dst = out.row_mut(y);
            for x in xmin..xmax {
                dst[x * ps..(x + 1) * ps].copy_from_slice(&src[xintab[x] * ps..(xintab[x] + 1) * ps]);
            }
        }
        yo += a4;
    }
    out
}

/// division_UINT32(divider, 8): with C float maths
fn division(divider: u32) -> u32 {
    let max_dividend = (1u32 << 8).wrapping_mul(divider);
    let max_int: f32 = 4294967296.0;
    (max_int / max_dividend as f32) as u32
}

/// MAKE_UINT32 of four channel values, unmasked as in C
fn make_u32(c: [u32; 4]) -> [u8; 4] {
    (c[0] | c[1].wrapping_shl(8) | c[2].wrapping_shl(16) | c[3].wrapping_shl(24)).to_le_bytes()
}

/// ImagingReduce: box = (left, top, width, height)
pub fn reduce(inp: &Pix, xscale: usize, yscale: usize, b: [usize; 4]) -> Pix {
    let ow = (b[2] + xscale - 1) / xscale;
    let oh = (b[3] + yscale - 1) / yscale;
    let mut out = Pix::new(inp.mode, ow, oh);
    let ps = inp.mode.pixel_size();
    let bands = inp.mode.bands();
    let amend = (yscale * xscale / 2) as u32;
    let mult = division((yscale * xscale) as u32);
    // the specialised functions' final step
    let shift: Option<u32> = match (xscale, yscale) {
        (1, 2) | (2, 1) => Some(1),
        (2, 2) => Some(2),
        (4, 4) => Some(4),
        _ => None,
    };
    let finish = |s: u32| -> u32 {
        match shift {
            Some(k) => s.wrapping_add(amend) >> k,
            None => s.wrapping_add(amend).wrapping_mul(mult) >> 24,
        }
    };
    // the block sum of channel c (0 for image8)
    let sum = |x0: usize, x1: usize, y0: usize, y1: usize, c: usize| -> u32 {
        let mut s = 0u32;
        for yy in y0..y1 {
            let r = inp.row(yy);
            for xx in x0..x1 {
                s = s.wrapping_add(r[xx * ps + c] as u32);
            }
        }
        s
    };
    for y in 0..b[3] / yscale {
        let y0 = b[1] + y * yscale;
        for x in 0..b[2] / xscale {
            let x0 = b[0] + x * xscale;
            if ps == 1 {
                out.row_mut(y)[x] = finish(sum(x0, x0 + xscale, y0, y0 + yscale, 0)) as u8;
            } else {
                let c: Vec<u32> = (0..4).map(|c| finish(sum(x0, x0 + xscale, y0, y0 + yscale, c))).collect();
                let v = match bands {
                    2 => [c[0], 0, 0, c[3]],
                    3 => [c[0], c[1], c[2], 0],
                    _ => [c[0], c[1], c[2], c[3]],
                };
                out.row_mut(y)[x * 4..x * 4 + 4].copy_from_slice(&make_u32(v));
            }
        }
    }
    // ImagingReduceCorners: the last column and row
    let corner = |out: &mut Pix, x: usize, y: usize, x0: usize, x1: usize, y0: usize, y1: usize, scale: usize| {
        let m = division(scale as u32);
        let a = (scale / 2) as u32;
        let f = |s: u32| s.wrapping_add(a).wrapping_mul(m) >> 24;
        if ps == 1 {
            out.row_mut(y)[x] = f(sum(x0, x1, y0, y1, 0)) as u8;
        } else {
            let v = [0, 1, 2, 3].map(|c| f(sum(x0, x1, y0, y1, c)));
            out.row_mut(y)[x * 4..x * 4 + 4].copy_from_slice(&make_u32(v));
        }
    };
    if b[2] % xscale != 0 {
        let scale = (b[2] % xscale) * yscale;
        let x = b[2] / xscale;
        for y in 0..b[3] / yscale {
            let y0 = b[1] + y * yscale;
            corner(&mut out, x, y, b[0] + x * xscale, b[0] + b[2], y0, y0 + yscale, scale);
        }
    }
    if b[3] % yscale != 0 {
        let scale = xscale * (b[3] % yscale);
        let y = b[3] / yscale;
        for x in 0..b[2] / xscale {
            let x0 = b[0] + x * xscale;
            corner(&mut out, x, y, x0, x0 + xscale, b[1] + y * yscale, b[1] + b[3], scale);
        }
    }
    if b[2] % xscale != 0 && b[3] % yscale != 0 {
        let scale = (b[2] % xscale) * (b[3] % yscale);
        let (x, y) = (b[2] / xscale, b[3] / yscale);
        corner(&mut out, x, y, b[0] + x * xscale, b[0] + b[2], b[1] + y * yscale, b[1] + b[3], scale);
    }
    out
}

/// MULDIV255
#[inline]
fn muldiv255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    ((t >> 8) + t) >> 8
}

/// CLIP8 of an int
#[inline]
fn clip(v: u32) -> u8 {
    v.min(255) as u8
}

/// ImagingConvert between LA/La and RGBA/RGBa (rgbA2rgba, rgba2rgbA,
/// lA2la, la2lA)
pub fn convert(inp: &Pix, to: Mode) -> Pix {
    let mut out = Pix::new(to, inp.w, inp.h);
    for (o, i) in out.px.chunks_exact_mut(4).zip(inp.px.chunks_exact(4)) {
        let a = i[3] as u32;
        match (inp.mode, to) {
            (Mode::RGBA, Mode::RGBa) => {
                o[0] = muldiv255(i[0] as u32, a) as u8;
                o[1] = muldiv255(i[1] as u32, a) as u8;
                o[2] = muldiv255(i[2] as u32, a) as u8;
                o[3] = i[3];
            }
            (Mode::RGBa, Mode::RGBA) => {
                if a == 255 || a == 0 {
                    o[..3].copy_from_slice(&i[..3]);
                } else {
                    for c in 0..3 {
                        o[c] = clip((255 * i[c] as u32) / a);
                    }
                }
                o[3] = i[3];
            }
            (Mode::LA, Mode::La) => {
                let p = muldiv255(i[0] as u32, a) as u8;
                o.copy_from_slice(&[p, p, p, i[3]]);
            }
            (Mode::La, Mode::LA) => {
                let p = if a == 255 || a == 0 { i[0] } else { clip((255 * i[0] as u32) / a) };
                o.copy_from_slice(&[p, p, p, i[3]]);
            }
            _ => unreachable!("convert {:?} to {:?}", inp.mode, to),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn division_values() {
        // (UINT32)(4294967296.0f / (256 * n)) in C
        assert_eq!(division(4), 4194304);
        assert_eq!(division(9), 1864135);
        assert_eq!(division(16), 1048576);
    }
}
