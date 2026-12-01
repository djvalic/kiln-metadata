//! The system zlib through csrc/kiln_shim.c, and zlib.crc32

use std::ffi::{c_int, c_uint, c_void};

unsafe extern "C" {
    fn kz_deflate_new(level: c_int, wbits: c_int, memlevel: c_int, strategy: c_int) -> *mut c_void;
    fn kz_deflate(
        s: *mut c_void,
        input: *const u8,
        in_len: c_uint,
        in_used: *mut c_uint,
        out: *mut u8,
        out_len: c_uint,
        out_used: *mut c_uint,
        flush: c_int,
    ) -> c_int;
    fn kz_deflate_free(s: *mut c_void);
    fn kz_inflate_new(wbits: c_int) -> *mut c_void;
    fn kz_inflate(
        s: *mut c_void,
        input: *const u8,
        in_len: c_uint,
        in_used: *mut c_uint,
        out: *mut u8,
        out_len: c_uint,
        out_used: *mut c_uint,
        flush: c_int,
    ) -> c_int;
    fn kz_inflate_free(s: *mut c_void);
    fn kz_crc32(crc: std::ffi::c_ulong, buf: *const u8, len: c_uint) -> std::ffi::c_ulong;
}

pub const Z_NO_FLUSH: i32 = 0;
pub const Z_SYNC_FLUSH: i32 = 2;
pub const Z_FINISH: i32 = 4;
pub const Z_OK: i32 = 0;
pub const Z_STREAM_END: i32 = 1;
pub const Z_BUF_ERROR: i32 = -5;
pub const Z_FILTERED: i32 = 1;
pub const Z_DEFAULT_STRATEGY: i32 = 0;


pub struct Deflate(*mut c_void);

impl Deflate {
    /// deflateInit2(level, Z_DEFLATED, wbits, memlevel, strategy)
    pub fn new(level: i32, wbits: i32, memlevel: i32, strategy: i32) -> Deflate {
        let p = unsafe { kz_deflate_new(level, wbits, memlevel, strategy) };
        assert!(!p.is_null(), "deflateInit2 failed");
        Deflate(p)
    }

    /// One deflate() call: (return code, input used, output made)
    pub fn run(&mut self, input: &[u8], out: &mut [u8], flush: i32) -> (i32, usize, usize) {
        let (mut iu, mut ou) = (0, 0);
        let r = unsafe {
            kz_deflate(
                self.0,
                input.as_ptr(),
                input.len() as c_uint,
                &mut iu,
                out.as_mut_ptr(),
                out.len() as c_uint,
                &mut ou,
                flush,
            )
        };
        (r, iu as usize, ou as usize)
    }
}

impl Drop for Deflate {
    fn drop(&mut self) {
        unsafe { kz_deflate_free(self.0) }
    }
}

pub struct Inflate(*mut c_void);

impl Inflate {
    pub fn new(wbits: i32) -> Inflate {
        let p = unsafe { kz_inflate_new(wbits) };
        assert!(!p.is_null(), "inflateInit2 failed");
        Inflate(p)
    }

    pub fn run(&mut self, input: &[u8], out: &mut [u8], flush: i32) -> (i32, usize, usize) {
        let (mut iu, mut ou) = (0, 0);
        let r = unsafe {
            kz_inflate(
                self.0,
                input.as_ptr(),
                input.len() as c_uint,
                &mut iu,
                out.as_mut_ptr(),
                out.len() as c_uint,
                &mut ou,
                flush,
            )
        };
        (r, iu as usize, ou as usize)
    }
}

impl Drop for Inflate {
    fn drop(&mut self) {
        unsafe { kz_inflate_free(self.0) }
    }
}

/// zlib.compress(data) (level -1, wbits 15, memLevel 8, default
/// strategy, one Z_FINISH stream)
pub fn compress(data: &[u8]) -> Vec<u8> {
    let mut d = Deflate::new(-1, 15, 8, Z_DEFAULT_STRATEGY);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 16384];
    let mut pos = 0;
    loop {
        let (r, iu, ou) = d.run(&data[pos..], &mut buf, Z_FINISH);
        pos += iu;
        out.extend_from_slice(&buf[..ou]);
        if r == Z_STREAM_END {
            return out;
        }
        assert!(r == Z_OK || r == Z_BUF_ERROR, "deflate: {r}");
    }
}

/// zlib.decompressobj(wbits).decompress(data, max_length): the output
/// (at most max_length bytes) and whether input was left over; Err on a
/// zlib error
pub fn decompress_max(data: &[u8], wbits: i32, max_length: usize) -> Result<(Vec<u8>, bool), i32> {
    let mut z = Inflate::new(wbits);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 65536];
    let mut pos = 0;
    loop {
        let room = (max_length - out.len()).min(buf.len());
        if room == 0 {
            return Ok((out, pos < data.len()));
        }
        let (r, iu, ou) = z.run(&data[pos..], &mut buf[..room], Z_SYNC_FLUSH);
        pos += iu;
        out.extend_from_slice(&buf[..ou]);
        match r {
            Z_STREAM_END => return Ok((out, false)),
            Z_OK => {}
            Z_BUF_ERROR if iu == 0 && ou == 0 => return Ok((out, pos < data.len())),
            Z_BUF_ERROR => {}
            e => return Err(e),
        }
        if pos >= data.len() && ou < room {
            return Ok((out, false));
        }
    }
}

/// zlib.crc32 (the system zlib's)
pub fn crc32(data: &[u8], crc: u32) -> u32 {
    let mut c = crc as std::ffi::c_ulong;
    // in pieces below 4 GiB (uInt lengths)
    for chunk in data.chunks(1 << 30) {
        c = unsafe { kz_crc32(c, chunk.as_ptr(), chunk.len() as c_uint) };
    }
    c as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_roundtrip() {
        // zlib.crc32(b"IEND") == 0xae426082
        assert_eq!(crc32(b"IEND", 0), 0xae42_6082);
        assert_eq!(crc32(b"", crc32(b"IEND", 0)), 0xae42_6082);
        let c = compress(b"hello hello hello hello");
        let (d, left) = decompress_max(&c, 15, 1 << 20).unwrap();
        assert_eq!(d, b"hello hello hello hello");
        assert!(!left);
        let (d, left) = decompress_max(&c, 15, 5).unwrap();
        assert_eq!(d, b"hello");
        assert!(left);
        assert!(decompress_max(b"garbage!", 15, 100).is_err());
    }
}
