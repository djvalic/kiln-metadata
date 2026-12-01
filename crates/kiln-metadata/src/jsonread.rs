//! json.load for the config file Moonraker writes (file_manager.py
//! _create_metadata_cfg): objects, arrays, strings, numbers, true, false,
//! null, and Python's extras NaN, Infinity, -Infinity. Err is the
//! JSONDecodeError (its text is only logged).

use crate::py::{Int, Value};

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

/// A JSONDecodeError: the message and the byte position
type E = (&'static str, usize);

pub fn parse(text: &str) -> Result<Value, String> {
    // JSONDecodeError's text: "msg: line L column C (char P)", in characters
    let fmt = |(msg, pos): E| {
        let before = &text[..pos.min(text.len())];
        let line = before.matches('\n').count() + 1;
        let col = match before.rfind('\n') {
            Some(i) => before[i + 1..].chars().count() + 1,
            None => before.chars().count() + 1,
        };
        format!("{msg}: line {line} column {col} (char {})", before.chars().count())
    };
    if text.starts_with('\u{feff}') {
        return Err(fmt(("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0)));
    }
    let mut p = P { s: text.as_bytes(), i: 0 };
    p.ws();
    let v = p.value().map_err(fmt)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(fmt(("Extra data", p.i)));
    }
    Ok(v)
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn lit(&mut self, w: &str) -> bool {
        if self.s[self.i..].starts_with(w.as_bytes()) {
            self.i += w.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Result<Value, E> {
        let c = *self.s.get(self.i).ok_or(("Expecting value", self.i))?;
        match c {
            b'{' => {
                self.i += 1;
                let mut d: Vec<(String, Value)> = Vec::new();
                self.ws();
                if self.lit("}") {
                    return Ok(Value::Dict(d));
                }
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&b'"') {
                        return Err(("Expecting property name enclosed in double quotes", self.i));
                    }
                    let k = self.string()?;
                    self.ws();
                    if !self.lit(":") {
                        return Err(("Expecting ':' delimiter", self.i));
                    }
                    self.ws();
                    let v = self.value()?;
                    // a repeated key: the last value, at the first's place
                    match d.iter_mut().find(|(x, _)| *x == k) {
                        Some(e) => e.1 = v,
                        None => d.push((k, v)),
                    }
                    self.ws();
                    if self.lit("}") {
                        return Ok(Value::Dict(d));
                    }
                    let comma = self.i;
                    if self.lit(",") {
                        self.ws();
                        if self.s.get(self.i) == Some(&b'}') {
                            return Err(("Illegal trailing comma before end of object", comma));
                        }
                        continue;
                    }
                    return Err(("Expecting ',' delimiter", self.i));
                }
            }
            b'[' => {
                self.i += 1;
                let mut l = Vec::new();
                self.ws();
                if self.lit("]") {
                    return Ok(Value::List(l));
                }
                loop {
                    self.ws();
                    l.push(self.value()?);
                    self.ws();
                    if self.lit("]") {
                        return Ok(Value::List(l));
                    }
                    let comma = self.i;
                    if self.lit(",") {
                        self.ws();
                        if self.s.get(self.i) == Some(&b']') {
                            return Err(("Illegal trailing comma before end of array", comma));
                        }
                        continue;
                    }
                    return Err(("Expecting ',' delimiter", self.i));
                }
            }
            b'"' => Ok(Value::Str(self.string()?)),
            _ => {
                if self.lit("true") {
                    return Ok(Value::Bool(true));
                }
                if self.lit("false") {
                    return Ok(Value::Bool(false));
                }
                if self.lit("null") {
                    return Ok(Value::Null);
                }
                if self.lit("NaN") {
                    return Ok(Value::Float(f64::NAN));
                }
                if self.lit("Infinity") {
                    return Ok(Value::Float(f64::INFINITY));
                }
                if self.lit("-Infinity") {
                    return Ok(Value::Float(f64::NEG_INFINITY));
                }
                self.number()
            }
        }
    }

    /// json's NUMBER_RE: -?(?:0|[1-9]\d*)(\.\d+)?([eE][-+]?\d+)?
    fn number(&mut self) -> Result<Value, E> {
        let s = self.i;
        let d = |p: &Self, i: usize| p.s.get(i).is_some_and(|c| c.is_ascii_digit());
        let mut i = s;
        if self.s.get(i) == Some(&b'-') {
            i += 1;
        }
        if self.s.get(i) == Some(&b'0') {
            i += 1;
        } else if d(self, i) {
            while d(self, i) {
                i += 1;
            }
        } else {
            return Err(("Expecting value", s));
        }
        let mut is_float = false;
        if self.s.get(i) == Some(&b'.') && d(self, i + 1) {
            i += 1;
            while d(self, i) {
                i += 1;
            }
            is_float = true;
        }
        if matches!(self.s.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(self.s.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if d(self, j) {
                while d(self, j) {
                    j += 1;
                }
                i = j;
                is_float = true;
            }
        }
        self.i = i;
        let text = std::str::from_utf8(&self.s[s..i]).unwrap();
        if is_float {
            Ok(Value::Float(text.parse::<f64>().map_err(|_| ("Expecting value", s))?))
        } else {
            // int() over 4300 digits: a ValueError, not a JSONDecodeError
            Int::parse(text).map(Value::Int).ok_or(("Exceeds the limit (4300 digits)", s))
        }
    }

    /// the 4 hex digits after "\\u" at self.i; the error is at the
    /// backslash
    fn hex4(&mut self) -> Result<u32, E> {
        let err = ("Invalid \\u//! Python's extras NaN, Infinity, -Infinity. Err is the JSONDecodeError's
//! text (it is only logged).//! Python's extras NaN, Infinity, -Infinity. Err is the JSONDecodeError's
//! text (it is only logged). escape", self.i - 2);
        let h = self.s.get(self.i..self.i + 4).ok_or(err)?;
        let h = std::str::from_utf8(h).map_err(|_| err)?;
        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(err);
        }
        let v = u32::from_str_radix(h, 16).map_err(|_| err)?;
        self.i += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, E> {
        let begin = self.i;
        self.i += 1;
        let mut out = String::new();
        loop {
            let start = self.i;
            while self.i < self.s.len() && self.s[self.i] != b'"' && self.s[self.i] != b'\\' && self.s[self.i] >= 0x20
            {
                self.i += 1;
            }
            out.push_str(std::str::from_utf8(&self.s[start..self.i]).map_err(|_| ("Invalid UTF-8", start))?);
            let c = *self.s.get(self.i).ok_or(("Unterminated string starting at", begin))?;
            self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = *self.s.get(self.i).ok_or(("Unterminated string starting at", begin))?;
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xd800..0xdc00).contains(&u) && self.s[self.i..].starts_with(b"\\u") {
                                let save = self.i;
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xdc00..0xe000).contains(&lo) {
                                    u = 0x10000 + ((u - 0xd800) << 10) + (lo - 0xdc00);
                                } else {
                                    self.i = save;
                                }
                            }
                            // a lone surrogate is a Python str only
                            out.push(char::from_u32(u).ok_or(("a lone surrogate", self.i))?);
                        }
                        _ => return Err(("Invalid \\escape", self.i - 2)),
                    }
                }
                _ => return Err(("Invalid control character at", self.i - 1)),
            }
        }
    }
}

/// config.get(key) of a dict
pub fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Dict(d) => d.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// Python truthiness of a JSON value
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Int(i) => !i.is_zero(),
        Value::Float(x) => *x != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::List(l) => !l.is_empty(),
        Value::Dict(d) => !d.is_empty(),
    }
}
