//! The Python behaviour metadata.py depends on, beyond kiln-py: bytes
//! .decode(errors="ignore"), float() and int() of a str (CPython's
//! _PyUnicode_TransformDecimalAndSpaceToASCII first), Python ints of any
//! size (int() of a long digit string, sums of products), sum() of floats
//! (CPython 3.12+'s compensated sum), base64.b64decode (binascii's
//! non-strict a2b_base64), json.dumps, and posixpath.

use std::fmt::Write as _;

/// bytes.decode("utf-8", errors="ignore"): the valid UTF-8, without the
/// invalid sequences (CPython's decoder skips the same maximal invalid
/// subparts as Utf8Chunks)
pub fn decode_ignore(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    for chunk in b.utf8_chunks() {
        out.push_str(chunk.valid());
    }
    out
}

/// _PyUnicode_TransformDecimalAndSpaceToASCII: below 127 unchanged,
/// Unicode whitespace to ' ', Unicode decimal digits to ASCII digits, and
/// anything else ends the string with '?'
fn to_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if (c as u32) < 127 {
            out.push(c);
        } else if kiln_py::is_space(c) {
            out.push(' ');
        } else if let Some(v) = digit_value(c) {
            out.push(char::from(b'0' + v as u8));
        } else {
            out.push('?');
            break;
        }
    }
    out
}

/// The value of a Unicode decimal digit (category Nd)
pub fn digit_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    if kiln_py::text::is_re_digit(c) { kiln_py::text::re_digit_value(c) } else { None }
}

/// Py_ISSPACE: ASCII whitespace only (float() and int() strip these after
/// the transformation above, so "\x1c1" is not a number)
fn ascii_strip(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r'])
}

/// Digits with single underscores between them (Python's numeric literal
/// rule for float() and int()): the digits without the underscores
fn strip_underscores(s: &str) -> Option<String> {
    if !s.contains('_') {
        return Some(s.to_string());
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in b.iter().enumerate() {
        if c == b'_' {
            let ok = i > 0 && b[i - 1].is_ascii_digit() && b.get(i + 1).is_some_and(|n| n.is_ascii_digit());
            if !ok {
                return None;
            }
        } else {
            out.push(c as char);
        }
    }
    Some(out)
}

/// Python float(s) for a str; None is the ValueError
pub fn float(s: &str) -> Option<f64> {
    let t = to_ascii(s);
    let t = ascii_strip(&t);
    if t.is_empty() {
        return None;
    }
    let t = strip_underscores(t)?;
    let lower = t.to_ascii_lowercase();
    let (neg, body) = match lower.as_bytes()[0] {
        b'+' => (false, &lower[1..]),
        b'-' => (true, &lower[1..]),
        _ => (false, &lower[..]),
    };
    let sign = |x: f64| if neg { -x } else { x };
    match body {
        "nan" => return Some(sign(f64::NAN)),
        "inf" | "infinity" => return Some(sign(f64::INFINITY)),
        _ => {}
    }
    // [digits][.digits][e[sign]digits], at least one digit before the e
    let b = body.as_bytes();
    let mut i = 0;
    let mut nd = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        nd += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            nd += 1;
        }
    }
    if nd == 0 {
        return None;
    }
    if i < b.len() && b[i] == b'e' {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if s == i {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    // Rust's parse is correctly rounded, as CPython's dtoa
    body.parse::<f64>().ok().map(sign)
}

/// CPython's int max_str_digits default
pub const INT_MAX_STR_DIGITS: usize = 4300;

/// A Python int of any size: sign and base 10**9 limbs, low first
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Int {
    neg: bool,
    limbs: Vec<u32>,
}

const BASE: u64 = 1_000_000_000;

impl Int {
    pub fn small(v: i64) -> Int {
        let mut limbs = Vec::new();
        let mut u = v.unsigned_abs();
        while u > 0 {
            limbs.push((u % BASE) as u32);
            u /= BASE;
        }
        Int { neg: v < 0, limbs }
    }

    fn from_digits(neg: bool, digits: &str) -> Int {
        let d = digits.trim_start_matches('0').as_bytes();
        let mut limbs = Vec::with_capacity(d.len() / 9 + 1);
        let mut end = d.len();
        while end > 0 {
            let start = end.saturating_sub(9);
            let mut v = 0u32;
            for &c in &d[start..end] {
                v = v * 10 + (c - b'0') as u32;
            }
            limbs.push(v);
            end = start;
        }
        Int { neg: neg && !limbs.is_empty(), limbs }
    }

    /// Python int(s) for a str, base 10; None is the ValueError (also for
    /// more than 4300 digits)
    pub fn parse(s: &str) -> Option<Int> {
        let t = to_ascii(s);
        let t = ascii_strip(&t);
        let (neg, body) = match t.as_bytes().first() {
            Some(b'+') => (false, &t[1..]),
            Some(b'-') => (true, &t[1..]),
            _ => (false, t),
        };
        if body.is_empty() || !body.as_bytes()[0].is_ascii_digit() {
            return None;
        }
        let digits = strip_underscores(body)?;
        if !digits.bytes().all(|c| c.is_ascii_digit()) || digits.len() > INT_MAX_STR_DIGITS {
            return None;
        }
        Some(Int::from_digits(neg, &digits))
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// self == v
    pub fn eq_small(&self, v: i64) -> bool {
        *self == Int::small(v)
    }

    /// The value if it fits in u64 and is not negative
    pub fn to_u64(&self) -> Option<u64> {
        if self.neg || self.limbs.len() > 3 {
            return None;
        }
        let mut v: u128 = 0;
        for &l in self.limbs.iter().rev() {
            v = v * BASE as u128 + l as u128;
        }
        u64::try_from(v).ok()
    }

    /// self * m + a, for non-negative ints (the only arithmetic
    /// metadata.py does on ints: total_time += int(..) * multiplier, +1)
    pub fn mul_add(&self, m: u32, a: &Int) -> Int {
        assert!(!self.neg && !a.neg, "Int::mul_add: negative operand");
        let n = self.limbs.len().max(a.limbs.len()) + 1;
        let mut out = Vec::with_capacity(n);
        let mut carry: u64 = 0;
        for i in 0..n {
            let x = *self.limbs.get(i).unwrap_or(&0) as u64 * m as u64;
            let y = *a.limbs.get(i).unwrap_or(&0) as u64;
            let v = x + y + carry;
            out.push((v % BASE) as u32);
            carry = v / BASE;
        }
        while carry > 0 {
            out.push((carry % BASE) as u32);
            carry /= BASE;
        }
        while out.last() == Some(&0) {
            out.pop();
        }
        Int { neg: false, limbs: out }
    }

    /// str(int); Err for more than 4300 digits (CPython's ValueError)
    pub fn to_str(&self) -> Result<String, String> {
        let mut s = String::new();
        if self.limbs.is_empty() {
            return Ok("0".into());
        }
        if self.neg {
            s.push('-');
        }
        let mut it = self.limbs.iter().rev();
        write!(s, "{}", it.next().unwrap()).unwrap();
        for l in it {
            write!(s, "{l:09}").unwrap();
        }
        let nd = s.len() - self.neg as usize;
        if nd > INT_MAX_STR_DIGITS {
            return Err("Exceeds the limit (4300 digits) for integer string conversion; use \
                        sys.set_int_max_str_digits() to increase the limit"
                .into());
        }
        Ok(s)
    }
}

impl PartialOrd for Int {
    fn partial_cmp(&self, o: &Int) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

/// Python's int order
impl Ord for Int {
    fn cmp(&self, o: &Int) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        let mag = |a: &Int, b: &Int| a.limbs.len().cmp(&b.limbs.len()).then_with(|| a.limbs.iter().rev().cmp(b.limbs.iter().rev()));
        match (self.neg, o.neg) {
            (false, true) => Greater,
            (true, false) => Less,
            (false, false) => mag(self, o),
            (true, true) => mag(o, self),
        }
    }
}

/// sum(floats) (start 0): CPython 3.12+ adds floats with Neumaier's
/// compensated summation (bltinmodule.c cs_add / cs_to_double); 0 + the
/// first float is that float. None for an empty list (sum() is int 0).
pub fn fsum_like_sum(xs: &[f64]) -> Option<f64> {
    let (&first, rest) = xs.split_first()?;
    // int 0 + float x
    let mut hi = 0.0 + first;
    let mut lo = 0.0f64;
    for &x in rest {
        let t = hi + x;
        if hi.abs() >= x.abs() {
            lo += (hi - t) + x;
        } else {
            lo += (x - t) + hi;
        }
        hi = t;
    }
    Some(if lo != 0.0 && lo.is_finite() { hi + lo } else { hi })
}

/// base64.b64decode(s) (validate=False): binascii.a2b_base64 in non-strict
/// mode; Err is binascii.Error's text
pub fn b64decode(data: &[u8]) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> u8 {
        match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 64,
        }
    }
    let mut out = Vec::with_capacity(data.len() / 4 * 3 + 3);
    let (mut quad_pos, mut leftchar, mut pads) = (0u8, 0u8, 0usize);
    for &ch in data {
        if ch == b'=' {
            pads += 1;
            // in strict mode an error; otherwise ignored either way
            continue;
        }
        let v = val(ch);
        if v >= 64 {
            continue;
        }
        pads = 0;
        match quad_pos {
            0 => {
                quad_pos = 1;
                leftchar = v;
            }
            1 => {
                quad_pos = 2;
                out.push((leftchar << 2) | (v >> 4));
                leftchar = v & 0x0f;
            }
            2 => {
                quad_pos = 3;
                out.push((leftchar << 4) | (v >> 2));
                leftchar = v & 0x03;
            }
            _ => {
                quad_pos = 0;
                out.push((leftchar << 6) | v);
                leftchar = 0;
            }
        }
    }
    if quad_pos == 1 {
        return Err(format!(
            "Invalid base64-encoded string: number of data characters ({}) cannot be 1 more than a \
             multiple of 4",
            out.len() / 3 * 4 + 1
        ));
    }
    if quad_pos != 0 && quad_pos as usize + pads < 4 {
        return Err("Incorrect padding".into());
    }
    Ok(out)
}

/// A JSON value as json.dumps writes it (dict order kept)
#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(Int),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    Dict(Vec<(String, Value)>),
}

/// json.dumps's string (ensure_ascii): \" \\ \n \r \t \b \f, other
/// characters outside ' '..'~' as \uXXXX (surrogate pairs above U+FFFF)
pub fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    write!(out, "\\u{:04x}", u).unwrap();
                }
            }
        }
    }
    out.push('"');
}

/// json.dumps(value) with the default separators (", " and ": "); Err is
/// the ValueError of an int above 4300 digits, with the notes Python 3.14
/// adds on the way out ("when serializing dict item 'x'")
pub fn json_dumps(out: &mut String, v: &Value) -> Result<(), String> {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => out.push_str(&i.to_str()?),
        Value::Float(x) => {
            if x.is_nan() {
                out.push_str("NaN");
            } else if x.is_infinite() {
                out.push_str(if *x > 0.0 { "Infinity" } else { "-Infinity" });
            } else {
                out.push_str(&kiln_py::repr(*x));
            }
        }
        Value::Str(s) => json_str(out, s),
        Value::List(l) => {
            out.push('[');
            for (k, x) in l.iter().enumerate() {
                if k > 0 {
                    out.push_str(", ");
                }
                json_dumps(out, x).map_err(|e| format!("{e}\nwhen serializing list item {k}"))?;
            }
            out.push(']');
        }
        Value::Dict(d) => {
            out.push('{');
            for (k, (key, x)) in d.iter().enumerate() {
                if k > 0 {
                    out.push_str(", ");
                }
                json_str(out, key);
                out.push_str(": ");
                json_dumps(out, x).map_err(|e| format!("{e}\nwhen serializing dict item {}", kiln_py::repr_str(key)))?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// posixpath.join(a, b)
pub fn path_join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        return b.to_string();
    }
    if a.ends_with('/') { format!("{a}{b}") } else { format!("{a}/{b}") }
}

/// posixpath.basename
pub fn basename(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[i + 1..],
        None => p,
    }
}

/// posixpath.dirname
pub fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => {
            let head = &p[..i + 1];
            let stripped = head.trim_end_matches('/');
            if stripped.is_empty() { head } else { stripped }
        }
        None => "",
    }
}

/// posixpath.splitext(p)[0]
pub fn splitext_root(p: &str) -> &str {
    let sep = p.rfind('/').map_or(0, |i| i + 1);
    let dot = match p[sep..].rfind('.') {
        Some(d) => sep + d,
        None => return p,
    };
    // a leading run of dots is not an extension
    if p[sep..dot].bytes().all(|c| c == b'.') {
        return p;
    }
    &p[..dot]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_and_ints() {
        // the values CPython 3.14 gives
        assert_eq!(float(" 1 "), Some(1.0));
        assert_eq!(float("\u{a0}1\u{3000}"), Some(1.0));
        assert_eq!(float("\u{661}\u{662}"), Some(12.0));
        assert_eq!(float("1_0"), Some(10.0));
        assert_eq!(float("\u{661}.5"), Some(1.5));
        assert_eq!(float("3."), Some(3.0));
        assert_eq!(float(".5"), Some(0.5));
        assert_eq!(float("1.e5"), Some(100000.0));
        assert!(float("+nan").unwrap().is_nan());
        assert_eq!(float("-Infinity"), Some(f64::NEG_INFINITY));
        for bad in ["\x1c1", "1\x1f", "1__0", "in f", "", ".", "1e", "e5", "_1", "1_", "1\u{7f}", "0x10"] {
            assert_eq!(float(bad), None, "{bad:?}");
        }
        assert_eq!(float("1\u{85}"), Some(1.0));
        assert_eq!(Int::parse(" 0210 ").unwrap().to_str().unwrap(), "210");
        assert_eq!(Int::parse("-0").unwrap().to_str().unwrap(), "0");
        assert_eq!(Int::parse("+2_10").unwrap().to_str().unwrap(), "210");
        assert_eq!(Int::parse("\u{662}\u{661}\u{660}").unwrap().to_str().unwrap(), "210");
        for bad in ["\x1c1", "1.5", "", "-", "_1", "1__0", "\u{661}.5"] {
            assert_eq!(Int::parse(bad), None, "{bad:?}");
        }
        assert!(Int::parse(&"9".repeat(4300)).is_some());
        assert!(Int::parse(&"9".repeat(4301)).is_none());
        let big = Int::parse("123456789012345678901234567890").unwrap();
        assert_eq!(big.mul_add(86400, &Int::small(5)).to_str().unwrap(), "10666666570666666657066666665696005");
        assert_eq!(Int::parse("4294967296").unwrap().to_u64(), Some(1 << 32));
        assert!(Int::parse(&"9".repeat(4300)).unwrap().mul_add(10, &Int::small(0)).to_str().is_err());
    }

    #[test]
    fn sums() {
        // sum([0.1] * 10) == 1.0 in 3.12+ (0.9999999999999999 before)
        assert_eq!(fsum_like_sum(&[0.1; 10]), Some(1.0));
        assert_eq!(fsum_like_sum(&[1e308, 1e308]), Some(f64::INFINITY));
        assert_eq!(fsum_like_sum(&[]), None);
    }

    #[test]
    fn base64() {
        assert_eq!(b64decode(b"aGk=").unwrap(), b"hi");
        assert_eq!(b64decode(b"aG\nk=;x").unwrap(), b"hi1");
        assert_eq!(b64decode(b"aGk").unwrap_err(), "Incorrect padding");
        assert_eq!(b64decode(b"a=Gk=").unwrap(), b"hi");
        assert_eq!(b64decode(b"aGkxa").unwrap_err(),
                   "Invalid base64-encoded string: number of data characters (5) cannot be 1 more than a multiple of 4");
        assert_eq!(b64decode(b"aGk=xyzw").unwrap_err(), "Incorrect padding");
    }

    #[test]
    fn json_and_paths() {
        let mut s = String::new();
        json_str(&mut s, "a\"\\\n\u{7f}é\u{1f600}");
        assert_eq!(s, "\"a\\\"\\\\\\n\\u007f\\u00e9\\ud83d\\ude00\"");
        assert_eq!(path_join("/a/", "b"), "/a/b");
        assert_eq!(path_join("/a", "/b"), "/b");
        assert_eq!(dirname("/a/b"), "/a");
        assert_eq!(dirname("/b"), "/");
        assert_eq!(dirname("b"), "");
        assert_eq!(splitext_root("x/.hidden"), "x/.hidden");
        assert_eq!(splitext_root("x/a.b.gcode"), "x/a.b");
        assert_eq!(splitext_root("..a"), "..a");
        assert_eq!(splitext_root("a."), "a");
    }
}
