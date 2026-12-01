//! BaseSlicer.parse_thumbnails and Cura.parse_thumbnails: the thumbnails
//! in the G-code, written to .thumbs/ next to it, and the 32x32 miniature
//! made from the largest one (Pillow's Image.thumbnail, in image/).

use std::fs;
use std::io::Write as _;

use crate::image::{self, Filter, ImgError};
use crate::py::{self, Int, Value};
use crate::pyre::{Regex, NOFLAGS};
use crate::slicers::{R, Slicer, find_ints};
use crate::{Fail, log};

/// SUPPORTED_THUMB_FORMATS and FMT_CONV_MAP
const SUPPORTED: [&str; 3] = ["png", "jpg", "qoi"];

fn thumb_entry(w: Value, h: Value, size: u64, rel: &str) -> Value {
    Value::Dict(vec![
        ("width".into(), w),
        ("height".into(), h),
        ("size".into(), Value::Int(Int::small(size as i64))),
        ("relative_path".into(), Value::Str(rel.into())),
    ])
}

fn entry_size(v: &Value) -> i64 {
    if let Value::Dict(d) = v
        && let Some((_, Value::Int(i))) = d.iter().find(|(k, _)| k == "size")
    {
        return i.to_u64().unwrap_or(0) as i64;
    }
    0
}

fn entry_rel(v: &Value) -> String {
    if let Value::Dict(d) = v
        && let Some((_, Value::Str(s))) = d.iter().find(|(k, _)| k == "relative_path")
    {
        return s.clone();
    }
    String::new()
}

/// os.path.getsize
fn getsize(path: &str) -> R<u64> {
    fs::metadata(path).map(|m| m.len()).map_err(|e| Fail::os(&e, path))
}

fn img_err(e: ImgError) -> Fail {
    match e {
        ImgError::Bail(why) => Fail::Bail(why),
        ImgError::Os(e, path) => Fail::os(&e, &path),
    }
}

/// re.split(r"\r?\n", s)
fn split_lines(s: &str) -> Vec<&str> {
    let r = Regex::new(r"\r?\n", NOFLAGS).unwrap();
    let mut out = Vec::new();
    let mut last = 0;
    for m in r.find_iter(s) {
        out.push(&s[last..m.start()]);
        last = m.end();
    }
    out.push(&s[last..]);
    out
}

/// open(path, "wb") then f.write(base64.b64decode(data)): the file is
/// created (emptied) before the decode can fail
fn write_b64(path: &str, data: &str) -> R<()> {
    let mut f = fs::File::create(path).map_err(|e| Fail::os(&e, path))?;
    let bytes = py::b64decode(data.as_bytes()).map_err(|m| Fail::py("binascii.Error", &m))?;
    f.write_all(&bytes).map_err(|e| Fail::os(&e, path))
}

/// The miniature: Image.open(src), im.thumbnail((32, 32), filter),
/// im.save(dst, format="PNG"); (width, height) after the thumbnail
fn miniature(src: &str, dst: &str, filter: Filter) -> Result<(u32, u32), ImgError> {
    let mut im = image::open_path(src)?;
    im.thumbnail(32, 32, filter)?;
    im.save_png(dst)?;
    Ok((im.width(), im.height()))
}

/// BaseSlicer.parse_thumbnails
fn base_thumbnails(s: &Slicer) -> R<Option<Vec<Value>>> {
    let mut parsed: Vec<Value> = Vec::new();
    let mut has_miniature = false;
    let thumb_dir = py::path_join(py::dirname(&s.path), ".thumbs");
    // os.path.exists (follows links), then os.mkdir
    if fs::metadata(&thumb_dir).is_err() && fs::create_dir(&thumb_dir).is_err() {
        log(&format!("Unable to create thumb dir: {thumb_dir}"));
        return Ok(None);
    }
    let thumb_base = py::splitext_root(py::basename(&s.path)).to_string();
    let pattern = Regex::new(r"(thumbnail(?:_[A-Za-z0-9]+)?) begin([;/\+=\w\s]+?); \1 end", NOFLAGS).unwrap();
    for m in pattern.find_iter(s.file_data()) {
        let g1 = m.get(1).unwrap_or("");
        let ext = match g1.split_once('_') {
            Some((_, e)) if !e.is_empty() => e.to_ascii_lowercase(),
            _ => "png".to_string(),
        };
        if !SUPPORTED.contains(&ext.as_str()) {
            log(&format!("Unsupported thumbnail extension: {ext}"));
            continue;
        }
        let body = m.get(2).unwrap_or("").replace("; ", "");
        let lines = split_lines(&body);
        let info = find_ints(r"(%D)", lines[0]);
        let data: String = if lines.len() > 2 { lines[1..lines.len() - 1].concat() } else { String::new() };
        if info.len() != 3 {
            log(&format!("MetadataError: Error parsing thumbnail header: {}", lines[0]));
            continue;
        }
        let nchars = data.chars().count() as u64;
        if info[2].to_u64() != Some(nchars) {
            log(&format!(
                "MetadataError: Thumbnail Size Mismatch: detected {}, actual {}",
                info[2].to_str().map_err(|e| Fail::py("ValueError", &e))?,
                nchars
            ));
            continue;
        }
        let dest_ext = if ext == "qoi" { "png" } else { ext.as_str() };
        let w = info[0].to_str().map_err(|e| Fail::py("ValueError", &e))?;
        let h = info[1].to_str().map_err(|e| Fail::py("ValueError", &e))?;
        let thumb_name = format!("{thumb_base}-{w}x{h}.{dest_ext}");
        let thumb_path = py::path_join(&thumb_dir, &thumb_name);
        let rel_thumb_path = py::path_join(".thumbs", &thumb_name);
        if dest_ext != ext {
            // Image.open(io.BytesIO(base64.b64decode(..))).save(thumb_path)
            let bytes = py::b64decode(data.as_bytes()).map_err(|m| Fail::py("binascii.Error", &m))?;
            let mut im = image::open_bytes(bytes).map_err(img_err)?;
            im.save_png(&thumb_path).map_err(img_err)?;
        } else {
            write_b64(&thumb_path, &data)?;
        }
        parsed.push(thumb_entry(
            Value::Int(info[0].clone()),
            Value::Int(info[1].clone()),
            getsize(&thumb_path)?,
            &rel_thumb_path,
        ));
        if info[0].eq_small(32) && info[1].eq_small(32) {
            has_miniature = true;
        }
    }
    if parsed.is_empty() {
        return Ok(None);
    }
    if !has_miniature {
        // the largest thumbnail: the first with the biggest size
        let mut largest = &parsed[0];
        for item in &parsed {
            if entry_size(item) > entry_size(largest) {
                largest = item;
            }
        }
        let rel = entry_rel(largest);
        let full_name = rel.rsplit('/').next().unwrap_or("").to_string();
        let thumb_path = py::path_join(&thumb_dir, &full_name);
        let rel_small = py::path_join(".thumbs", &format!("{thumb_base}-32x32.png"));
        let small = py::path_join(&thumb_dir, &format!("{thumb_base}-32x32.png"));
        match miniature(&thumb_path, &small, Filter::Bicubic) {
            Ok((w, h)) => {
                let size = getsize(&small)?;
                parsed.insert(
                    0,
                    thumb_entry(Value::Int(Int::small(w as i64)), Value::Int(Int::small(h as i64)), size, &rel_small),
                );
            }
            Err(ImgError::Bail(why)) => return Err(Fail::Bail(why)),
            // logger.info(str(e))
            Err(ImgError::Os(e, path)) => log(&kiln_py::os_error(&e, &path)),
        }
    }
    Ok(Some(parsed))
}

/// parse_thumbnails of the slicer: Slic3rPE and Slic3r have none, Cura
/// falls back to the thumbnail a UFP left
pub fn parse_thumbnails(s: &Slicer) -> R<Option<Value>> {
    if !s.has_thumbnail_parser() {
        return Ok(None);
    }
    let thumbs = base_thumbnails(s)?;
    if thumbs.is_some() || !s.is_cura() {
        return Ok(thumbs.map(Value::List));
    }
    // Cura.parse_thumbnails
    let thumb_dir = py::path_join(py::dirname(&s.path), ".thumbs");
    let thumb_base = py::splitext_root(py::basename(&s.path)).to_string();
    let thumb_path = py::path_join(&thumb_dir, &format!("{thumb_base}.png"));
    let rel_full = py::path_join(".thumbs", &format!("{thumb_base}.png"));
    let rel_small = py::path_join(".thumbs", &format!("{thumb_base}-32x32.png"));
    let small = py::path_join(&thumb_dir, &format!("{thumb_base}-32x32.png"));
    if !fs::metadata(&thumb_path).is_ok_and(|m| m.is_file()) {
        return Ok(None);
    }
    let run = || -> Result<Vec<Value>, ImgError> {
        let mut im = image::open_path(&thumb_path)?;
        let full_size = fs::metadata(&thumb_path).map_err(|e| ImgError::Os(e, thumb_path.clone()))?.len();
        let mut thumbs = vec![thumb_entry(
            Value::Int(Int::small(im.width() as i64)),
            Value::Int(Int::small(im.height() as i64)),
            full_size,
            &rel_full,
        )];
        im.thumbnail(32, 32, Filter::Lanczos)?;
        im.save_png(&small)?;
        let size = fs::metadata(&small).map_err(|e| ImgError::Os(e, small.clone()))?.len();
        thumbs.insert(
            0,
            thumb_entry(Value::Int(Int::small(im.width() as i64)), Value::Int(Int::small(im.height() as i64)), size, &rel_small),
        );
        Ok(thumbs)
    };
    match run() {
        Ok(t) => Ok(Some(Value::List(t))),
        Err(ImgError::Bail(why)) => Err(Fail::Bail(why)),
        Err(ImgError::Os(e, path)) => {
            log(&kiln_py::os_error(&e, &path));
            Ok(None)
        }
    }
}
