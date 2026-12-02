//! Kiln's kiln_3mf.py (Moonraker patch 0003: sliced .gcode.3mf uploads)
//! as the "3mf" subcommand:
//!
//!   kiln-metadata 3mf plan PATH NAME [PLATE|-] [FREE|-]
//!   kiln-metadata 3mf extract PATH PLATE DEST
//!
//! Exit 0 with one JSON line on stdout: plan's result
//! {"plates": [[N, "name.gcode"], ...], "single": bool}, extract's
//! {"done": true} (with "warning": TEXT when the md5 differs, which
//! kiln_3mf.py logs), or a ThreeMFError {"error": TEXT, "reason": R,
//! "status": S}. Exit 3: a case left to kiln_3mf.py (zip64, bzip2/lzma,
//! XML this reader does not take, ...), before anything was written.
//!
//! The zip is read as Python 3.14's zipfile reads it (the end record
//! search, the central directory walk, the extra-field check, local
//! headers, CRC at the end), streaming, so a big upload is not held in
//! memory.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;

use crate::md5::Md5;
use crate::py::{self, Int, Value};
use crate::pyre::{NOFLAGS, Regex};
use crate::zlib::{self, Inflate, Z_NO_FLUSH, Z_OK, Z_STREAM_END};

const SLICE_INFO: &str = "Metadata/slice_info.config";
const CHUNK: usize = 64 * 1024;
const MAX_ENTRIES: usize = 10000;
const MAX_GCODE: u64 = 2 * 1024 * 1024 * 1024;
const MAX_RATIO: u64 = 100;
const RATIO_FROM: u64 = 64 * 1024 * 1024;
const FREE_MARGIN: i128 = 64 * 1024 * 1024;
const MAX_SMALL: u64 = 1024 * 1024;

/// How the subcommand ends
enum End {
    /// ThreeMFError(message, reason, status)
    Err(String, &'static str, u16),
    /// left to kiln_3mf.py
    Defer(String),
}

fn err(m: String) -> End {
    End::Err(m, "bad_3mf", 400)
}

fn defer<T>(why: &str) -> Result<T, End> {
    Err(End::Defer(why.to_string()))
}

/// A central directory entry (zipfile.ZipInfo)
#[derive(Clone)]
struct Info {
    name: String,
    /// the name is not one this reader decodes (cp437 above ASCII): it
    /// matches nothing kiln_3mf.py looks for
    odd_name: bool,
    flags: u16,
    method: u16,
    crc: u32,
    csize: u64,
    size: u64,
    header_offset: u64,
    end_offset: u64,
}

/// zipfile.ZipFile(path): Err(None) is BadZipFile/OSError (kiln_3mf's "not
/// a zip archive"), Err(Some) a case left to kiln_3mf.py
struct Zip {
    f: File,
    infos: Vec<Info>,
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

fn read_at(f: &mut File, off: u64, n: usize) -> std::io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(off))?;
    let mut v = Vec::with_capacity(n);
    f.take(n as u64).read_to_end(&mut v)?;
    Ok(v)
}

impl Zip {
    /// _RealGetContents
    fn open(path: &str) -> Result<Zip, Option<String>> {
        let mut f = File::open(path).map_err(|_| None)?;
        let size = f.seek(SeekFrom::End(0)).map_err(|_| None)?;
        // _EndRecData
        if size < 22 {
            return Err(None);
        }
        let last = read_at(&mut f, size - 22, 22).map_err(|_| None)?;
        let (rec, loc) = if last[..4] == *b"PK\x05\x06" && last[20..] == [0, 0] {
            (last, size - 22)
        } else {
            let start = size.saturating_sub(65535 + 22);
            let data = read_at(&mut f, start, 65535 + 22).map_err(|_| None)?;
            let Some(i) = data.windows(4).rposition(|w| w == b"PK\x05\x06") else { return Err(None) };
            if i + 22 > data.len() {
                return Err(None);
            }
            (data[i..i + 22].to_vec(), start + i as u64)
        };
        // _EndRecData64: a zip64 locator before the record
        if loc >= 20 {
            let l = read_at(&mut f, loc - 20, 4).map_err(|_| None)?;
            if l == b"PK\x06\x07" {
                return Err(Some("a zip64 archive".into()));
            }
        }
        let size_cd = u32le(&rec, 12) as u64;
        let offset_cd = u32le(&rec, 16) as u64;
        let concat = loc as i128 - size_cd as i128 - offset_cd as i128;
        let start_dir = offset_cd as i128 + concat;
        if start_dir < 0 {
            return Err(None);
        }
        let cd = read_at(&mut f, start_dir as u64, size_cd as usize).map_err(|_| None)?;
        let mut infos = Vec::new();
        let mut p = 0usize;
        while (p as u64) < size_cd {
            if p + 46 > cd.len() {
                return Err(None); // Truncated central directory
            }
            if cd[p..p + 4] != *b"PK\x01\x02" {
                return Err(None);
            }
            let extract_version = cd[p + 6];
            let flags = u16le(&cd, p + 8);
            let method = u16le(&cd, p + 10);
            let crc = u32le(&cd, p + 16);
            let csize = u32le(&cd, p + 20) as u64;
            let usize_ = u32le(&cd, p + 24) as u64;
            let (nl, el, cl) = (u16le(&cd, p + 28) as usize, u16le(&cd, p + 30) as usize, u16le(&cd, p + 32) as usize);
            let header_offset = u32le(&cd, p + 42) as u64;
            if extract_version > 63 {
                return Err(Some("a zip version zipfile refuses".into()));
            }
            // fp.read(n) of the rest: short reads give short fields
            let take = |a: usize, n: usize| cd.get(a..(a + n).min(cd.len())).unwrap_or(&[]).to_vec();
            let raw = take(p + 46, nl);
            let extra = take(p + 46 + nl, el);
            let (name, odd_name) = if flags & 0x800 != 0 {
                match String::from_utf8(raw.clone()) {
                    Ok(s) => (s, false),
                    Err(_) => return Err(Some("a file name that is not UTF-8".into())),
                }
            } else if raw.is_ascii() {
                (String::from_utf8(raw.clone()).unwrap(), false)
            } else {
                (String::new(), true)
            };
            if name.contains('\0') {
                return Err(Some("a file name with a NUL".into()));
            }
            // _decodeExtra
            let mut e = &extra[..];
            while e.len() >= 4 {
                let (tp, ln) = (u16le(e, 0), u16le(e, 2) as usize);
                if ln + 4 > e.len() {
                    return Err(None); // Corrupt extra field
                }
                if tp == 0x0001 || tp == 0x7075 {
                    return Err(Some("a zip64 or Unicode path extra field".into()));
                }
                e = &e[ln + 4..];
            }
            let header_offset = (header_offset as i128 + concat) as u64;
            infos.push(Info {
                name,
                odd_name,
                flags,
                method,
                crc,
                csize,
                size: usize_,
                header_offset,
                end_offset: 0,
            });
            p += 46 + nl + el + cl;
        }
        // _end_offset: the next entry's header (or the directory)
        let mut order: Vec<usize> = (0..infos.len()).collect();
        order.sort_by_key(|&i| infos[i].header_offset);
        let mut end = start_dir as u64;
        for &i in order.iter().rev() {
            infos[i].end_offset = end;
            end = infos[i].header_offset;
        }
        Ok(Zip { f, infos })
    }

    /// NameToInfo[name] (the last entry of a name)
    fn get(&self, name: &str) -> Option<&Info> {
        self.infos.iter().rev().find(|i| !i.odd_name && i.name == name)
    }

    /// ZipFile.open(info) and read to the end, chunk by chunk into `out`;
    /// Err(Ok(msg)) is the exception text extract reports, Err(Err(why))
    /// a case left to kiln_3mf.py
    fn read(&mut self, info: &Info, out: &mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> Result<(), Result<String, String>> {
        let io = |e: std::io::Error| -> Result<String, String> { Err(format!("I/O: {e}")) };
        let h = read_at(&mut self.f, info.header_offset, 30).map_err(io)?;
        if h.len() < 30 || h[..4] != *b"PK\x03\x04" {
            return Err(Err("a bad local header".into()));
        }
        let (nl, el) = (u16le(&h, 26) as u64, u16le(&h, 28) as u64);
        let lflags = u16le(&h, 6);
        let fname = read_at(&mut self.f, info.header_offset + 30, nl as usize).map_err(io)?;
        if lflags & 0x20 != 0 || lflags & 0x40 != 0 || fname != info.name.as_bytes() {
            return Err(Err("a local header zipfile would refuse".into()));
        }
        let data_start = info.header_offset + 30 + nl + el;
        if data_start + info.csize > info.end_offset {
            return Err(Err("overlapped entries".into()));
        }
        if info.flags & 0x1 != 0 {
            return Err(Err("an encrypted entry".into()));
        }
        if info.method != 0 && info.method != 8 {
            return Err(Err("a compression this reader does not take".into()));
        }
        self.f.seek(SeekFrom::Start(data_start)).map_err(io)?;
        let mut left_c = info.csize;
        let mut left = info.size;
        let mut crc = 0u32;
        let mut z = if info.method == 8 { Some(Inflate::new(-15)) } else { None };
        let mut inbuf = vec![0u8; CHUNK];
        let mut outbuf = vec![0u8; CHUNK];
        let mut zeof = false;
        // ZipExtFile: data up to file_size, end when the stream or the
        // compressed bytes end
        while left > 0 && !zeof {
            let n = (left_c.min(CHUNK as u64)) as usize;
            if n == 0 {
                break;
            }
            let got = self.f.read(&mut inbuf[..n]).map_err(io)?;
            if got == 0 {
                return Err(Err("a truncated zip".into()));
            }
            left_c -= got as u64;
            match &mut z {
                None => {
                    let k = (got as u64).min(left) as usize;
                    crc = zlib::crc32(&inbuf[..k], crc);
                    out(&inbuf[..k]).map_err(io)?;
                    left -= k as u64;
                }
                Some(z) => {
                    let mut pos = 0;
                    loop {
                        let (r, iu, ou) = z.run(&inbuf[pos..got], &mut outbuf, Z_NO_FLUSH);
                        pos += iu;
                        let k = (ou as u64).min(left) as usize;
                        crc = zlib::crc32(&outbuf[..k], crc);
                        out(&outbuf[..k]).map_err(io)?;
                        left -= k as u64;
                        if r == Z_STREAM_END {
                            zeof = true;
                            break;
                        }
                        if r != Z_OK && r != zlib::Z_BUF_ERROR {
                            return Err(Err("a zlib error".into()));
                        }
                        if left == 0 || (pos >= got && ou < outbuf.len()) {
                            break;
                        }
                    }
                }
            }
        }
        if crc != info.crc {
            return Err(Ok(format!("Bad CRC-32 for file {}", kiln_py::repr_str(&info.name))));
        }
        Ok(())
    }
}

/// os.path.basename
fn base(name: &str) -> &str {
    py::basename(name)
}

/// stem(): dir/x.gcode.3mf -> dir/x; dir/x.3mf -> dir/x
fn stem(name: &str) -> String {
    let low = name.to_lowercase();
    for ext in [".gcode.3mf", ".3mf"] {
        if low.ends_with(ext) {
            let n = name.chars().count() - ext.len();
            return name.chars().take(n).collect();
        }
    }
    name.to_string()
}

/// out_name()
fn out_name(name: &str, plate: &Int, several: bool) -> Result<String, End> {
    let p = plate.to_str().map_err(|_| End::Defer("a plate number over 4300 digits".into()))?;
    Ok(format!("{}{}.gcode", stem(name), if several { format!("_plate{p}") } else { String::new() }))
}

/// A tiny XML reader for slice_info.config (ElementTree's elements and
/// attributes); None for anything it does not take (left to kiln_3mf.py)
struct Elem {
    name: String,
    attrs: Vec<(String, String)>,
    parent: Option<usize>,
}

/// XML 1.0's Char: expat refuses anything else, raw or as a character
/// reference (U+0000..U+001F but \t \n \r, U+FFFE, U+FFFF; a Rust char
/// is never a surrogate), and ElementTree raises
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{fffd}' | '\u{10000}'..)
}

fn xml_unescape(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let j = rest[i..].find(';')? + i;
        let ent = &rest[i + 1..j];
        let c = match ent {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ if ent.starts_with("#x") => char::from_u32(u32::from_str_radix(&ent[2..], 16).ok()?)?,
            _ if ent.starts_with('#') => char::from_u32(ent[1..].parse().ok()?)?,
            _ => return None,
        };
        if !xml_char(c) {
            return None;
        }
        out.push(c);
        rest = &rest[j + 1..];
    }
    out.push_str(rest);
    // attribute value normalisation
    Some(out.replace(['\t', '\n', '\r'], " "))
}

fn xml_parse(b: &[u8]) -> Option<Vec<Elem>> {
    let s = std::str::from_utf8(b).ok()?;
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    // ElementTree raises and _slice_info_plates gives []: left to
    // kiln_3mf.py (the same answer, and no guess about other encodings)
    if !s.chars().all(xml_char) {
        return None;
    }
    let mut elems: Vec<Elem> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut i = 0;
    let bs = s.as_bytes();
    let mut seen_root = false;
    let name_ok = |n: &str| {
        !n.is_empty()
            && n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    };
    while i < bs.len() {
        if bs[i] != b'<' {
            let j = s[i..].find('<').map_or(bs.len(), |k| i + k);
            let text = &s[i..j];
            if stack.is_empty() && !text.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                return None;
            }
            if text.contains('&') {
                xml_unescape(text)?;
            }
            i = j;
            continue;
        }
        let rest = &s[i..];
        if rest.starts_with("<?") {
            let j = rest.find("?>")?;
            let pi = &rest[2..j];
            if pi.starts_with("xml") {
                if i != 0 || (pi.contains("encoding") && !pi.to_ascii_lowercase().contains("utf-8")) {
                    return None;
                }
            }
            i += j + 2;
        } else if rest.starts_with("<!--") {
            let j = rest[4..].find("-->")?;
            i += 4 + j + 3;
        } else if rest.starts_with("<!") {
            // DOCTYPE, CDATA: not taken
            return None;
        } else if let Some(r) = rest.strip_prefix("</") {
            let j = r.find('>')?;
            let n = r[..j].trim_end_matches([' ', '\t', '\r', '\n']);
            let top = stack.pop()?;
            if elems[top].name != n {
                return None;
            }
            i += 2 + j + 1;
        } else {
            let j = rest.find('>')?;
            let mut body = &rest[1..j];
            let empty = body.ends_with('/');
            if empty {
                body = &body[..body.len() - 1];
            }
            let nend = body.find([' ', '\t', '\r', '\n']).unwrap_or(body.len());
            let name = &body[..nend];
            if !name_ok(name) {
                return None;
            }
            let mut attrs: Vec<(String, String)> = Vec::new();
            let mut a = body[nend..].trim_start_matches([' ', '\t', '\r', '\n']);
            while !a.is_empty() {
                let eq = a.find('=')?;
                let an = a[..eq].trim_end_matches([' ', '\t', '\r', '\n']);
                if !name_ok(an) || attrs.iter().any(|(k, _)| k == an) {
                    return None;
                }
                let v = a[eq + 1..].trim_start_matches([' ', '\t', '\r', '\n']);
                let q = v.chars().next()?;
                if q != '"' && q != '\'' {
                    return None;
                }
                let end = v[1..].find(q)? + 1;
                let raw = &v[1..end];
                if raw.contains('<') {
                    return None;
                }
                attrs.push((an.to_string(), xml_unescape(raw)?));
                let after = &v[end + 1..];
                let trimmed = after.trim_start_matches([' ', '\t', '\r', '\n']);
                if !trimmed.is_empty() && trimmed.len() == after.len() {
                    return None;
                }
                a = trimmed;
            }
            if stack.is_empty() {
                if seen_root {
                    return None;
                }
                seen_root = true;
            }
            elems.push(Elem { name: name.to_string(), attrs, parent: stack.last().copied() });
            if !empty {
                stack.push(elems.len() - 1);
            }
            i += j + 1;
        }
    }
    (stack.is_empty() && seen_root).then_some(elems)
}

/// _slice_info_plates
fn slice_info_plates(zip: &mut Zip) -> Result<Vec<Int>, End> {
    let Some(info) = zip.get(SLICE_INFO) else { return Ok(Vec::new()) };
    if info.size > MAX_SMALL {
        return Ok(Vec::new());
    }
    let info = info.clone();
    let mut data = Vec::new();
    match zip.read(&info, &mut |b| {
        data.extend_from_slice(b);
        Ok(())
    }) {
        Ok(()) => {}
        // zf.read errors are caught: no plates
        Err(Ok(_)) => return Ok(Vec::new()),
        Err(Err(why)) => return defer(&why),
    }
    let Some(elems) = xml_parse(&data) else { return defer("slice_info.config that this reader does not parse") };
    let mut plates = Vec::new();
    // root.iter("plate"), then p.iter("metadata") (descendants)
    for (pi, p) in elems.iter().enumerate() {
        if p.name != "plate" {
            continue;
        }
        for (mi, m) in elems.iter().enumerate() {
            if m.name != "metadata" || mi == pi {
                continue;
            }
            let mut up = m.parent;
            let mut inside = false;
            while let Some(u) = up {
                if u == pi {
                    inside = true;
                    break;
                }
                up = elems[u].parent;
            }
            if !inside {
                continue;
            }
            let get = |k: &str| m.attrs.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
            if get("key") == Some("index") {
                let v = get("value").unwrap_or("");
                if !v.is_empty() && v.chars().all(crate::is_digit) {
                    match Int::parse(v) {
                        Some(n) if v.chars().all(|c| py::digit_value(c).is_some()) => plates.push(n),
                        // int() of a superscript raises: not caught there
                        _ => return defer("a plate index int() refuses"),
                    }
                }
            }
        }
    }
    Ok(plates)
}

/// plan()
fn plan(path: &str, name: &str, plate: Option<Int>, free: Option<i128>) -> Result<Value, End> {
    let mut zip = match Zip::open(path) {
        Ok(z) => z,
        Err(None) => return Err(err(format!("{} is not a valid .3mf (not a zip archive)", base(name)))),
        Err(Some(why)) => return defer(&why),
    };
    if zip.infos.len() > MAX_ENTRIES {
        return Err(err(format!("{}: too many entries in the archive ({})", base(name), zip.infos.len())));
    }
    let re = Regex::new(r"^Metadata/plate_(\d+)\.gcode$", NOFLAGS).unwrap();
    // the plates dict: insertion order, a later entry replaces the info
    let mut plates: Vec<(Int, usize)> = Vec::new();
    for (k, info) in zip.infos.iter().enumerate() {
        if info.odd_name {
            continue;
        }
        if let Some(m) = re.search(&info.name) {
            let Some(n) = Int::parse(m.get(1).unwrap()) else { return defer("a plate number int() refuses") };
            match plates.iter_mut().find(|(p, _)| *p == n) {
                Some(e) => e.1 = k,
                None => plates.push((n, k)),
            }
        }
    }
    if plates.is_empty() {
        return Err(err(format!(
            "{} has no sliced plate (a project file): slice it, then send it again, as G-code or as a sliced .gcode.3mf",
            base(name)
        )));
    }
    let mut sorted: Vec<Int> = plates.iter().map(|(p, _)| p.clone()).collect();
    sorted.sort();
    let chosen: Vec<Int> = match plate {
        Some(p) => {
            if !plates.iter().any(|(q, _)| *q == p) {
                let list: Vec<String> = sorted.iter().map(|p| p.to_str().unwrap_or_default()).collect();
                return Err(err(format!(
                    "{}: plate {} is not sliced (sliced: {})",
                    base(name),
                    p.to_str().unwrap_or_default(),
                    list.join(", ")
                )));
            }
            vec![p]
        }
        None if plates.len() == 1 => vec![plates[0].0.clone()],
        None => {
            let listed: Vec<Int> =
                slice_info_plates(&mut zip)?.into_iter().filter(|p| plates.iter().any(|(q, _)| q == p)).collect();
            let mut set = listed.clone();
            set.sort();
            set.dedup();
            if set.len() == 1 { listed } else { sorted.clone() }
        }
    };
    let mut total: u64 = 0;
    for p in &chosen {
        let info = &zip.infos[plates.iter().find(|(q, _)| q == p).unwrap().1];
        let ps = p.to_str().unwrap_or_default();
        if info.flags & 0x1 != 0 {
            return Err(err(format!("{}: plate {ps} is encrypted", base(name))));
        }
        if ![0, 8, 12, 14].contains(&info.method) {
            return Err(err(format!("{}: plate {ps} uses an unsupported compression", base(name))));
        }
        if info.size > MAX_GCODE {
            return Err(err(format!("{}: plate {ps} is too large ({} bytes)", base(name), info.size)));
        }
        if info.size > RATIO_FROM && info.size > MAX_RATIO * info.csize.max(1) {
            return Err(err(format!("{}: plate {ps} unpacks to an implausible size", base(name))));
        }
        total += info.size;
    }
    if let Some(free) = free
        && total as i128 > free - FREE_MARGIN
    {
        return Err(End::Err(
            format!("{}: not enough free space for its G-code ({total} bytes)", base(name)),
            "no_space",
            507,
        ));
    }
    let several = chosen.len() > 1;
    let mut list = Vec::new();
    for p in &chosen {
        list.push(Value::List(vec![Value::Int(p.clone()), Value::Str(out_name(name, p, several)?)]));
    }
    Ok(Value::Dict(vec![("plates".into(), Value::List(list)), ("single".into(), Value::Bool(!several))]))
}

/// A temporary file next to dest (tempfile.mkstemp(prefix=".kiln3mf-"))
fn mkstemp(dir: &str) -> std::io::Result<(File, String)> {
    let mut r = [0u8; 6];
    File::open("/dev/urandom")?.read_exact(&mut r)?;
    for k in 0..100u8 {
        let name: String = r.iter().map(|b| format!("{:x}", (b ^ k) & 0xf)).collect();
        let p = format!("{dir}/.kiln3mf-{name}{k:02x}");
        match fs::OpenOptions::new().write(true).create_new(true).mode_compat(0o600).open(&p) {
            Ok(f) => return Ok((f, p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from_raw_os_error(17))
}

trait ModeCompat {
    fn mode_compat(&mut self, m: u32) -> &mut Self;
}

impl ModeCompat for fs::OpenOptions {
    fn mode_compat(&mut self, m: u32) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::mode(self, m)
    }
}

/// extract()
fn extract(path: &str, plate: &Int, dest: &str) -> Result<Value, End> {
    let ps = plate.to_str().map_err(|_| End::Defer("a plate number over 4300 digits".into()))?;
    let entry = format!("Metadata/plate_{ps}.gcode");
    let d = match py::dirname(dest) {
        "" => ".",
        d => d,
    };
    let os_err = |e: std::io::Error, file: &str| -> End {
        if e.raw_os_error() == Some(28) {
            End::Err(format!("plate {ps} could not be unpacked: not enough free space"), "no_space", 507)
        } else {
            End::Err(format!("plate {ps} could not be unpacked: {}", kiln_py::os_error(&e, file)), "unpack_failed", 500)
        }
    };
    // mkstemp is outside kiln_3mf's try: its error is no ThreeMFError
    let Ok((mut out, tmp)) = mkstemp(d) else { return defer("the temporary file cannot be made") };
    let result = (|| -> Result<Option<String>, End> {
        let mode = fs::metadata(path).map_err(|e| os_err(e, path))?.permissions().mode() & 0o777;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)).map_err(|e| os_err(e, &tmp))?;
        let mut zip = match Zip::open(path) {
            Ok(z) => z,
            Err(_) => return defer("the .3mf no longer opens as a zip"),
        };
        let Some(info) = zip.get(&entry) else {
            return Err(err(format!(
                "plate {ps} could not be unpacked: {}",
                kiln_py::repr_str(&format!("There is no item named {} in the archive", kiln_py::repr_str(&entry)))
            )));
        };
        let info = info.clone();
        let mut digest = Md5::new();
        // a write error: out.write's OSError (no file name in its text)
        let mut werr: Option<i32> = None;
        let r = zip.read(&info, &mut |b| {
            digest.update(b);
            out.write_all(b).inspect_err(|e| werr = e.raw_os_error())
        });
        if let Some(code) = werr {
            return Err(if code == 28 {
                End::Err(format!("plate {ps} could not be unpacked: not enough free space"), "no_space", 507)
            } else {
                End::Err(
                    format!("plate {ps} could not be unpacked: {}", kiln_py::os_error0(&std::io::Error::from_raw_os_error(code))),
                    "unpack_failed",
                    500,
                )
            });
        }
        match r {
            Ok(()) => {}
            Err(Ok(msg)) => return Err(err(format!("plate {ps} could not be unpacked: {msg}"))),
            Err(Err(why)) => return defer(&why),
        }
        out.flush().map_err(|e| os_err(e, &tmp))?;
        let mut want = None;
        if let Some(mi) = zip.get(&format!("{entry}.md5")) {
            if mi.size <= MAX_SMALL {
                let mi = mi.clone();
                let mut data = Vec::new();
                match zip.read(&mi, &mut |b| {
                    data.extend_from_slice(b);
                    Ok(())
                }) {
                    Ok(()) => {}
                    Err(Ok(msg)) => return Err(err(format!("plate {ps} could not be unpacked: {msg}"))),
                    Err(Err(why)) => return defer(&why),
                }
                // .decode("ascii", "ignore").strip().lower()
                let t: String = data.iter().filter(|b| b.is_ascii()).map(|&b| b as char).collect();
                want = Some(kiln_py::strip(&t).to_ascii_lowercase());
            }
        }
        let got = digest.hexdigest();
        let warning = match want {
            Some(w) if !w.is_empty() && w != got => {
                Some(format!("3mf {path}: plate {ps} md5 {got} differs from the archive's {w}"))
            }
            _ => None,
        };
        // shutil.move(tmp, dest): a rename in the same folder
        fs::rename(&tmp, dest).map_err(|e| os_err(e, &tmp))?;
        Ok(warning)
    })();
    drop(out);
    let _ = fs::remove_file(&tmp);
    let warning = result?;
    let mut d = vec![("done".to_string(), Value::Bool(true))];
    if let Some(w) = warning {
        d.push(("warning".into(), Value::Str(w)));
    }
    Ok(Value::Dict(d))
}

/// int(arg) for a plate or free-space argument, "-" for None
fn int_arg(a: Option<&String>) -> Result<Option<Int>, ()> {
    match a.map(String::as_str) {
        None | Some("-") => Ok(None),
        Some(s) => Int::parse(s).map(Some).ok_or(()),
    }
}

/// The "3mf" subcommand; the exit code
pub fn main(args: &[String]) -> i32 {
    let usage = "usage: kiln-metadata 3mf plan PATH NAME [PLATE|-] [FREE|-]\n       kiln-metadata 3mf extract PATH PLATE DEST";
    let res = match args.first().map(String::as_str) {
        Some("plan") if (3..=5).contains(&args.len()) => {
            let (Ok(plate), Ok(free)) = (int_arg(args.get(3)), int_arg(args.get(4))) else {
                eprintln!("{usage}");
                return 2;
            };
            let free = free.map(|f| f.to_u64().map(|v| v as i128).unwrap_or(i128::MAX));
            plan(&args[1], &args[2], plate, free)
        }
        Some("extract") if args.len() == 4 => {
            let Ok(Some(plate)) = int_arg(args.get(2)) else {
                eprintln!("{usage}");
                return 2;
            };
            extract(&args[1], &plate, &args[3])
        }
        _ => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let v = match res {
        Ok(v) => v,
        Err(End::Err(m, reason, status)) => Value::Dict(vec![
            ("error".into(), Value::Str(m)),
            ("reason".into(), Value::Str(reason.into())),
            ("status".into(), Value::Int(Int::small(status as i64))),
        ]),
        Err(End::Defer(why)) => {
            eprintln!("kiln-metadata: left to kiln_3mf.py: {why}");
            return crate::EXIT_DEFER;
        }
    };
    let mut s = String::new();
    if py::json_dumps(&mut s, &v).is_err() {
        return crate::EXIT_DEFER;
    }
    s.push('\n');
    let mut o = std::io::stdout().lock();
    if o.write_all(s.as_bytes()).and_then(|_| o.flush()).is_err() {
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    // expat: "not well-formed (invalid token)" / "reference to invalid
    // character number" for these; \t \n \r and U+0085 are taken
    #[test]
    fn xml_chars() {
        let doc = |v: &str| format!("<config><plate><metadata key=\"index\" value=\"{v}\"/></plate></config>");
        for bad in ["\x1c2", "2\x1f", "\x00", "\x0b", "&#x1c;", "&#31;", "&#0;", "&#xfffe;", "\u{ffff}"] {
            assert!(xml_parse(doc(bad).as_bytes()).is_none(), "{bad:?}");
        }
        assert!(xml_parse(b"<config>\x1d</config>").is_none());
        assert!(xml_parse(b"<config><!-- \x1e --></config>").is_none());
        for good in ["2", "\t2", "&#9;2", "&#x85;", "\u{85}", "\u{fffd}", "\u{10000}"] {
            assert!(xml_parse(doc(good).as_bytes()).is_some(), "{good:?}");
        }
    }
}
