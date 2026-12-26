//! Source-preserving token index. Delimiter links let rules skip nested groups
//! in constant time. String, regex, template and JSX text are opaque to rules.
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Name,
    Number,
    String,
    Regex,
    Op,
    Tag,
    Text,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token {
    pub start: usize,
    pub end: usize,
    pub pair: usize,
    pub kind: Kind,
    pub parent: u32,
}
impl Token {
    pub fn range(self) -> Range<usize> {
        self.start..self.end
    }
}

pub(super) struct File<'a> {
    pub src: &'a str,
    pub t: Vec<Token>,
    pub comments: Vec<Range<usize>>,
    pub ts: bool,
    pub jsx: bool,
}
impl<'a> File<'a> {
    pub fn at(&self, i: usize) -> &'a str {
        self.t.get(i).map_or("", |t| &self.src[t.range()])
    }
    pub fn prev(&self, i: usize) -> &'a str {
        self.at(i.wrapping_sub(1))
    }
    pub fn name(&self, i: usize) -> bool {
        self.t.get(i).is_some_and(|t| t.kind == Kind::Name)
    }
    pub fn after(&self, i: usize) -> usize {
        self.t.get(i).map_or(self.t.len(), |t| i.max(t.pair) + 1)
    }
    pub fn span(&self, i: usize, end: usize) -> Range<usize> {
        self.t[i].start..self.t[end.saturating_sub(1).max(i).min(self.t.len() - 1)].end
    }
    pub fn newline(&self, i: usize) -> bool {
        i > 0
            && i < self.t.len()
            && self.src[self.t[i - 1].end..self.t[i].start]
                .contains(['\n', '\r', '\u{2028}', '\u{2029}'])
    }
    pub fn property(&self, i: usize) -> bool {
        matches!(self.prev(i), "." | "?." | "#")
            || self.at(i + 1) == ":" && matches!(self.prev(i), "{" | ",")
    }
    pub fn until(&self, mut i: usize, end: usize, stops: &[&str]) -> usize {
        while i < end && !stops.contains(&self.at(i)) {
            i = self.after(i)
        }
        i
    }
}
impl<'a> File<'a> {
    /// Statically named access after an object, and the next token.
    pub(super) fn member(&self, mut i: usize) -> Option<(&'a str, usize)> {
        if self.at(i) == "?." && self.at(i + 1) == "[" {
            i += 1
        }
        match self.at(i) {
            "." | "?." if self.name(i + 1) => Some((self.at(i + 1), i + 2)),
            "[" if self.at(i + 2) == "]"
                && matches!(self.t[i + 1].kind, Kind::String | Kind::Text) =>
            {
                Some((self.at(i + 1).trim_matches(['\'', '"', '`']), i + 3))
            }
            _ => None,
        }
    }

    /// Walk left over member accesses and calls, skipping argument lists.
    pub(super) fn chain_start(&self, mut i: usize) -> usize {
        loop {
            if matches!(self.at(i), ")" | "]") {
                i = self.t[i].pair;
                if self.prev(i) == "?." {
                    i -= 1
                }
                if i > 0
                    && (self.name(i - 1)
                        && !matches!(
                            self.prev(i),
                            "return" | "throw" | "await" | "void" | "yield" | "new"
                        )
                        || matches!(self.prev(i), ")" | "]"))
                {
                    i -= 1;
                    continue;
                }
            }
            if i >= 2 && matches!(self.prev(i), "." | "?.") {
                i -= 2
            } else {
                return i;
            }
        }
    }
    pub(super) fn chain_end(&self, i: usize) -> usize {
        let mut j = self.after(i);
        loop {
            if let Some((_, end)) = self.member(j) {
                j = end
            } else if matches!(self.at(j), "(" | "[") {
                j = self.after(j)
            } else if self.at(j) == "?." && matches!(self.at(j + 1), "(" | "[") {
                j = self.after(j + 1)
            } else if self.ts && self.at(j) == "!" && !self.newline(j) {
                j += 1
            } else {
                return j;
            }
        }
    }
}

type Error = (usize, &'static str);
struct Scanner<'a> {
    f: File<'a>,
    b: &'a [u8],
    i: usize,
    allow_jsx: bool,
    depth: usize,
    parent: u32,
}
pub(super) fn scan<'a>(src: &'a str, ext: &str) -> Result<File<'a>, Error> {
    let mut s = Scanner {
        f: File {
            src,
            t: Vec::with_capacity((src.len() / 4).min(65536)),
            comments: Vec::new(),
            ts: matches!(ext, "ts" | "tsx" | "mts" | "cts"),
            jsx: false,
        },
        b: src.as_bytes(),
        i: usize::from(src.starts_with('\u{feff}')) * 3,
        allow_jsx: matches!(ext, "jsx" | "tsx" | "js" | "mjs" | "cjs"),
        depth: 0,
        parent: u32::MAX,
    };
    if s.rest().starts_with("#!") {
        s.line()
    }
    s.code(None)?;
    Ok(s.f)
}
impl<'a> Scanner<'a> {
    fn rest(&self) -> &'a str {
        &self.f.src[self.i..]
    }
    fn peek(&self, n: usize) -> u8 {
        self.b.get(self.i + n).copied().unwrap_or(0)
    }
    fn escape_length(&self) -> usize {
        if self.peek(1) != b'u' {
            return 0;
        }
        if self.peek(2) == b'{' {
            let mut j = 3;
            while j < 9 && self.peek(j).is_ascii_hexdigit() {
                j += 1
            }
            if j > 3 && self.peek(j) == b'}' {
                return j + 1;
            }
        } else if (2..6).all(|j| self.peek(j).is_ascii_hexdigit()) {
            return 6;
        }
        0
    }
    fn identifier(&mut self) {
        loop {
            match self.peek(0) {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$' => self.i += 1,
                b'\\' => {
                    let n = self.escape_length();
                    if n == 0 {
                        break;
                    }
                    self.i += n
                }
                128..=255 if !self.rest().starts_with(char::is_whitespace) => self.take(),
                _ => break,
            }
        }
    }
    fn take(&mut self) {
        self.i += self.rest().chars().next().map_or(0, char::len_utf8);
    }
    fn line(&mut self) {
        self.i += self
            .rest()
            .find(['\r', '\n', '\u{2028}', '\u{2029}'])
            .unwrap_or(self.b.len() - self.i);
    }
    fn push(&mut self, start: usize, kind: Kind) -> usize {
        let id = self.f.t.len();
        self.f.t.push(Token {
            start,
            end: self.i,
            pair: id,
            parent: self.parent,
            kind,
        });
        id
    }
    fn link(&mut self, a: usize, b: usize) {
        self.f.t[a].pair = b;
        self.f.t[b].pair = a
    }
    fn quote(&mut self, q: u8) -> Result<(), Error> {
        let start = self.i;
        self.i += 1;
        while self.i < self.b.len() {
            let c = self.peek(0);
            self.i += 1;
            if c == q {
                return Ok(());
            }
            if c == b'\\' && self.i < self.b.len() {
                if self.peek(0) == b'\r' && self.peek(1) == b'\n' {
                    self.i += 1
                }
                self.i += 1;
            } else if matches!(c, b'\n' | b'\r') {
                break;
            }
        }
        Err((start, "Unterminated string"))
    }
    fn regexp(&mut self) -> Result<(), Error> {
        let start = self.i;
        self.i += 1;
        let mut class = false;
        while self.i < self.b.len() {
            let c = self.peek(0);
            self.i += 1;
            match c {
                b'\\' if self.i < self.b.len() => self.i += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    while self.peek(0).is_ascii_alphabetic() {
                        self.i += 1
                    }
                    return Ok(());
                }
                b'\n' | b'\r' => break,
                _ => {}
            }
        }
        Err((start, "Unterminated regular expression"))
    }
    fn template(&mut self) -> Result<(), Error> {
        let start = self.i;
        self.i += 1;
        let mut chunk = start;
        while self.i < self.b.len() {
            match self.peek(0) {
                96 => {
                    self.i += 1;
                    self.push(chunk, Kind::Text);
                    return Ok(());
                }
                b'\\' => self.i = (self.i + 2).min(self.b.len()),
                b'$' if self.peek(1) == b'{' => {
                    self.i += 1;
                    self.push(chunk, Kind::Text);
                    self.group(b'}')?;
                    chunk = self.i;
                }
                _ => self.i += 1,
            }
        }
        Err((start, "Unterminated template literal"))
    }
    /// Distinguish a TSX opening tag from nested generic parameters
    /// followed by a function parameter list.
    fn type_parameters(&self) -> bool {
        let text = self.rest();
        let mut depth = 0;
        for (i, c) in text.bytes().enumerate() {
            match c {
                b'<' => depth += 1,
                b'>' if text.as_bytes().get(i.wrapping_sub(1)) != Some(&b'=') => {
                    depth -= 1;
                    if depth == 0 {
                        let rest = text[i + 1..].trim_start();
                        if !rest.starts_with('(') {
                            return false;
                        }
                        let params = &text[..i];
                        return self.f.prev(self.f.t.len()) == "new"
                            || params.contains(',')
                            || params.contains(" extends ")
                            || rest
                                .split_once(')')
                                .is_some_and(|(_, tail)| tail.trim_start().starts_with("=>"));
                    }
                }
                b';' if depth == 1 => return false,
                _ => {}
            }
        }
        false
    }

    fn jsx(&mut self) -> Result<(), Error> {
        let start = self.i;
        let mut levels = 0;
        self.f.jsx = true;
        loop {
            let at = self.i;
            if at >= self.b.len() {
                return Err((start, "Unclosed JSX element"));
            }
            match self.peek(0) {
                b'{' => self.group(b'}')?,
                b'<' => {
                    let close = self.peek(1) == b'/';
                    self.i += if close { 2 } else { 1 };
                    self.push(at, Kind::Text);
                    loop {
                        let p = self.i;
                        if p >= self.b.len() {
                            return Err((at, "Unclosed JSX tag"));
                        }
                        match self.peek(0) {
                            b'>' => {
                                self.i += 1;
                                self.push(p, Kind::Text);
                                if close {
                                    levels -= 1
                                } else if self.b[p - 1] != b'/' {
                                    levels += 1
                                }
                                if levels == 0 {
                                    return Ok(());
                                }
                                break;
                            }
                            b'{' => self.group(b'}')?,
                            b'"' | b'\'' => {
                                // JSX attributes are raw strings. Newlines are valid
                                // and backslashes have no quote-escaping semantics.
                                let quote = self.peek(0);
                                let n = self.b[p + 1..]
                                    .iter()
                                    .position(|&b| b == quote)
                                    .ok_or((p, "Unterminated JSX attribute"))?;
                                self.i = p + n + 2;
                                self.push(p, Kind::String);
                            }
                            c if c.is_ascii_whitespace() => self.i += 1,
                            c if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 128 => {
                                while self.peek(0).is_ascii_alphanumeric()
                                    || matches!(self.peek(0), b'_' | b'$' | b'-' | b':' | 128..=255)
                                {
                                    self.i += 1
                                }
                                self.push(p, Kind::Tag);
                            }
                            _ => {
                                self.i += 1;
                                self.push(p, Kind::Text);
                            }
                        }
                    }
                }
                _ => {
                    while self.i < self.b.len() && !matches!(self.peek(0), b'{' | b'<') {
                        self.i += 1
                    }
                    self.push(at, Kind::Text);
                }
            }
        }
    }
    fn group(&mut self, close: u8) -> Result<(), Error> {
        if self.depth >= 384 {
            return Err((self.i, "Nesting limit reached"));
        }
        let p = self.i;
        self.i += 1;
        let a = self.push(p, Kind::Op);
        let parent = std::mem::replace(&mut self.parent, a as u32);
        self.depth += 1;
        self.code(Some(close))?;
        self.depth -= 1;
        self.parent = parent;
        self.link(a, self.f.t.len() - 1);
        Ok(())
    }
    fn code(&mut self, close: Option<u8>) -> Result<(), Error> {
        let mut expr = true;
        while self.i < self.b.len() {
            let p = self.i;
            let c = self.peek(0);
            let d = self.peek(1);
            let kind = match c {
                b' ' | b'\t' | b'\n' | b'\r' | 11 | 12 => {
                    self.i += 1;
                    continue;
                }
                128..=255 if self.rest().starts_with(char::is_whitespace) => {
                    self.take();
                    continue;
                }
                b'/' if d == b'/' => {
                    self.line();
                    self.f.comments.push(p..self.i);
                    continue;
                }
                b'/' if d == b'*' => {
                    self.i += 2;
                    self.i += self
                        .rest()
                        .find("*/")
                        .ok_or((p, "Unclosed block comment"))?
                        + 2;
                    self.f.comments.push(p..self.i);
                    continue;
                }
                b')' | b'}' | b']' => {
                    if Some(c) != close {
                        return Err((p, "Unexpected closing delimiter"));
                    }
                    self.i += 1;
                    self.push(p, Kind::Op);
                    return Ok(());
                }
                b'(' | b'[' | b'{' => {
                    let before = self.f.prev(self.f.t.len());
                    self.group(if c == b'(' { b')' } else { c + 2 })?;
                    expr = c == b'('
                        && matches!(before, "if" | "while" | "for" | "with" | "catch" | "switch");
                    continue;
                }
                b'\'' | b'"' => {
                    self.quote(c)?;
                    Kind::String
                }
                96 => {
                    self.template()?;
                    expr = false;
                    continue;
                }
                b'/' if expr => {
                    self.regexp()?;
                    Kind::Regex
                }
                b'<' if expr
                    && self.allow_jsx
                    && (d == b'>' || d.is_ascii_alphabetic())
                    && !(self.f.ts && self.type_parameters()) =>
                {
                    self.jsx()?;
                    expr = false;
                    continue;
                }
                b'0'..=b'9' | b'.' if c != b'.' || d.is_ascii_digit() => {
                    if c == b'0' && matches!(d, b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                        self.i += 2;
                        while self.peek(0).is_ascii_hexdigit() || self.peek(0) == b'_' {
                            self.i += 1
                        }
                    } else {
                        while self.peek(0).is_ascii_digit() || self.peek(0) == b'_' {
                            self.i += 1
                        }
                        if self.peek(0) == b'.' {
                            self.i += 1;
                            while self.peek(0).is_ascii_digit() || self.peek(0) == b'_' {
                                self.i += 1
                            }
                        }
                        if matches!(self.peek(0), b'e' | b'E') {
                            self.i += 1;
                            if matches!(self.peek(0), b'+' | b'-') {
                                self.i += 1
                            }
                            while self.peek(0).is_ascii_digit() || self.peek(0) == b'_' {
                                self.i += 1
                            }
                        }
                    }
                    if self.peek(0) == b'n' {
                        self.i += 1
                    }
                    Kind::Number
                }
                b'\\' if self.escape_length() > 0 => {
                    self.identifier();
                    Kind::Name
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | 128..=255 => {
                    self.identifier();
                    Kind::Name
                }
                _ => {
                    self.i += match (c, d, self.peek(2)) {
                        (b'>', b'>', b'>') if self.peek(3) == b'=' => 4,
                        (b'=' | b'!', b'=', b'=') | (b'.', b'.', b'.') | (b'>', b'>', b'>') => 3,
                        (a, b, b'=')
                            if a == b && matches!(a, b'&' | b'|' | b'?' | b'*' | b'<' | b'>') =>
                        {
                            3
                        }
                        (a, b, _)
                            if a == b
                                && matches!(
                                    a,
                                    b'+' | b'-' | b'&' | b'|' | b'?' | b'*' | b'<' | b'>'
                                ) =>
                        {
                            2
                        }
                        (
                            b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&'
                            | b'|' | b'^',
                            b'=',
                            _,
                        )
                        | (b'=', b'>', _)
                        | (b'?', b'.', _) => 2,
                        _ => 1,
                    };
                    Kind::Op
                }
            };
            let id = self.push(p, kind);
            expr = match kind {
                Kind::Name => {
                    self.f.at(id) == "default" && self.f.prev(id) == "export"
                        || matches!(
                            self.f.at(id),
                            "throw"
                                | "case"
                                | "typeof"
                                | "delete"
                                | "void"
                                | "return"
                                | "yield"
                                | "await"
                                | "in"
                                | "of"
                                | "instanceof"
                                | "else"
                                | "do"
                                | "new"
                        )
                }
                Kind::Op => !matches!(self.f.at(id), "++" | "--" | "." | "?."),
                _ => false,
            }
        }
        if close.is_some() {
            Err((self.i, "Unclosed delimiter"))
        } else {
            Ok(())
        }
    }
}
