//! extract_ufp: a Cura UFP (a zip) becomes the G-code file and its
//! thumbnail .thumbs/NAME.png. Python's zipfile is replaced by a small
//! reader for what UFP files are: stored or deflated members, no zip64, no
//! encryption. Anything else, and any damaged zip, is left to metadata.py
//! (exit 3) before a file is changed: metadata.py then reports it.

use std::fs;
use std::io::Write as _;
use std::path::Path;

use crate::{defer, exit_fail, log, log_traceback, py, zlib};

/// UFP_MODEL_PATH and UFP_THUMB_PATH
const MODEL: &str = "/3D/model.gcode";
const THUMB: &str = "/Metadata/thumbnail.png";

fn u16le(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}

fn u32le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

struct Member {
    name: String,
    method: usize,
    flags: usize,
    crc: u32,
    csize: usize,
    usize_: usize,
    local: usize,
}

/// The central directory, as zipfile reads it (the last entry of a name
/// wins); None for anything this reader does not take
fn members(z: &[u8]) -> Option<Vec<Member>> {
    // end of central directory: the last signature, comment up to 64 KiB
    let lo = z.len().saturating_sub(22 + 65535);
    let eocd = (lo..=z.len().checked_sub(22)?).rev().find(|&i| z[i..i + 4] == *b"PK\x05\x06")?;
    let (disk, cd_disk) = (u16le(z, eocd + 4)?, u16le(z, eocd + 6)?);
    let n = u16le(z, eocd + 10)?;
    let cd_size = u32le(z, eocd + 12)? as usize;
    let cd_off = u32le(z, eocd + 16)? as usize;
    if disk != 0 || cd_disk != 0 || n == 0xffff || cd_off == 0xffff_ffff {
        return None;
    }
    // zip64 locator before the end record
    if eocd >= 20 && z[eocd - 20..eocd - 16] == *b"PK\x06\x07" {
        return None;
    }
    // zipfile: concat = eocd - size_cd - offset_cd (data before the zip)
    if cd_off + cd_size != eocd {
        return None;
    }
    let mut out = Vec::new();
    let mut p = cd_off;
    for _ in 0..n {
        if z.get(p..p + 4)? != b"PK\x01\x02" {
            return None;
        }
        let flags = u16le(z, p + 8)?;
        let method = u16le(z, p + 10)?;
        let crc = u32le(z, p + 16)?;
        let csize = u32le(z, p + 20)? as usize;
        let usize_ = u32le(z, p + 24)? as usize;
        let (nl, el, cl) = (u16le(z, p + 28)?, u16le(z, p + 30)?, u16le(z, p + 32)?);
        let local = u32le(z, p + 42)? as usize;
        let raw = z.get(p + 46..p + 46 + nl)?;
        // utf-8 when flag 0x800, else cp437 (ASCII only here)
        let name = if flags & 0x800 != 0 {
            String::from_utf8(raw.to_vec()).ok()?
        } else if raw.is_ascii() {
            String::from_utf8(raw.to_vec()).ok()?
        } else {
            return None;
        };
        if csize == 0xffff_ffff || usize_ == 0xffff_ffff || local == 0xffff_ffff {
            return None;
        }
        out.push(Member { name, method, flags, crc, csize, usize_, local });
        p += 46 + nl + el + cl;
    }
    Some(out)
}

/// ZipFile.open(member).read(): the member's bytes, CRC checked
fn read_member(z: &[u8], m: &Member) -> Option<Vec<u8>> {
    if m.flags & 0x1 != 0 || !(m.method == 0 || m.method == 8) {
        return None;
    }
    let l = m.local;
    if z.get(l..l + 4)? != b"PK\x03\x04" {
        return None;
    }
    let (nl, el) = (u16le(z, l + 26)?, u16le(z, l + 28)?);
    if z.get(l + 30..l + 30 + nl)? != m.name.as_bytes() {
        return None;
    }
    let data = z.get(l + 30 + nl + el..l + 30 + nl + el + m.csize)?;
    let out = if m.method == 0 {
        data.to_vec()
    } else {
        let (d, left) = zlib::decompress_max(data, -15, m.usize_ + 1).ok()?;
        if left {
            return None;
        }
        d
    };
    (out.len() == m.usize_ && zlib::crc32(&out, 0) == m.crc).then_some(out)
}

/// tempfile.gettempdir()'s candidates: $TMPDIR, $TEMP, $TMP, /tmp,
/// /var/tmp, /usr/tmp, the current directory
fn temp_dir() -> String {
    let mut c: Vec<String> = ["TMPDIR", "TEMP", "TMP"].iter().filter_map(|v| std::env::var(v).ok()).collect();
    c.extend(["/tmp", "/var/tmp", "/usr/tmp"].map(String::from));
    c.push(std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or(".".into()));
    for d in c {
        let probe = format!("{d}/.kiln-metadata-{}", std::process::id());
        if fs::write(&probe, b"").is_ok() {
            let _ = fs::remove_file(&probe);
            return d;
        }
    }
    ".".into()
}

/// shutil.move(src, dst) for a file: os.rename, else copy2 and remove
fn shutil_move(src: &str, dst: &str) -> std::io::Result<()> {
    let dst = if Path::new(dst).is_dir() { py::path_join(dst, py::basename(src)) } else { dst.to_string() };
    match fs::rename(src, &dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            // copy2: the data, the mode and the times
            let meta = fs::metadata(src)?;
            fs::copy(src, &dst)?;
            let f = fs::File::options().write(true).open(&dst)?;
            f.set_times(fs::FileTimes::new().set_accessed(meta.accessed()?).set_modified(meta.modified()?))?;
            fs::remove_file(src)
        }
    }
}

/// extract_ufp
pub fn extract_ufp(ufp_path: &str, dest_path: &str) {
    if !fs::metadata(ufp_path).is_ok_and(|m| m.is_file()) {
        log(&format!("UFP file Not Found: {ufp_path}"));
        exit_fail();
    }
    let thumb_name = format!("{}.png", py::splitext_root(py::basename(dest_path)));
    let dest_thumb_dir = py::path_join(py::dirname(dest_path), ".thumbs");
    let dest_thumb_path = py::path_join(&dest_thumb_dir, &thumb_name);
    // read and check the whole zip before any file is written
    let Ok(z) = fs::read(ufp_path) else { defer("the UFP file cannot be read") };
    let Some(ms) = members(&z) else { defer("the UFP is not a zip this reader takes") };
    let find = |name: &str| ms.iter().rev().find(|m| m.name == name);
    let Some(model) = find(MODEL) else { defer("the UFP has no model") };
    let Some(model) = read_member(&z, model) else { defer("the UFP's model cannot be read") };
    let thumb = match find(THUMB) {
        Some(m) => match read_member(&z, m) {
            Some(t) => Some(t),
            None => defer("the UFP's thumbnail cannot be read"),
        },
        None => None,
    };
    drop(z);
    let result = (|| -> Result<(), (String, String)> {
        // tempfile.TemporaryDirectory() and zf.extract(): tmp/3D/model.gcode
        let tmp = format!("{}/tmp{:08x}", temp_dir(), std::process::id() ^ 0x5a5a_5a5a);
        let os = |e: std::io::Error, p: &str| ("OSError".to_string(), kiln_py::os_error(&e, p));
        fs::create_dir(&tmp).map_err(|e| os(e, &tmp))?;
        let res = (|| {
            let mpath = format!("{tmp}/3D/model.gcode");
            fs::create_dir_all(format!("{tmp}/3D")).map_err(|e| os(e, &mpath))?;
            fs::File::create(&mpath).and_then(|mut f| f.write_all(&model)).map_err(|e| os(e, &mpath))?;
            let mut tpath = String::new();
            if let Some(t) = &thumb {
                tpath = format!("{tmp}/Metadata/thumbnail.png");
                fs::create_dir_all(format!("{tmp}/Metadata")).map_err(|e| os(e, &tpath))?;
                fs::File::create(&tpath).and_then(|mut f| f.write_all(t)).map_err(|e| os(e, &tpath))?;
            }
            let mut dest = dest_path.to_string();
            if fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink()) {
                dest = fs::canonicalize(&dest).map(|p| p.to_string_lossy().into_owned()).unwrap_or(dest);
            }
            shutil_move(&mpath, &dest).map_err(|e| os(e, &mpath))?;
            if !tpath.is_empty() {
                if fs::metadata(&dest_thumb_dir).is_err() {
                    fs::create_dir(&dest_thumb_dir).map_err(|e| os(e, &dest_thumb_dir))?;
                }
                shutil_move(&tpath, &dest_thumb_path).map_err(|e| os(e, &tpath))?;
            }
            Ok(())
        })();
        let _ = fs::remove_dir_all(&tmp);
        res
    })();
    if let Err((exc, msg)) = result {
        log_traceback(&exc, &msg);
        exit_fail();
    }
    if fs::remove_file(ufp_path).is_err() {
        log(&format!("Error removing ufp file: {ufp_path}"));
    }
}
