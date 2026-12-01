//! A small backtracking regex engine with Python `re` semantics for str
//! patterns, enough for metadata.py's patterns (CPython's sre is a
//! backtracking matcher too, so the same pattern finds the same match):
//!
//! - leftmost match, alternatives in order, greedy and lazy quantifiers
//!   (`* + ? {n} {n,} {n,m}` and `?` after them), groups `( )`, `(?: )`,
//!   `(?P<name> )`, backreferences `\1`..`\99`;
//! - `.` is any character but `\n` (any character with DOTALL); `^`/`$`
//!   as re (MULTILINE: at line starts/ends; else `$` also before a final
//!   `\n`);
//! - `\s` is str.isspace() (it has U+001C..U+001F, Unicode spaces), `\d`
//!   any Unicode decimal digit (Nd), `\w` str.isalnum() or `_` (Python's
//!   definition, not Unicode's: no combining marks, with No/Nl numerics);
//!   classes `[...]` with ranges, escapes and `^`;
//! - positions are byte offsets in the UTF-8 text (Python's are code
//!   points; the callers convert where metadata.py uses a position).
//!
//! Not supported (compile error): inline flags, lookaround, `\b`, `\A`,
//! `\Z`, possessive quantifiers, a `*`/`+` loop over something that can
//! match empty (sre's empty-iteration rule is not ported; no metadata.py
//! pattern has one).

use crate::pytables::{RE_DIGIT, RE_WORD};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    pub multiline: bool,
    pub dotall: bool,
}

pub const NOFLAGS: Flags = Flags { multiline: false, dotall: false };
pub const MULTILINE: Flags = Flags { multiline: true, dotall: false };
pub const MULTILINE_DOTALL: Flags = Flags { multiline: true, dotall: true };

/// A set of code points: sorted, merged ranges, with an ASCII bitmap
#[derive(Debug, Clone)]
struct Class {
    ranges: Vec<(u32, u32)>,
    ascii: u128,
}

impl Class {
    fn new(mut r: Vec<(u32, u32)>) -> Class {
        r.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(r.len());
        for (a, b) in r {
            if let Some(last) = out.last_mut()
                && a <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(b);
                continue;
            }
            out.push((a, b));
        }
        let mut ascii = 0u128;
        for &(a, b) in &out {
            for c in a..=b.min(127) {
                ascii |= 1 << c;
            }
        }
        Class { ranges: out, ascii }
    }

    fn negate(&self) -> Class {
        let mut out = Vec::new();
        let mut next = 0u32;
        for &(a, b) in &self.ranges {
            if a > next {
                out.push((next, a - 1));
            }
            next = b + 1;
        }
        if next <= 0x10ffff {
            out.push((next, 0x10ffff));
        }
        Class::new(out)
    }

    #[inline]
    fn has(&self, c: u32) -> bool {
        if c < 128 {
            return self.ascii >> c & 1 != 0;
        }
        let i = self.ranges.partition_point(|&(_, b)| b < c);
        self.ranges.get(i).is_some_and(|&(a, _)| a <= c)
    }
}

fn space_ranges() -> Vec<(u32, u32)> {
    // str.isspace(): bidirectional WS, B, S or category Zs
    vec![
        (0x09, 0x0d),
        (0x1c, 0x20),
        (0x85, 0x85),
        (0xa0, 0xa0),
        (0x1680, 0x1680),
        (0x2000, 0x200a),
        (0x2028, 0x2029),
        (0x202f, 0x202f),
        (0x205f, 0x205f),
        (0x3000, 0x3000),
    ]
}

fn digit_ranges() -> Vec<(u32, u32)> {
    RE_DIGIT.to_vec()
}

fn word_ranges() -> Vec<(u32, u32)> {
    RE_WORD.to_vec()
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    /// one literal character
    Char(char),
    Class(Class),
    /// `.`
    Any,
    Bol,
    Eol,
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Group(usize, Box<Node>),
    Repeat { node: Box<Node>, min: u32, max: u32, greedy: bool },
    Backref(usize),
}

const INF: u32 = u32::MAX;

struct Parser<'a> {
    p: Vec<char>,
    i: usize,
    ngroups: usize,
    names: Vec<(String, usize)>,
    _src: &'a str,
}

type PResult<T> = Result<T, String>;

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.p.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn alt(&mut self) -> PResult<Node> {
        let mut alts = vec![self.concat()?];
        while self.eat('|') {
            alts.push(self.concat()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) })
    }

    fn concat(&mut self) -> PResult<Node> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            let atom = self.quant(atom)?;
            items.push(atom);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap(),
            _ => Node::Concat(items),
        })
    }

    fn number(&mut self) -> Option<u32> {
        let s = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if s == self.i {
            return None;
        }
        self.p[s..self.i].iter().collect::<String>().parse().ok()
    }

    fn quant(&mut self, atom: Node) -> PResult<Node> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.i += 1;
                (0, INF)
            }
            Some('+') => {
                self.i += 1;
                (1, INF)
            }
            Some('?') => {
                self.i += 1;
                (0, 1)
            }
            Some('{') => {
                // {n}, {n,}, {,m}, {n,m}; anything else is a literal "{"
                let save = self.i;
                self.i += 1;
                let lo = self.number();
                let (lo, hi) = if self.eat(',') {
                    (lo.unwrap_or(0), self.number().unwrap_or(INF))
                } else {
                    match lo {
                        Some(n) => (n, n),
                        None => {
                            self.i = save;
                            return Ok(atom);
                        }
                    }
                };
                if !self.eat('}') {
                    self.i = save;
                    return Ok(atom);
                }
                if hi < lo {
                    return Err("min repeat greater than max repeat".into());
                }
                (lo, hi)
            }
            _ => return Ok(atom),
        };
        if matches!(atom, Node::Bol | Node::Eol | Node::Empty) {
            return Err("nothing to repeat".into());
        }
        if matches!(atom, Node::Repeat { .. }) {
            return Err("multiple repeat".into());
        }
        let greedy = !self.eat('?');
        if self.peek() == Some('+') {
            return Err("possessive quantifiers are not supported".into());
        }
        if max == INF && nullable(&atom) {
            return Err("a loop over an empty match is not supported".into());
        }
        Ok(Node::Repeat { node: Box::new(atom), min, max, greedy })
    }

    fn atom(&mut self) -> PResult<Node> {
        let c = self.peek().ok_or("unexpected end")?;
        self.i += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Bol,
            '$' => Node::Eol,
            '(' => {
                let mut idx = None;
                if self.eat('?') {
                    if self.eat(':') {
                    } else if self.eat('P') && self.eat('<') {
                        let s = self.i;
                        while self.peek().is_some_and(|c| c != '>') {
                            self.i += 1;
                        }
                        let name: String = self.p[s..self.i].iter().collect();
                        if !self.eat('>') {
                            return Err("missing >".into());
                        }
                        self.ngroups += 1;
                        self.names.push((name, self.ngroups));
                        idx = Some(self.ngroups);
                    } else {
                        return Err("unsupported group extension".into());
                    }
                } else {
                    self.ngroups += 1;
                    idx = Some(self.ngroups);
                }
                let inner = self.alt()?;
                if !self.eat(')') {
                    return Err("missing ), unterminated subpattern".into());
                }
                match idx {
                    Some(n) => Node::Group(n, Box::new(inner)),
                    None => inner,
                }
            }
            ')' => return Err("unbalanced parenthesis".into()),
            '[' => self.class()?,
            '*' | '+' | '?' => return Err("nothing to repeat".into()),
            '\\' => self.escape(false)?.into_node(),
            c => Node::Char(c),
        })
    }

    /// after a backslash
    fn escape(&mut self, in_class: bool) -> PResult<Esc> {
        let c = self.peek().ok_or("bad escape (end of pattern)")?;
        self.i += 1;
        Ok(match c {
            'd' => Esc::Set(Class::new(digit_ranges())),
            'D' => Esc::Set(Class::new(digit_ranges()).negate()),
            's' => Esc::Set(Class::new(space_ranges())),
            'S' => Esc::Set(Class::new(space_ranges()).negate()),
            'w' => Esc::Set(Class::new(word_ranges())),
            'W' => Esc::Set(Class::new(word_ranges()).negate()),
            'n' => Esc::Char('\n'),
            't' => Esc::Char('\t'),
            'r' => Esc::Char('\r'),
            'f' => Esc::Char('\x0c'),
            'v' => Esc::Char('\x0b'),
            'a' => Esc::Char('\x07'),
            '1'..='9' if !in_class => {
                let mut n = c.to_digit(10).unwrap() as usize;
                if let Some(d) = self.peek().and_then(|d| d.to_digit(10)) {
                    self.i += 1;
                    n = n * 10 + d as usize;
                }
                if n > self.ngroups {
                    return Err(format!("invalid group reference {n}"));
                }
                Esc::Backref(n)
            }
            c if c.is_ascii_alphanumeric() => return Err(format!("bad escape \\{c}")),
            c => Esc::Char(c),
        })
    }

    fn class(&mut self) -> PResult<Node> {
        let neg = self.eat('^');
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek().ok_or("unterminated character set")?;
            if c == ']' && !first {
                self.i += 1;
                break;
            }
            first = false;
            self.i += 1;
            let lo = if c == '\\' {
                match self.escape(true)? {
                    Esc::Char(c) => c,
                    Esc::Set(s) => {
                        ranges.extend(s.ranges);
                        continue;
                    }
                    Esc::Backref(_) => unreachable!(),
                }
            } else {
                c
            };
            // a range "a-z" (a "-" before "]" is a literal)
            if self.peek() == Some('-') && self.p.get(self.i + 1).is_some_and(|&n| n != ']') {
                self.i += 1;
                let h = self.peek().ok_or("unterminated character set")?;
                self.i += 1;
                let hi = if h == '\\' {
                    match self.escape(true)? {
                        Esc::Char(c) => c,
                        _ => return Err("bad character range".into()),
                    }
                } else {
                    h
                };
                if hi < lo {
                    return Err("bad character range".into());
                }
                ranges.push((lo as u32, hi as u32));
            } else {
                ranges.push((lo as u32, lo as u32));
            }
        }
        let cls = Class::new(ranges);
        Ok(Node::Class(if neg { cls.negate() } else { cls }))
    }
}

enum Esc {
    Char(char),
    Set(Class),
    Backref(usize),
}

impl Esc {
    fn into_node(self) -> Node {
        match self {
            Esc::Char(c) => Node::Char(c),
            Esc::Set(s) => Node::Class(s),
            Esc::Backref(n) => Node::Backref(n),
        }
    }
}

fn nullable(n: &Node) -> bool {
    match n {
        Node::Empty | Node::Bol | Node::Eol => true,
        Node::Char(_) | Node::Class(_) | Node::Any => false,
        // a backreference to an empty group matches empty
        Node::Backref(_) => true,
        Node::Concat(v) => v.iter().all(nullable),
        Node::Alt(v) => v.iter().any(nullable),
        Node::Group(_, n) => nullable(n),
        Node::Repeat { node, min, .. } => *min == 0 || nullable(node),
    }
}

/// One character matcher of a repeat
#[derive(Debug, Clone, Copy)]
enum Item {
    Char(u32),
    Class(u32),
    /// `.` without DOTALL
    NotNl,
    Any,
}

#[derive(Debug, Clone, Copy)]
enum Inst {
    /// one byte of a literal character's UTF-8
    Byte(u8),
    One(Item),
    Split(u32, u32),
    Jmp(u32),
    Save(u32),
    Bol,
    Eol,
    Backref(u32),
    Rep { item: Item, min: u32, max: u32, greedy: bool },
    Match,
}

/// A compiled pattern
#[derive(Debug, Clone)]
pub struct Regex {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    ngroups: usize,
    names: Vec<(String, usize)>,
    flags: Flags,
    /// the bytes a match can start with (None: any position)
    first: Option<[bool; 256]>,
}

struct Compiler<'a> {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    flags: &'a Flags,
}

impl Compiler<'_> {
    fn item(&mut self, n: &Node) -> Option<Item> {
        Some(match n {
            Node::Char(c) => Item::Char(*c as u32),
            Node::Class(c) => {
                self.classes.push(c.clone());
                Item::Class(self.classes.len() as u32 - 1)
            }
            Node::Any => {
                if self.flags.dotall {
                    Item::Any
                } else {
                    Item::NotNl
                }
            }
            _ => return None,
        })
    }

    fn pc(&self) -> u32 {
        self.prog.len() as u32
    }

    fn emit(&mut self, n: &Node) {
        match n {
            Node::Empty => {}
            Node::Char(c) => {
                let mut b = [0u8; 4];
                for &x in c.encode_utf8(&mut b).as_bytes() {
                    self.prog.push(Inst::Byte(x));
                }
            }
            Node::Class(_) | Node::Any => {
                let it = self.item(n).unwrap();
                self.prog.push(Inst::One(it));
            }
            Node::Bol => self.prog.push(Inst::Bol),
            Node::Eol => self.prog.push(Inst::Eol),
            Node::Concat(v) => v.iter().for_each(|x| self.emit(x)),
            Node::Alt(v) => {
                let mut jumps = Vec::new();
                for (k, alt) in v.iter().enumerate() {
                    if k + 1 < v.len() {
                        let split = self.pc();
                        self.prog.push(Inst::Split(split + 1, 0));
                        self.emit(alt);
                        jumps.push(self.pc());
                        self.prog.push(Inst::Jmp(0));
                        let next = self.pc();
                        self.prog[split as usize] = Inst::Split(split + 1, next);
                    } else {
                        self.emit(alt);
                    }
                }
                let end = self.pc();
                for j in jumps {
                    self.prog[j as usize] = Inst::Jmp(end);
                }
            }
            Node::Group(g, inner) => {
                self.prog.push(Inst::Save(*g as u32 * 2));
                self.emit(inner);
                self.prog.push(Inst::Save(*g as u32 * 2 + 1));
            }
            Node::Backref(g) => self.prog.push(Inst::Backref(*g as u32)),
            Node::Repeat { node, min, max, greedy } => {
                if let Some(item) = self.item(node) {
                    self.prog.push(Inst::Rep { item, min: *min, max: *max, greedy: *greedy });
                    return;
                }
                for _ in 0..*min {
                    self.emit(node);
                }
                if *max == INF {
                    // L: split body, end; body; jmp L
                    let l = self.pc();
                    self.prog.push(Inst::Split(0, 0));
                    self.emit(node);
                    self.prog.push(Inst::Jmp(l));
                    let end = self.pc();
                    self.prog[l as usize] =
                        if *greedy { Inst::Split(l + 1, end) } else { Inst::Split(end, l + 1) };
                } else {
                    let mut splits = Vec::new();
                    for _ in *min..*max {
                        splits.push(self.pc());
                        self.prog.push(Inst::Split(0, 0));
                        self.emit(node);
                    }
                    let end = self.pc();
                    for s in splits {
                        self.prog[s as usize] =
                            if *greedy { Inst::Split(s + 1, end) } else { Inst::Split(end, s + 1) };
                    }
                }
            }
        }
    }
}

/// UTF-8 lead bytes of the code points in [a, b]
fn mark_lead_bytes(t: &mut [bool; 256], a: u32, b: u32) {
    let lead = |c: u32| -> u8 {
        let mut buf = [0u8; 4];
        char::from_u32(c).unwrap_or('\u{fffd}').encode_utf8(&mut buf);
        buf[0]
    };
    for c in a..=b.min(0x7f) {
        t[c as usize] = true;
    }
    if b < 0x80 {
        return;
    }
    // lead bytes rise with the code point; surrogates are no characters
    let a = a.max(0x80);
    let a = if (0xd800..=0xdfff).contains(&a) { 0xe000 } else { a };
    let b = if (0xd800..=0xdfff).contains(&b) { 0xd7ff } else { b };
    if a > b {
        return;
    }
    let (la, lb) = (lead(a), lead(b));
    for x in la..=lb {
        t[x as usize] = true;
    }
}

impl Regex {
    pub fn new(pattern: &str, flags: Flags) -> Result<Regex, String> {
        let mut p = Parser { p: pattern.chars().collect(), i: 0, ngroups: 0, names: Vec::new(), _src: pattern };
        let node = p.alt()?;
        if p.i != p.p.len() {
            return Err("unbalanced parenthesis".into());
        }
        let mut c = Compiler { prog: Vec::new(), classes: Vec::new(), flags: &flags };
        c.emit(&node);
        c.prog.push(Inst::Match);
        let mut re = Regex { prog: c.prog, classes: c.classes, ngroups: p.ngroups, names: p.names, flags, first: None };
        re.first = re.first_bytes();
        Ok(re)
    }

    pub fn groups(&self) -> usize {
        self.ngroups
    }

    pub fn group_index(&self, name: &str) -> Option<usize> {
        self.names.iter().find(|(n, _)| n == name).map(|&(_, i)| i)
    }

    /// The bytes a match must start with, from the program's first
    /// consuming instructions (None when a match can start anywhere or be
    /// empty)
    fn first_bytes(&self) -> Option<[bool; 256]> {
        let mut t = [false; 256];
        let mut seen = vec![false; self.prog.len()];
        let mut todo = vec![0u32];
        while let Some(pc) = todo.pop() {
            let pc = pc as usize;
            if seen[pc] {
                continue;
            }
            seen[pc] = true;
            match self.prog[pc] {
                Inst::Byte(b) => t[b as usize] = true,
                Inst::One(it) | Inst::Rep { item: it, min: 1.., .. } => self.mark_item(&mut t, it),
                Inst::Rep { item, min: 0, .. } => {
                    self.mark_item(&mut t, item);
                    todo.push(pc as u32 + 1);
                }
                Inst::Split(a, b) => {
                    todo.push(a);
                    todo.push(b);
                }
                Inst::Jmp(a) => todo.push(a),
                Inst::Save(_) => todo.push(pc as u32 + 1),
                // anchors and backreferences: no prefilter
                Inst::Bol | Inst::Eol | Inst::Backref(_) | Inst::Match => return None,
            }
        }
        Some(t)
    }

    fn mark_item(&self, t: &mut [bool; 256], it: Item) {
        match it {
            Item::Char(c) => mark_lead_bytes(t, c, c),
            Item::Class(k) => {
                for &(a, b) in &self.classes[k as usize].ranges {
                    mark_lead_bytes(t, a, b);
                }
            }
            Item::NotNl => {
                mark_lead_bytes(t, 0, 9);
                mark_lead_bytes(t, 11, 0x10ffff);
            }
            Item::Any => mark_lead_bytes(t, 0, 0x10ffff),
        }
    }

    /// re.search(pattern, text)
    pub fn search<'t>(&self, text: &'t str) -> Option<Captures<'t>> {
        self.search_from(text, 0, false)
    }

    /// The first match starting at `from` or later; `must_advance`: not an
    /// empty match at `from` (finditer after an empty match)
    pub fn search_from<'t>(&self, text: &'t str, from: usize, must_advance: bool) -> Option<Captures<'t>> {
        let t = text.as_bytes();
        let mut m = Matcher::new(self);
        let mut pos = from;
        loop {
            if let Some(first) = &self.first {
                while pos < t.len() && !first[t[pos] as usize] {
                    pos += 1;
                }
                if pos >= t.len() {
                    return None;
                }
            }
            if m.run(t, pos) && !(must_advance && pos == from && m.slots[1] == from) {
                return Some(Captures { text, slots: m.slots.clone() });
            }
            if pos >= t.len() {
                return None;
            }
            pos += utf8_len(t[pos]);
        }
    }

    /// re.finditer(pattern, text)
    pub fn find_iter<'r, 't>(&'r self, text: &'t str) -> FindIter<'r, 't> {
        FindIter { re: self, text, pos: 0, must_advance: false, done: false }
    }
}

pub struct FindIter<'r, 't> {
    re: &'r Regex,
    text: &'t str,
    pos: usize,
    must_advance: bool,
    done: bool,
}

impl<'t> Iterator for FindIter<'_, 't> {
    type Item = Captures<'t>;
    fn next(&mut self) -> Option<Captures<'t>> {
        if self.done || self.pos > self.text.len() {
            return None;
        }
        match self.re.search_from(self.text, self.pos, self.must_advance) {
            Some(c) => {
                let (s, e) = (c.start(), c.end());
                self.must_advance = s == e;
                self.pos = e;
                Some(c)
            }
            None => {
                self.done = true;
                None
            }
        }
    }
}

/// A match: group 0 is the whole match
#[derive(Debug, Clone)]
pub struct Captures<'t> {
    text: &'t str,
    slots: Vec<usize>,
}

impl<'t> Captures<'t> {
    pub fn start(&self) -> usize {
        self.slots[0]
    }
    pub fn end(&self) -> usize {
        self.slots[1]
    }
    /// match.group(g): None for a group that did not take part
    pub fn get(&self, g: usize) -> Option<&'t str> {
        let (s, e) = (self.slots[2 * g], self.slots[2 * g + 1]);
        if s == NONE || e == NONE {
            return None;
        }
        Some(&self.text[s..e])
    }
    /// match.group() (the whole match)
    pub fn group0(&self) -> &'t str {
        &self.text[self.slots[0]..self.slots[1]]
    }
    /// match.group(g), "" for a group that did not take part (what
    /// re.findall gives for it)
    pub fn get_or_empty(&self, g: usize) -> &'t str {
        self.get(g).unwrap_or("")
    }
}

const NONE: usize = usize::MAX;

#[inline]
fn utf8_len(b: u8) -> usize {
    match b {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// The character at i of valid UTF-8 and its length
#[inline]
fn decode(t: &[u8], i: usize) -> (u32, usize) {
    let b = t[i];
    if b < 0x80 {
        return (b as u32, 1);
    }
    let n = utf8_len(b);
    let mut c = (b as u32) & (0x7f >> n);
    for k in 1..n {
        c = (c << 6) | (t[i + k] as u32 & 0x3f);
    }
    (c, n)
}

#[inline]
fn prev_boundary(t: &[u8], mut i: usize) -> usize {
    i -= 1;
    while i > 0 && t[i] & 0xc0 == 0x80 {
        i -= 1;
    }
    i
}

enum Frame {
    Pc(u32, usize),
    Restore(u32, usize),
    /// a greedy repeat that can give back characters down to `min_pos`
    Greedy { next: u32, min_pos: usize, pos: usize },
    /// a lazy repeat that can take one more character
    Lazy { next: u32, item: Item, pos: usize, count: u32, max: u32 },
}

struct Matcher<'r> {
    re: &'r Regex,
    slots: Vec<usize>,
    stack: Vec<Frame>,
}

impl<'r> Matcher<'r> {
    fn new(re: &'r Regex) -> Matcher<'r> {
        Matcher { re, slots: vec![NONE; 2 * (re.ngroups + 1)], stack: Vec::new() }
    }

    #[inline]
    fn item_at(&self, it: Item, t: &[u8], pos: usize) -> Option<usize> {
        if pos >= t.len() {
            return None;
        }
        let (c, n) = decode(t, pos);
        let ok = match it {
            Item::Char(x) => c == x,
            Item::Class(k) => self.re.classes[k as usize].has(c),
            Item::NotNl => c != '\n' as u32,
            Item::Any => true,
        };
        ok.then_some(n)
    }

    /// A match starting exactly at `start`: slots[0..2] are its span
    fn run(&mut self, t: &[u8], start: usize) -> bool {
        self.slots.iter_mut().for_each(|s| *s = NONE);
        self.stack.clear();
        let prog = &self.re.prog;
        let ml = self.re.flags.multiline;
        let mut pc: u32 = 0;
        let mut pos = start;
        loop {
            let ok = match prog[pc as usize] {
                Inst::Byte(b) => {
                    if pos < t.len() && t[pos] == b {
                        pos += 1;
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::One(it) => match self.item_at(it, t, pos) {
                    Some(n) => {
                        pos += n;
                        pc += 1;
                        true
                    }
                    None => false,
                },
                Inst::Split(a, b) => {
                    self.stack.push(Frame::Pc(b, pos));
                    pc = a;
                    true
                }
                Inst::Jmp(a) => {
                    pc = a;
                    true
                }
                Inst::Save(s) => {
                    self.stack.push(Frame::Restore(s, self.slots[s as usize]));
                    self.slots[s as usize] = pos;
                    pc += 1;
                    true
                }
                Inst::Bol => {
                    if pos == 0 || (ml && t[pos - 1] == b'\n') {
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::Eol => {
                    let at_end = pos == t.len();
                    let ok = if ml {
                        at_end || t[pos] == b'\n'
                    } else {
                        at_end || (pos + 1 == t.len() && t[pos] == b'\n')
                    };
                    if ok {
                        pc += 1;
                    }
                    ok
                }
                Inst::Backref(g) => {
                    let (s, e) = (self.slots[2 * g as usize], self.slots[2 * g as usize + 1]);
                    if s == NONE || e == NONE {
                        false
                    } else {
                        let n = e - s;
                        if pos + n <= t.len() && t[s..e] == t[pos..pos + n] {
                            pos += n;
                            pc += 1;
                            true
                        } else {
                            false
                        }
                    }
                }
                Inst::Rep { item, min, max, greedy } => {
                    let mut count = 0u32;
                    let mut ok = true;
                    while count < min {
                        match self.item_at(item, t, pos) {
                            Some(n) => {
                                pos += n;
                                count += 1;
                            }
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        if greedy {
                            let min_pos = pos;
                            while count < max {
                                match self.item_at(item, t, pos) {
                                    Some(n) => {
                                        pos += n;
                                        count += 1;
                                    }
                                    None => break,
                                }
                            }
                            if pos > min_pos {
                                self.stack.push(Frame::Greedy { next: pc + 1, min_pos, pos });
                            }
                        } else if count < max {
                            self.stack.push(Frame::Lazy { next: pc + 1, item, pos, count, max });
                        }
                        pc += 1;
                    }
                    ok
                }
                Inst::Match => {
                    self.slots[0] = start;
                    self.slots[1] = pos;
                    return true;
                }
            };
            if ok {
                continue;
            }
            // backtrack
            loop {
                match self.stack.pop() {
                    None => return false,
                    Some(Frame::Pc(p, q)) => {
                        pc = p;
                        pos = q;
                        break;
                    }
                    Some(Frame::Restore(s, v)) => self.slots[s as usize] = v,
                    Some(Frame::Greedy { next, min_pos, pos: p }) => {
                        let q = prev_boundary(t, p);
                        if q > min_pos {
                            self.stack.push(Frame::Greedy { next, min_pos, pos: q });
                        }
                        pc = next;
                        pos = q;
                        break;
                    }
                    Some(Frame::Lazy { next, item, pos: p, count, max }) => {
                        if let Some(n) = self.item_at(item, t, p) {
                            let q = p + n;
                            if count + 1 < max {
                                self.stack.push(Frame::Lazy { next, item, pos: q, count: count + 1, max });
                            }
                            pc = next;
                            pos = q;
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// re.escape(s): Python 3.7+ escapes only the special characters
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s<'t>(p: &str, t: &'t str) -> Option<Vec<Option<&'t str>>> {
        let re = Regex::new(p, NOFLAGS).unwrap();
        re.search(t).map(|c| (0..=re.groups()).map(|g| c.get(g)).collect())
    }

    #[test]
    fn basics() {
        assert_eq!(s(r"a(b+)c", "xxabbbc"), Some(vec![Some("abbbc"), Some("bbb")]));
        assert_eq!(s(r"(.+?) on", "x on y on"), Some(vec![Some("x on"), Some("x")]));
        assert_eq!(s(r"(.*) on", "x on y on"), Some(vec![Some("x on y on"), Some("x on y")]));
        assert_eq!(s(r"(a|ab)c", "abc"), Some(vec![Some("abc"), Some("ab")]));
        assert_eq!(s(r"\d{4}-\d{2}", "x 2026-11"), Some(vec![Some("2026-11")]));
        assert_eq!(s(r"(t(?:_[a-z]+)?) b(x+?); \1 e", "t_png bxx; t_png e"),
                   Some(vec![Some("t_png bxx; t_png e"), Some("t_png"), Some("xx")]));
        assert_eq!(s(r"(?:\s+(\d))+", " 1 2 3"), Some(vec![Some(" 1 2 3"), Some("3")]));
        assert_eq!(s(r"\s", "a\u{1c}b"), Some(vec![Some("\u{1c}")]));
        assert_eq!(s(r"\d+", "x\u{661}\u{662}"), Some(vec![Some("\u{661}\u{662}")]));
        assert_eq!(s(r"a.c", "a\nc"), None);
        assert_eq!(s(r"[^,;]+", ";;ab,c"), Some(vec![Some("ab")]));
        assert_eq!(s(r"[;/\+=\w\s]+", "é+=/ x"), Some(vec![Some("é+=/ x")]));
        // a combining mark is not \w in Python
        assert_eq!(s(r"\w+", "a\u{301}b"), Some(vec![Some("a")]));
        let re = Regex::new(r"^;\sx.*", MULTILINE).unwrap();
        assert_eq!(re.search("a ; x\n; x 1\n").map(|c| c.group0()), Some("; x 1"));
        let re = Regex::new(r"a.+?b", MULTILINE_DOTALL).unwrap();
        assert_eq!(re.search("a\n\nb b").map(|c| c.group0()), Some("a\n\nb"));
    }

    #[test]
    fn iter_and_errors() {
        let re = Regex::new(r"([0-9]*\.?[0-9]+)", NOFLAGS).unwrap();
        let v: Vec<_> = re.find_iter("1.5, .25 and 3.").map(|c| c.get_or_empty(1)).collect();
        assert_eq!(v, vec!["1.5", ".25", "3"]);
        let re = Regex::new(r"x*", NOFLAGS).unwrap();
        // Python: re.findall("x*", "axx") == ['', 'xx', '']
        let v: Vec<_> = re.find_iter("axx").map(|c| c.group0()).collect();
        assert_eq!(v, vec!["", "xx", ""]);
        assert!(Regex::new(r"\q", NOFLAGS).is_err());
        assert!(Regex::new(r"(a", NOFLAGS).is_err());
        assert!(Regex::new(r"(?:a?)*", NOFLAGS).is_err());
        assert_eq!(escape(",;"), ",;");
        assert_eq!(escape("a.b"), r"a\.b");
    }

    /// tools/re_vectors.py: Python's re over every metadata.py pattern
    #[test]
    fn python_re_vectors() {
        use crate::jsonread::{get, parse};
        use crate::py::Value;
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/re_vectors.json");
        let v = parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let Value::List(pats) = v else { panic!() };
        let span = |v: &Value| -> Option<(usize, usize)> {
            match v {
                Value::List(l) => {
                    let n = |x: &Value| match x {
                        Value::Int(i) => i.to_u64().unwrap() as usize,
                        _ => panic!(),
                    };
                    Some((n(&l[0]), n(&l[1])))
                }
                _ => None,
            }
        };
        let (mut n, mut bad) = (0, Vec::new());
        for p in &pats {
            let Some(Value::Str(pat)) = get(p, "pattern") else { panic!() };
            let ml = matches!(get(p, "multiline"), Some(Value::Bool(true)));
            let da = matches!(get(p, "dotall"), Some(Value::Bool(true)));
            let re = Regex::new(pat, Flags { multiline: ml, dotall: da }).unwrap();
            let Some(Value::List(cases)) = get(p, "cases") else { panic!() };
            for c in cases {
                let Some(Value::Str(t)) = get(c, "text") else { panic!() };
                n += 1;
                let want: Option<Vec<Option<(usize, usize)>>> = match get(c, "search") {
                    Some(Value::List(g)) => Some(g.iter().map(span).collect()),
                    _ => None,
                };
                let got = re.search(t).map(|m| {
                    (0..=re.groups())
                        .map(|g| m.get(g).map(|_| (m.slots[2 * g], m.slots[2 * g + 1])))
                        .collect::<Vec<_>>()
                });
                let Some(Value::List(it)) = get(c, "iter") else { panic!() };
                let want_it: Vec<(usize, usize)> = it.iter().map(|x| span(x).unwrap()).collect();
                let got_it: Vec<(usize, usize)> = re.find_iter(t).map(|m| (m.start(), m.end())).collect();
                if got != want || got_it != want_it {
                    bad.push(format!("{pat:?} on {t:?}: search {got:?} (Python {want:?}), iter {got_it:?} (Python {want_it:?})"));
                }
            }
        }
        assert!(bad.is_empty(), "{} of {n} differ, first: {}", bad.len(), bad[..bad.len().min(5)].join("\n"));
        assert!(n > 30000, "only {n} vectors");
    }
}
