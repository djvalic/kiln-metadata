//! What metadata.py does with Pillow 12.0.0: Image.open of a PNG, JPEG or
//! QOI thumbnail, Image.thumbnail((32, 32)) (BICUBIC, or LANCZOS for
//! Cura's UFP thumbnail; reducing_gap 2.0) and Image.save(..., "PNG").
//! Ported from Pillow's Image.py, PngImagePlugin.py, JpegImagePlugin.py,
//! QoiImagePlugin.py and libImaging (Resample.c, Reduce.c, Geometry.c,
//! Convert.c, Unpack.c, Pack.c, ZipDecode.c, ZipEncode.c), with the same
//! zlib and libjpeg calls.
//!
//! Only well-formed files take this path. Anything Pillow might treat in
//! another way (other formats, damaged or truncated data, interlaced or
//! 16-bit grey PNGs, APNG, CMYK or EXIF JPEGs, images over Pillow's
//! decompression-bomb limit) is ImgError::Bail: metadata.py runs instead.

mod jpeg;
mod png;
mod qoi;
mod resample;

use std::fs;

pub use resample::Filter;

pub enum ImgError {
    /// left to metadata.py
    Bail(String),
    /// an OSError on a file (str(e) is logged)
    Os(std::io::Error, String),
}

pub type IResult<T> = Result<T, ImgError>;

pub fn bail<T>(why: impl Into<String>) -> IResult<T> {
    Err(ImgError::Bail(why.into()))
}

/// Pillow's image modes this port handles ("La" and "RGBa" are the
/// premultiplied modes Image.resize uses for LA and RGBA)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    One,
    L,
    P,
    LA,
    La,
    RGB,
    RGBA,
    RGBa,
}

impl Mode {
    /// bytes per pixel in memory (Pillow: 1 for image8, 4 otherwise)
    fn pixel_size(self) -> usize {
        match self {
            Mode::One | Mode::L | Mode::P => 1,
            _ => 4,
        }
    }

    /// Imaging bands
    fn bands(self) -> usize {
        match self {
            Mode::One | Mode::L | Mode::P => 1,
            Mode::LA | Mode::La => 2,
            Mode::RGB => 3,
            Mode::RGBA | Mode::RGBa => 4,
        }
    }
}

/// An Imaging core image: rows of pixel_size bytes per pixel
#[derive(Clone)]
pub struct Pix {
    pub mode: Mode,
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Pix {
    /// ImagingNew: zero-filled
    pub fn new(mode: Mode, w: usize, h: usize) -> Pix {
        Pix { mode, w, h, px: vec![0; w * h * mode.pixel_size()] }
    }

    fn row(&self, y: usize) -> &[u8] {
        let n = self.w * self.mode.pixel_size();
        &self.px[y * n..(y + 1) * n]
    }

    fn row_mut(&mut self, y: usize) -> &mut [u8] {
        let n = self.w * self.mode.pixel_size();
        &mut self.px[y * n..(y + 1) * n]
    }
}

/// info["transparency"]
#[derive(Clone, Debug)]
pub enum Transparency {
    Int(i64),
    Bytes(Vec<u8>),
    Rgb(i64, i64, i64),
}

/// Where the pixels come from until Image.load()
enum Source {
    Png(png::PngFile),
    Jpeg(jpeg::JpegFile),
    Loaded,
}

/// A PIL.Image.Image as metadata.py uses it
pub struct Img {
    mode: Mode,
    size: (usize, usize),
    src: Source,
    im: Option<Pix>,
    /// the palette of a "P" image: RGB bytes (getpalette("RGB"))
    palette: Vec<u8>,
    transparency: Option<Transparency>,
    icc: Option<Vec<u8>>,
    /// JpegImageFile.draft's scale (decoderconfig)
    jpeg_scale: Option<usize>,
}

/// Image.MAX_IMAGE_PIXELS (above it Pillow warns, at twice it refuses)
const MAX_IMAGE_PIXELS: usize = (1024 * 1024 * 1024 / 4 / 3) as usize;

fn open_data(data: Vec<u8>) -> IResult<Img> {
    let img = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png::open(data)?
    } else if data.starts_with(b"\xff\xd8\xff") {
        jpeg::open(data)?
    } else if data.starts_with(b"qoif") {
        qoi::open(&data)?
    } else {
        return bail("an image that is not PNG, JPEG or QOI");
    };
    let (w, h) = img.size;
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_IMAGE_PIXELS {
        return bail("an image of no pixels or over Pillow's pixel limit");
    }
    Ok(img)
}

/// Image.open(path)
pub fn open_path(path: &str) -> IResult<Img> {
    let data = fs::read(path).map_err(|e| ImgError::Os(e, path.to_string()))?;
    open_data(data)
}

/// Image.open(io.BytesIO(data))
pub fn open_bytes(data: Vec<u8>) -> IResult<Img> {
    open_data(data)
}

impl Img {
    pub fn width(&self) -> u32 {
        self.size.0 as u32
    }

    pub fn height(&self) -> u32 {
        self.size.1 as u32
    }

    /// Image.load()
    fn load(&mut self) -> IResult<()> {
        if self.im.is_some() {
            return Ok(());
        }
        let src = std::mem::replace(&mut self.src, Source::Loaded);
        let im = match src {
            Source::Png(p) => png::load(&p)?,
            Source::Jpeg(j) => jpeg::load(&j, self.jpeg_scale.unwrap_or(1), self.mode, self.size)?,
            Source::Loaded => unreachable!("Img without pixels"),
        };
        self.im = Some(im);
        Ok(())
    }

    /// Image.thumbnail(size, resample, reducing_gap=2.0)
    pub fn thumbnail(&mut self, x: usize, y: usize, filter: Filter) -> IResult<()> {
        let (w, h) = self.size;
        // preserve_aspect_ratio
        if x >= w && y >= h {
            return Ok(());
        }
        let aspect = w as f64 / h as f64;
        let (mut fx, mut fy) = (x, y);
        // round_aspect: max(min(floor, ceil, key=key), 1)
        let round_aspect = |number: f64, key: &dyn Fn(f64) -> f64| -> usize {
            let (f, c) = (number.floor(), number.ceil());
            let m = if key(c) < key(f) { c } else { f };
            (m as usize).max(1)
        };
        if x as f64 / y as f64 >= aspect {
            fx = round_aspect(y as f64 * aspect, &|n| (aspect - n / y as f64).abs());
        } else {
            fy = round_aspect(x as f64 / aspect, &|n| if n == 0.0 { 0.0 } else { (aspect - x as f64 / n).abs() });
        }
        let final_size = (fx, fy);
        // self.draft(None, (int(x * 2.0), int(y * 2.0))): JPEG only
        let mut boxf: Option<[f64; 4]> = None;
        if let Source::Jpeg(_) = self.src
            && self.jpeg_scale.is_none()
            && self.im.is_none()
        {
            let req = (x * 2, y * 2);
            let scale = (w / req.0).min(h / req.1);
            let s = [8usize, 4, 2, 1].into_iter().find(|&s| scale >= s).unwrap_or(1);
            self.size = (w.div_ceil(s), h.div_ceil(s));
            self.jpeg_scale = Some(s);
            boxf = Some([0.0, 0.0, w as f64 / s as f64, h as f64 / s as f64]);
        }
        if self.size != final_size {
            self.resize(final_size, filter, boxf, Some(2.0))?;
        }
        Ok(())
    }

    /// Image.resize(size, resample, box, reducing_gap); the result
    /// replaces this image (thumbnail's self.im = im.im)
    fn resize(&mut self, size: (usize, usize), filter: Filter, boxf: Option<[f64; 4]>, gap: Option<f64>) -> IResult<()> {
        self.load()?;
        let im = self.im.take().unwrap();
        let boxv = boxf.unwrap_or([0.0, 0.0, im.w as f64, im.h as f64]);
        let out = resize_core(im, size, filter, boxv, gap)?;
        self.size = (out.w, out.h);
        self.mode = out.mode;
        self.im = Some(out);
        Ok(())
    }

    /// Image.save(path, "PNG")
    pub fn save_png(&mut self, path: &str) -> IResult<()> {
        self.load()?;
        let im = self.im.as_ref().unwrap();
        let bytes = png::encode(im, &self.palette, self.transparency.as_ref(), self.icc.as_deref())?;
        fs::write(path, bytes).map_err(|e| ImgError::Os(e, path.to_string()))
    }
}

/// Image.resize on a loaded image (Image.py), the mode conversions around
/// it and ImagingResample/ImagingReduce/the NEAREST affine scale
fn resize_core(im: Pix, size: (usize, usize), filter: Filter, boxv: [f64; 4], gap: Option<f64>) -> IResult<Pix> {
    if (im.w, im.h) == size && boxv == [0.0, 0.0, im.w as f64, im.h as f64] {
        return Ok(im);
    }
    let mut filter = filter;
    if matches!(im.mode, Mode::One | Mode::P) {
        filter = Filter::Nearest;
    }
    if matches!(im.mode, Mode::LA | Mode::RGBA) && filter != Filter::Nearest {
        let (pre, back) = if im.mode == Mode::LA { (Mode::La, Mode::LA) } else { (Mode::RGBa, Mode::RGBA) };
        let p = resample::convert(&im, pre);
        let r = resize_core(p, size, filter, boxv, None)?;
        return Ok(resample::convert(&r, back));
    }
    let mut im = im;
    let mut boxv = boxv;
    if let Some(gap) = gap
        && filter != Filter::Nearest
    {
        // int(..) or 1
        let factor_x = (((boxv[2] - boxv[0]) / size.0 as f64 / gap) as i64).max(0);
        let factor_y = (((boxv[3] - boxv[1]) / size.1 as f64 / gap) as i64).max(0);
        let factor_x = if factor_x == 0 { 1 } else { factor_x };
        let factor_y = if factor_y == 0 { 1 } else { factor_y };
        if factor_x > 1 || factor_y > 1 {
            // _get_safe_box
            let support = filter.support() - 0.5;
            let scale_x = (boxv[2] - boxv[0]) / size.0 as f64;
            let scale_y = (boxv[3] - boxv[1]) / size.1 as f64;
            let (sx, sy) = (support * scale_x, support * scale_y);
            let rb = [
                ((boxv[0] - sx) as i64).max(0),
                ((boxv[1] - sy) as i64).max(0),
                (im.w as i64).min((boxv[2] + sx).ceil() as i64),
                (im.h as i64).min((boxv[3] + sy).ceil() as i64),
            ];
            im = reduce_image(im, (factor_x as usize, factor_y as usize), rb)?;
            boxv = [
                (boxv[0] - rb[0] as f64) / factor_x as f64,
                (boxv[1] - rb[1] as f64) / factor_y as f64,
                (boxv[2] - rb[0] as f64) / factor_x as f64,
                (boxv[3] - rb[1] as f64) / factor_y as f64,
            ];
        }
    }
    // _imaging.c _resize: the box as C floats
    let b = boxv.map(|v| v as f32);
    if size.0 < 1 || size.1 < 1 || b[0] < 0.0 || b[1] < 0.0 {
        return bail("a resize Pillow refuses");
    }
    if b[2] > im.w as f32 || b[3] > im.h as f32 || b[2] - b[0] < 0.0 || b[3] - b[1] < 0.0 {
        return bail("a resize box Pillow refuses");
    }
    let (xs, ys) = (size.0 as f32, size.1 as f32);
    if b[0] - (b[0] as i32) as f32 == 0.0
        && b[2] - b[0] == xs
        && b[1] - (b[1] as i32) as f32 == 0.0
        && b[3] - b[1] == ys
    {
        return Ok(resample::crop(&im, b[0] as usize, b[1] as usize, size.0, size.1));
    }
    if filter == Filter::Nearest {
        return Ok(resample::nearest(&im, size, b));
    }
    Ok(resample::resample(&im, size.0, size.1, filter, b))
}

/// Image.reduce(factor, box) for a mode without alpha (_imaging.c _reduce)
fn reduce_image(im: Pix, factor: (usize, usize), rb: [i64; 4]) -> IResult<Pix> {
    if factor == (1, 1) && rb == [0, 0, im.w as i64, im.h as i64] {
        return Ok(im);
    }
    if rb[0] < 0 || rb[1] < 0 || rb[2] > im.w as i64 || rb[3] > im.h as i64 || rb[2] <= rb[0] || rb[3] <= rb[1] {
        return bail("a reduce box Pillow refuses");
    }
    let (l, t) = (rb[0] as usize, rb[1] as usize);
    let (w, h) = ((rb[2] - rb[0]) as usize, (rb[3] - rb[1]) as usize);
    if factor == (1, 1) {
        return Ok(resample::crop(&im, l, t, w, h));
    }
    Ok(resample::reduce(&im, factor.0, factor.1, [l, t, w, h]))
}
