//! PNG as Pillow 12.0.0 reads and writes it (PngImagePlugin.py,
//! ZipDecode.c, Unpack.c, ZipEncode.c, Pack.c)

use super::{IResult, Img, Mode, Pix, Source, Transparency, bail};
use crate::zlib::{self, Deflate, Inflate, Z_FILTERED, Z_DEFAULT_STRATEGY, Z_FINISH, Z_NO_FLUSH, Z_OK, Z_STREAM_END};

/// What _open found: the IHDR, the chunks Pillow keeps, where the image
/// data is
pub struct PngFile {
    w: usize,
    h: usize,
    depth: u8,
    color: u8,
    /// the IDAT chunks' data (consecutive chunks, as load_read reads them)
    idat: Vec<u8>,
}

fn be32(b: &[u8], i: usize) -> usize {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap()) as usize
}

fn be16(b: &[u8], i: usize) -> i64 {
    u16::from_be_bytes(b[i..i + 2].try_into().unwrap()) as i64
}

/// _MODES: (mode, rawmode bits per pixel) for (depth, color type)
fn mode_of(depth: u8, color: u8) -> Option<(Mode, usize)> {
    Some(match (depth, color) {
        (1, 0) => (Mode::One, 1),
        (2, 0) => (Mode::L, 2),
        (4, 0) => (Mode::L, 4),
        (8, 0) => (Mode::L, 8),
        (8, 2) => (Mode::RGB, 24),
        (16, 2) => (Mode::RGB, 48),
        (1, 3) => (Mode::P, 1),
        (2, 3) => (Mode::P, 2),
        (4, 3) => (Mode::P, 4),
        (8, 3) => (Mode::P, 8),
        (8, 4) => (Mode::LA, 16),
        // "LA;16B" read as RGBA
        (16, 4) => (Mode::RGBA, 32),
        (8, 6) => (Mode::RGBA, 32),
        (16, 6) => (Mode::RGBA, 64),
        _ => return None,
    })
}

/// _simple_palette: re.match(b"^\xff*\x00\xff*$", s) (`$` also before
/// a final b"\n")
fn simple_palette(s: &[u8]) -> bool {
    let core = s.strip_suffix(b"\n").unwrap_or(s);
    core.iter().filter(|&&b| b == 0).count() == 1 && core.iter().all(|&b| b == 0 || b == 0xff)
}

/// PngImageFile._open and the chunks load_end reads after the image
/// data (they update the same info dict)
pub fn open(data: Vec<u8>) -> IResult<Img> {
    let mut p = 8;
    let mut ihdr: Option<(usize, usize, u8, u8)> = None;
    let mut palette: Option<Vec<u8>> = None;
    let mut trns: Option<Transparency> = None;
    let mut icc: Option<Vec<u8>> = None;
    let mut idat: Vec<u8> = Vec::new();
    let mut seen_idat = false;
    let mut after_idat = false;
    loop {
        if p + 8 > data.len() {
            if seen_idat {
                // load_end: a short read ends the chunks without an error
                break;
            }
            return bail("a truncated PNG");
        }
        let len = be32(&data, p);
        let cid: [u8; 4] = data[p + 4..p + 8].try_into().unwrap();
        if !cid.iter().all(|c| c.is_ascii_alphabetic()) {
            return bail("a PNG chunk with a bad name");
        }
        let start = p + 8;
        let Some(end) = start.checked_add(len).filter(|&e| e + 4 <= data.len()) else {
            return bail("a truncated PNG chunk");
        };
        let s = &data[start..end];
        // CRCs are checked up to the first IDAT (ChunkStream.crc), not
        // for it and not after it
        if !seen_idat && &cid != b"IDAT" {
            let crc = u32::from_be_bytes(data[end..end + 4].try_into().unwrap());
            if zlib::crc32(s, zlib::crc32(&cid, 0)) != crc {
                return bail("a PNG chunk with a bad CRC");
            }
        }
        p = end + 4;
        match &cid {
            b"IHDR" if !seen_idat => {
                if ihdr.is_some() || len < 13 {
                    return bail("an odd PNG header");
                }
                if s[12] != 0 {
                    return bail("an interlaced PNG");
                }
                if s[11] != 0 || s[10] != 0 {
                    return bail("an unknown PNG filter or compression");
                }
                ihdr = Some((be32(s, 0), be32(s, 4), s[8], s[9]));
            }
            b"IDAT" => {
                if after_idat {
                    return bail("PNG image data in two places");
                }
                seen_idat = true;
                idat.extend_from_slice(s);
            }
            b"IEND" => break,
            _ => {
                if seen_idat {
                    after_idat = true;
                }
                handle_info(&cid, s, ihdr, &mut palette, &mut trns, &mut icc, seen_idat)?;
            }
        }
    }
    let Some((w, h, depth, color)) = ihdr else { return bail("a PNG without a header") };
    if !seen_idat {
        return bail("a PNG without image data");
    }
    let Some((mode, _)) = mode_of(depth, color) else { return bail("a PNG mode this port does not take") };
    let mut pal = Vec::new();
    if mode == Mode::P {
        // ImagePalette.raw("RGB", PLTE), put into the image at load
        match palette {
            Some(pl) if pl.len() <= 768 => pal = pl[..pl.len() / 3 * 3].to_vec(),
            _ => return bail("a palette PNG without a usable palette"),
        }
        if pal.is_empty() {
            return bail("a palette PNG with an empty palette");
        }
    }
    Ok(Img {
        mode,
        size: (w, h),
        src: Source::Png(PngFile { w, h, depth, color, idat }),
        im: None,
        palette: pal,
        transparency: trns,
        icc,
        jpeg_scale: None,
    })
}

/// The chunk handlers that change what save() writes (PLTE, tRNS, iCCP);
/// the other known chunks only fill info; unknown ones are skipped
#[allow(clippy::too_many_arguments)]
fn handle_info(
    cid: &[u8; 4],
    s: &[u8],
    ihdr: Option<(usize, usize, u8, u8)>,
    palette: &mut Option<Vec<u8>>,
    trns: &mut Option<Transparency>,
    icc: &mut Option<Vec<u8>>,
    after_idat: bool,
) -> IResult<()> {
    let mode = ihdr.and_then(|(_, _, d, c)| mode_of(d, c)).map(|m| m.0);
    match cid {
        b"PLTE" => {
            if !after_idat && mode == Some(Mode::P) {
                *palette = Some(s.to_vec());
            }
        }
        b"tRNS" => match mode {
            Some(Mode::P) => {
                if simple_palette(s) {
                    *trns = Some(Transparency::Int(s.iter().position(|&b| b == 0).unwrap() as i64));
                } else {
                    *trns = Some(Transparency::Bytes(s.to_vec()));
                }
            }
            Some(Mode::One | Mode::L) => {
                if s.len() < 2 {
                    return bail("a short tRNS chunk");
                }
                *trns = Some(Transparency::Int(be16(s, 0)));
            }
            Some(Mode::RGB) => {
                if s.len() < 6 {
                    return bail("a short tRNS chunk");
                }
                *trns = Some(Transparency::Rgb(be16(s, 0), be16(s, 2), be16(s, 4)));
            }
            _ => {}
        },
        b"iCCP" => {
            let Some(i) = s.iter().position(|&b| b == 0) else { return bail("an iCCP chunk without a name") };
            if s.get(i + 1) != Some(&0) {
                return bail("an iCCP chunk with another compression");
            }
            // _safe_zlib_decompress: zlib errors give no profile
            match zlib::decompress_max(&s[i + 2..], 15, 1024 * 1024) {
                Ok((v, false)) => *icc = Some(v),
                Ok((_, true)) => return bail("an iCCP profile over Pillow's limit"),
                Err(_) => *icc = None,
            }
        }
        // checked by Pillow's handlers (errors here would change the
        // outcome); kept simple: refused
        b"IHDR" => return bail("a second PNG header"),
        b"acTL" | b"fcTL" | b"fdAT" => return bail("an animated PNG"),
        b"zTXt" | b"iTXt" | b"eXIf" => return bail("a PNG text or EXIF chunk this port does not read"),
        b"sRGB" if s.is_empty() => return bail("a short sRGB chunk"),
        b"pHYs" if s.len() < 9 => return bail("a short pHYs chunk"),
        b"gAMA" if s.len() < 4 => return bail("a short gAMA chunk"),
        b"cHRM" if s.len() % 4 != 0 => return bail("an odd cHRM chunk"),
        _ => {
            // a critical chunk Pillow has no handler for is skipped like
            // any other; the text chunks need latin-1 keys (always)
            if cid[0] & 0x20 == 0 && !matches!(cid, b"PLTE" | b"IDAT" | b"IEND" | b"IHDR") {
                return bail("an unknown critical PNG chunk");
            }
        }
    }
    Ok(())
}

/// ImageFile.load with ZipDecode.c: inflate row by row, undo the filters,
/// unpack each row into the image
pub fn load(f: &PngFile) -> IResult<Pix> {
    let (mode, bits) = mode_of(f.depth, f.color).unwrap();
    let bytes = (bits * f.w).div_ceil(8);
    let bpp = bits.div_ceil(8);
    let mut im = Pix::new(mode, f.w, f.h);
    let mut z = Inflate::new(15);
    let mut buf = vec![0u8; bytes + 1];
    let mut prev = vec![0u8; bytes + 1];
    let mut pos = 0;
    for y in 0..f.h {
        let mut got = 0;
        let mut ended = false;
        while got < bytes + 1 {
            if pos >= f.idat.len() {
                return bail("truncated PNG image data");
            }
            let (r, iu, ou) = z.run(&f.idat[pos..], &mut buf[got..], Z_NO_FLUSH);
            pos += iu;
            got += ou;
            if r == Z_STREAM_END {
                ended = true;
                break;
            }
            if r != Z_OK {
                return bail("broken PNG image data");
            }
        }
        if got < bytes + 1 {
            return bail("PNG image data that ends in a row");
        }
        // the predictor
        match buf[0] {
            0 => {}
            1 => {
                for i in bpp + 1..=bytes {
                    buf[i] = buf[i].wrapping_add(buf[i - bpp]);
                }
            }
            2 => {
                for i in 1..=bytes {
                    buf[i] = buf[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 1..=bpp.min(bytes) {
                    buf[i] = buf[i].wrapping_add(prev[i] / 2);
                }
                for i in bpp + 1..=bytes {
                    buf[i] = buf[i].wrapping_add(((buf[i - bpp] as u32 + prev[i] as u32) / 2) as u8);
                }
            }
            4 => {
                for i in 1..=bpp.min(bytes) {
                    buf[i] = buf[i].wrapping_add(prev[i]);
                }
                for i in bpp + 1..=bytes {
                    let (a, b, c) = (buf[i - bpp] as i32, prev[i] as i32, prev[i - bpp] as i32);
                    let pa = (b - c).abs();
                    let pb = (a - c).abs();
                    let pc = (a + b - 2 * c).abs();
                    let pr = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    buf[i] = buf[i].wrapping_add(pr as u8);
                }
            }
            _ => return bail("a PNG row with an unknown filter"),
        }
        unpack(f.depth, f.color, &buf[1..], im.row_mut(y), f.w);
        // image and data end together, or the data ends after a whole row
        if ended && y + 1 < f.h {
            return bail("PNG image data that ends early");
        }
        std::mem::swap(&mut buf, &mut prev);
    }
    Ok(im)
}

/// Unpack.c for the PNG rawmodes
fn unpack(depth: u8, color: u8, inp: &[u8], out: &mut [u8], w: usize) {
    match (depth, color) {
        // "1": bits, msb first, set is 255
        (1, 0) => {
            for x in 0..w {
                out[x] = if inp[x / 8] & (0x80 >> (x % 8)) != 0 { 255 } else { 0 };
            }
        }
        // "L;2", "L;4": scaled to 0..255
        (2, 0) => {
            for x in 0..w {
                out[x] = ((inp[x / 4] >> (6 - 2 * (x % 4))) & 3) * 0x55;
            }
        }
        (4, 0) => {
            for x in 0..w {
                out[x] = ((inp[x / 2] >> (4 - 4 * (x % 2))) & 15) * 0x11;
            }
        }
        (8, 0) | (8, 3) => out[..w].copy_from_slice(&inp[..w]),
        // "P;1", "P;2", "P;4": the indices
        (1, 3) => {
            for x in 0..w {
                out[x] = (inp[x / 8] >> (7 - x % 8)) & 1;
            }
        }
        (2, 3) => {
            for x in 0..w {
                out[x] = (inp[x / 4] >> (6 - 2 * (x % 4))) & 3;
            }
        }
        (4, 3) => {
            for x in 0..w {
                out[x] = (inp[x / 2] >> (4 - 4 * (x % 2))) & 15;
            }
        }
        // "RGB": pad 255; "RGB;16B": the high bytes
        (8, 2) => {
            for x in 0..w {
                out[x * 4..x * 4 + 4].copy_from_slice(&[inp[x * 3], inp[x * 3 + 1], inp[x * 3 + 2], 255]);
            }
        }
        (16, 2) => {
            for x in 0..w {
                let i = &inp[x * 6..];
                out[x * 4..x * 4 + 4].copy_from_slice(&[i[0], i[2], i[4], 255]);
            }
        }
        // "LA": L, L, L, A; "LA;16B" into RGBA
        (8, 4) => {
            for x in 0..w {
                let (l, a) = (inp[x * 2], inp[x * 2 + 1]);
                out[x * 4..x * 4 + 4].copy_from_slice(&[l, l, l, a]);
            }
        }
        (16, 4) => {
            for x in 0..w {
                let i = &inp[x * 4..];
                out[x * 4..x * 4 + 4].copy_from_slice(&[i[0], i[0], i[0], i[2]]);
            }
        }
        (8, 6) => out[..w * 4].copy_from_slice(&inp[..w * 4]),
        (16, 6) => {
            for x in 0..w {
                let i = &inp[x * 8..];
                out[x * 4..x * 4 + 4].copy_from_slice(&[i[0], i[2], i[4], i[6]]);
            }
        }
        _ => unreachable!("mode_of took it"),
    }
}

fn putchunk(out: &mut Vec<u8>, cid: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(cid);
    out.extend_from_slice(data);
    let crc = zlib::crc32(data, zlib::crc32(cid, 0));
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Pack.c for the PNG rawmodes: one row
fn pack(raw: &str, row: &[u8], out: &mut [u8], w: usize) {
    match raw {
        // pack1: set bits for non-zero, msb first
        "1" | "P;1" => {
            out.iter_mut().for_each(|b| *b = 0);
            for x in 0..w {
                if row[x] != 0 {
                    out[x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        "P;2" => {
            out.iter_mut().for_each(|b| *b = 0);
            for x in 0..w {
                out[x / 4] |= (row[x] & 3) << (6 - 2 * (x % 4));
            }
        }
        "P;4" => {
            out.iter_mut().for_each(|b| *b = 0);
            for x in 0..w {
                out[x / 2] |= (row[x] & 15) << (4 - 4 * (x % 2));
            }
        }
        "L" | "P" => out[..w].copy_from_slice(&row[..w]),
        "LA" => {
            for x in 0..w {
                out[x * 2] = row[x * 4];
                out[x * 2 + 1] = row[x * 4 + 3];
            }
        }
        "RGB" => {
            for x in 0..w {
                out[x * 3..x * 3 + 3].copy_from_slice(&row[x * 4..x * 4 + 3]);
            }
        }
        "RGBA" => out[..w * 4].copy_from_slice(&row[..w * 4]),
        _ => unreachable!(),
    }
}

/// PngImagePlugin._save (no encoder options) with ImageFile._save's
/// encode loop and ZipEncode.c: the file's bytes
pub fn encode(
    im: &Pix,
    palette: &[u8],
    transparency: Option<&Transparency>,
    icc: Option<&[u8]>,
) -> IResult<Vec<u8>> {
    let mut colors = 256usize;
    let mut outmode: String = match im.mode {
        Mode::One => "1".into(),
        Mode::L => "L".into(),
        Mode::LA => "LA".into(),
        Mode::RGB => "RGB".into(),
        Mode::RGBA => "RGBA".into(),
        Mode::P => "P".into(),
        Mode::La | Mode::RGBa => return bail("saving a premultiplied mode"),
    };
    if im.mode == Mode::P {
        colors = (palette.len() / 3).clamp(1, 256);
        if colors <= 16 {
            let bits = if colors <= 2 {
                1
            } else if colors <= 4 {
                2
            } else {
                4
            };
            outmode = format!("P;{bits}");
        }
    }
    // _OUTMODES: rawmode, bit depth, colour type; the packer's bits
    let (depth, ctype, bits): (u8, u8, usize) = match outmode.as_str() {
        "1" => (1, 0, 1),
        "L" => (8, 0, 8),
        "LA" => (8, 4, 16),
        "P;1" => (1, 3, 1),
        "P;2" => (2, 3, 2),
        "P;4" => (4, 3, 4),
        "P" => (8, 3, 8),
        "RGB" => (8, 2, 24),
        "RGBA" => (8, 6, 32),
        _ => unreachable!(),
    };
    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(im.w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(im.h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[depth, ctype, 0, 0, 0]);
    putchunk(&mut out, b"IHDR", &ihdr);
    if let Some(icc) = icc.filter(|i| !i.is_empty()) {
        let mut d = b"ICC Profile\0\0".to_vec();
        d.extend_from_slice(&zlib::compress(icc));
        putchunk(&mut out, b"iCCP", &d);
    }
    if im.mode == Mode::P {
        let mut pb = palette[..(colors * 3).min(palette.len())].to_vec();
        pb.resize(colors * 3, 0);
        putchunk(&mut out, b"PLTE", &pb);
    }
    // `if transparency or transparency == 0`
    if let Some(t) = transparency {
        let o16 = |v: i64| (v as u16).to_be_bytes();
        match (im.mode, t) {
            (Mode::P, Transparency::Bytes(b)) => {
                if !b.is_empty() {
                    putchunk(&mut out, b"tRNS", &b[..colors.min(b.len())]);
                }
            }
            (Mode::P, Transparency::Int(v)) => {
                let v = (*v).clamp(0, 255) as usize;
                let mut alpha = vec![0xffu8; v];
                alpha.push(0);
                alpha.truncate(colors);
                putchunk(&mut out, b"tRNS", &alpha);
            }
            (Mode::One | Mode::L, Transparency::Int(v)) => {
                putchunk(&mut out, b"tRNS", &o16((*v).clamp(0, 65535)));
            }
            (Mode::RGB, Transparency::Rgb(r, g, b)) => {
                // o16 of each: struct.pack(">H") of a value above 65535
                // is an error in Pillow
                if [r, g, b].iter().any(|v| !(0..=65535).contains(*v)) {
                    return bail("an RGB transparency out of range");
                }
                let mut d = Vec::with_capacity(6);
                d.extend_from_slice(&o16(*r));
                d.extend_from_slice(&o16(*g));
                d.extend_from_slice(&o16(*b));
                putchunk(&mut out, b"tRNS", &d);
            }
            _ => return bail("a transparency this port does not save"),
        }
    }
    // ImageFile._save: encode(bufsize) until done, each call one IDAT
    let bufsize = 65536usize.max(im.w * 4);
    let raw = if outmode == "1" { "1" } else { outmode.as_str() };
    let mut enc = ZipEncoder::new(im, raw, bits, outmode != "P");
    loop {
        let (data, done) = enc.encode(bufsize)?;
        putchunk(&mut out, b"IDAT", &data);
        if done {
            break;
        }
    }
    putchunk(&mut out, b"IEND", b"");
    Ok(out)
}

/// ImagingZipEncode's state between encode() calls
struct ZipEncoder<'a> {
    im: &'a Pix,
    raw: &'a str,
    bytes: usize,
    bpp: usize,
    filter: bool,
    y: usize,
    state: u8,
    z: Deflate,
    buffer: Vec<u8>,
    previous: Vec<u8>,
    prior: Vec<u8>,
    up: Vec<u8>,
    paeth: Vec<u8>,
    /// the filtered row deflate has not taken all of (next_in)
    pending: Vec<u8>,
    pending_pos: usize,
}

fn dist(v: u8) -> i32 {
    if v < 128 { v as i32 } else { 256 - v as i32 }
}

impl<'a> ZipEncoder<'a> {
    fn new(im: &'a Pix, raw: &'a str, bits: usize, filter: bool) -> ZipEncoder<'a> {
        let bytes = (bits * im.w).div_ceil(8);
        // compress_level -1; Z_FILTERED for ZIP_PNG, default for "P"
        let strategy = if filter { Z_FILTERED } else { Z_DEFAULT_STRATEGY };
        let mut prior = vec![0u8; bytes + 1];
        let mut up = vec![0u8; bytes + 1];
        let mut paeth = vec![0u8; bytes + 1];
        prior[0] = 1;
        up[0] = 2;
        paeth[0] = 4;
        ZipEncoder {
            im,
            raw,
            bytes,
            bpp: bits.div_ceil(8),
            filter,
            y: 0,
            state: 1,
            z: Deflate::new(-1, 15, 9, strategy),
            buffer: vec![0u8; bytes + 1],
            previous: vec![0u8; bytes + 1],
            prior,
            up,
            paeth,
            pending: Vec::new(),
            pending_pos: 0,
        }
    }

    /// deflate the pending input into out[*used..]
    fn deflate(&mut self, out: &mut [u8], used: &mut usize, flush: i32) -> IResult<i32> {
        let (r, iu, ou) = self.z.run(&self.pending[self.pending_pos..], &mut out[*used..], flush);
        self.pending_pos += iu;
        *used += ou;
        if r < 0 && r != crate::zlib::Z_BUF_ERROR {
            return bail("a deflate error");
        }
        Ok(r)
    }

    /// One encode(bufsize) call: the bytes made and whether the stream
    /// ended
    fn encode(&mut self, bufsize: usize) -> IResult<(Vec<u8>, bool)> {
        let mut out = vec![0u8; bufsize];
        let mut used = 0;
        if self.pending_pos < self.pending.len() {
            self.deflate(&mut out, &mut used, Z_NO_FLUSH)?;
        }
        if self.state == 1 {
            while used < bufsize {
                if self.y >= self.im.h {
                    self.state = 2;
                    break;
                }
                pack(self.raw, self.im.row(self.y), &mut self.buffer[1..], self.im.w);
                self.y += 1;
                let mut which = 0u8;
                if self.filter {
                    let n = self.bytes;
                    let mut sum: i32 = (1..=n).map(|i| dist(self.buffer[i])).sum();
                    if sum > 0 {
                        let mut s = 0;
                        for i in 1..=n {
                            let v = self.buffer[i].wrapping_sub(self.previous[i]);
                            self.up[i] = v;
                            s += dist(v);
                        }
                        if s < sum {
                            which = 2;
                            sum = s;
                        }
                    }
                    if sum > 0 {
                        let mut s = 0;
                        for i in 1..=self.bpp.min(n) {
                            let v = self.buffer[i];
                            self.prior[i] = v;
                            s += dist(v);
                        }
                        for i in self.bpp + 1..=n {
                            let v = self.buffer[i].wrapping_sub(self.buffer[i - self.bpp]);
                            self.prior[i] = v;
                            s += dist(v);
                        }
                        if s < sum {
                            which = 1;
                            sum = s;
                        }
                    }
                    if sum > 0 {
                        let mut s = 0;
                        for i in 1..=self.bpp.min(n) {
                            let v = self.buffer[i].wrapping_sub(self.previous[i]);
                            self.paeth[i] = v;
                            s += dist(v);
                        }
                        for i in self.bpp + 1..=n {
                            let a = self.buffer[i - self.bpp] as i32;
                            let b = self.previous[i] as i32;
                            let c = self.previous[i - self.bpp] as i32;
                            let pa = (b - c).abs();
                            let pb = (a - c).abs();
                            let pc = (a + b - 2 * c).abs();
                            let pr = if pa <= pb && pa <= pc {
                                a
                            } else if pb <= pc {
                                b
                            } else {
                                c
                            };
                            let v = self.buffer[i].wrapping_sub(pr as u8);
                            self.paeth[i] = v;
                            s += dist(v);
                        }
                        if s < sum {
                            which = 4;
                        }
                    }
                }
                self.pending = match which {
                    0 => self.buffer.clone(),
                    1 => self.prior.clone(),
                    2 => self.up.clone(),
                    _ => self.paeth.clone(),
                };
                self.pending_pos = 0;
                self.deflate(&mut out, &mut used, Z_NO_FLUSH)?;
                std::mem::swap(&mut self.buffer, &mut self.previous);
            }
            if used == bufsize {
                out.truncate(used);
                return Ok((out, false));
            }
        }
        // state 2: flush
        while used < bufsize {
            let r = self.deflate(&mut out, &mut used, Z_FINISH)?;
            if r == Z_STREAM_END {
                out.truncate(used);
                return Ok((out, true));
            }
            if used == bufsize {
                break;
            }
        }
        out.truncate(used);
        Ok((out, false))
    }
}
