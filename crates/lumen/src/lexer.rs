//! Hand-written tokenizer. Produces the full `Vec<Token>` up front (scripts are small enough that
//! streaming buys nothing) and resolves the classic `/`-is-it-a-regex-or-division ambiguity by
//! tracking whether the previously emitted token can end an expression.

use crate::token::{keyword, punctuator, Tok, Token, TplPart};

pub struct LexError {
    pub message: String,
    pub line: u32,
    pub offset: u32,
    /// The lexer ran out of input mid-construct (unterminated template/comment/...). A REPL uses
    /// this to keep reading lines instead of reporting a SyntaxError.
    pub at_eof: bool,
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    line: u32,
    out: Vec<Token<'a>>,
    /// Private identifiers in this token stream; template substitutions are lexed separately.
    has_private_names: bool,
    nl_pending: bool,
    /// Script goal: Annex B HTML-like comments are recognised. Off for modules.
    html_comments: bool,
    /// Set while reading a string that contained a legacy octal / `\8` / `\9` escape.
    pending_legacy: bool,
    /// Set while reading a string that contained a lone (unpaired) surrogate `\u` escape.
    pending_lone_surrogate: bool,
    /// One entry per open `{`: `true` if it opened a block/function body (statement position),
    /// `false` if an object literal (expression position). Used to disambiguate a `/` after `}`.
    brace_stack: Vec<bool>,
    /// Track nested parentheses so only a control head's closing `)` starts a statement.
    control_parens: Vec<bool>,
    last_close_control: bool,
    last_update_postfix: bool,
    /// Byte offset where the token currently being scanned began.
    tok_start: usize,
    /// Classification of the most recently closed `}` (`true` = a block). A `/` after a block-closing
    /// `}` begins a regex; after an object-literal-closing `}` it is division.
    last_close_block: bool,
    /// One entry per `function` keyword whose body has not opened yet: `true` if the function is an
    /// *expression* (so its body `}` is followed by division), `false` if a *declaration* (its `}`
    /// ends a statement, so a `/` after it is a regex).
    pending_fn: Vec<bool>,
    /// Set when a `class` keyword is pushed: the next `{` is the class body, classified by
    /// whether the class was a declaration (statement position) or an expression.
    pending_class: Option<bool>,
}

/// Tokenize `src`. A lex error is reported as a SyntaxError by the caller.
#[cfg(any(test, feature = "bench"))]
pub fn tokenize(src: &str) -> Result<Vec<Token<'_>>, LexError> {
    tokenize_for_parser(src, true).map(|(tokens, _)| tokens)
}

/// Tokenize with an explicit goal: `html_comments` is true for Scripts (Annex B `<!--`/`-->`
/// comments apply) and false for Modules (where they are ordinary punctuation, i.e. errors).
pub(crate) fn tokenize_for_parser(
    src: &str,
    html_comments: bool,
) -> Result<(Vec<Token<'_>>, bool), LexError> {
    let mut lx = Lexer {
        src,
        pos: 0,
        line: 1,
        // Avoid repeated growth on typical JS, but bound the initial allocation
        // for large comments, strings and other single-token inputs.
        out: Vec::with_capacity((src.len() / 2 + 1).min(32 * 1024)),
        has_private_names: false,
        nl_pending: false,
        html_comments,
        pending_legacy: false,
        pending_lone_surrogate: false,
        brace_stack: Vec::new(),
        control_parens: Vec::new(),
        last_close_control: false,
        last_update_postfix: false,
        tok_start: 0,
        last_close_block: false,
        pending_fn: Vec::new(),
        pending_class: None,
    };
    lx.run()?;
    Ok((lx.out, lx.has_private_names))
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<char> {
        let b = *self.src.as_bytes().get(self.pos)?;
        if b.is_ascii() {
            Some(b as char)
        } else {
            self.src[self.pos..].chars().next()
        }
    }
    fn peek2(&self) -> Option<char> {
        self.peek_at(1)
    }
    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.src.get(self.pos..)?.chars().nth(ahead)
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }
    fn err(&self, message: impl Into<String>) -> LexError {
        LexError {
            message: message.into(),
            line: self.line,
            offset: self.tok_start as u32,
            at_eof: self.pos >= self.src.len(),
        }
    }

    /// Whether the previously emitted token permits a regex literal to follow (i.e. we are at the
    /// start of an expression). After a value-producing token (`)`, `]`, identifier, number, etc.)
    /// a `/` is division; otherwise it begins a regex.
    fn regex_allowed(&self) -> bool {
        let after_dot = matches!(
            self.out.iter().rev().nth(1).map(|t| &t.kind),
            Some(Tok::Punct("." | "?."))
        );
        match self.out.last().map(|t| &t.kind) {
            None => true,
            Some(Tok::Num(_) | Tok::BigInt(_) | Tok::Str(_) | Tok::Template(_) | Tok::Regex(_)) => {
                false
            }
            // `await`/`yield` are contextual: when they are keywords (module top level, async or
            // generator bodies) they prefix an expression, so a following `/` starts a regex. They
            // are `Ident` tokens here since the lexer lacks that context; allow the regex form —
            // division right after a bare `await`/`yield` *identifier* is vanishingly rare.
            // After `.` or `?.`, they are property names rather than expression prefixes.
            Some(kind @ (Tok::Ident(_) | Tok::OwnedIdent(_))) => {
                !after_dot && matches!(kind.ident(), Some("await" | "yield"))
            }
            Some(Tok::Keyword(k)) => {
                !after_dot && !matches!(*k, "this" | "super" | "true" | "false" | "null")
            }
            Some(Tok::Punct(p)) => match *p {
                ")" => self.last_close_control,
                "]" => false,
                "++" | "--" => !self.last_update_postfix,
                "}" => self.last_close_block,
                _ => true,
            },
            Some(Tok::Eof) => false,
        }
    }

    /// Classify an opening `{` (about to be pushed): does the matching `}` end at statement position
    /// (a block, control body, or function *declaration* body → a following `/` is a regex) or at
    /// value position (an object literal or function *expression* body → division)?
    fn brace_ends_statement(&mut self) -> bool {
        let prev_is_paren = matches!(self.out.last().map(|t| &t.kind), Some(Tok::Punct(")")));
        if prev_is_paren {
            // A body after `)` — either a function body (classified by `pending_fn`) or a control
            // block / method (statement position).
            return match self.pending_fn.pop() {
                Some(is_expr) => !is_expr,
                None => true,
            };
        }
        match self.out.last().map(|t| &t.kind) {
            None => true,
            Some(Tok::Punct(p)) => matches!(*p, ";" | "{" | "}" | "=>"),
            Some(Tok::Keyword(k)) => matches!(*k, "else" | "do" | "try" | "finally"),
            _ => false,
        }
    }

    /// A declaration ends at statement position, where a slash can start a regex.
    fn declaration_position(&self, previous: Option<&Tok<'_>>) -> bool {
        match previous {
            None => true,
            Some(Tok::Punct(p)) => match *p {
                ";" | "{" => true,
                "}" => self.last_close_block,
                _ => false,
            },
            Some(Tok::Keyword(k)) => {
                matches!(*k, "else" | "do" | "try" | "finally" | "export" | "default")
            }
            _ => false,
        }
    }

    fn function_is_declaration(&self) -> bool {
        let mut tokens = self.out.iter().rev();
        let mut previous = tokens.next();
        if matches!(previous.map(|t| &t.kind), Some(Tok::Ident("async"))) {
            // A line break separates the identifier from a new declaration.
            // Otherwise classify the entire async function from its prefix.
            if self.nl_pending {
                return true;
            }
            previous = tokens.next();
        }
        self.declaration_position(previous.map(|t| &t.kind))
    }

    fn push_keyword(&mut self, word: &'static str) {
        match word {
            "function" => {
                let is_expr = !self.function_is_declaration();
                self.pending_fn.push(is_expr);
            }
            "class" => {
                self.pending_class =
                    Some(self.declaration_position(self.out.last().map(|t| &t.kind)));
            }
            _ => {}
        }
        self.push(Tok::Keyword(word));
    }

    fn push_punct(&mut self, punct: &'static str) {
        match punct {
            "(" => {
                let mut prev = self.out.iter().rev().map(|t| &t.kind);
                let control = match prev.next() {
                    Some(Tok::Keyword("if" | "while" | "for" | "with")) => true,
                    Some(Tok::Ident("await")) => matches!(prev.next(), Some(Tok::Keyword("for"))),
                    _ => false,
                };
                // A keyword used as a property name (obj.if()) still opens a call.
                self.control_parens
                    .push(control && !matches!(prev.next(), Some(Tok::Punct("." | "?."))));
            }
            ")" => {
                self.last_close_control = self.control_parens.pop().unwrap_or(false);
            }
            "++" | "--" => {
                // A postfix update must follow an operand on the same line.
                // Even keywords can end a target when used as property names.
                let property = matches!(
                    self.out.iter().rev().nth(1).map(|t| &t.kind),
                    Some(Tok::Punct("."))
                );
                self.last_update_postfix = !self.nl_pending && (property || !self.regex_allowed());
            }
            "{" => {
                // A pending `class` head claims this `{` as its body: the closing `}` sits at
                // statement position exactly when the class is a declaration.
                let ends_stmt = match self.pending_class.take() {
                    Some(is_decl) => is_decl,
                    None => self.brace_ends_statement(),
                };
                self.brace_stack.push(ends_stmt);
            }
            "}" => {
                self.last_close_block = self.brace_stack.pop().unwrap_or(false);
            }
            _ => {}
        }
        self.push(Tok::Punct(punct));
    }

    // Keep delimiter and declaration tracking off the identifier and literal paths.
    #[inline]
    fn push(&mut self, kind: Tok<'a>) {
        let nl = self.nl_pending;
        self.nl_pending = false;
        self.out.push(Token {
            kind,
            line: self.line,
            start: self.tok_start as u32,
            end: self.pos as u32,
            nl_before: nl,
            legacy_octal: false,
            escaped: false,
            lone_surrogate: false,
        });
    }
    /// Flag the most recently pushed token as having contained a `\u` escape.
    fn mark_escaped(&mut self) {
        if let Some(t) = self.out.last_mut() {
            t.escaped = true;
        }
    }
    /// Flag the most recently pushed token as containing a lone surrogate.
    fn mark_lone_surrogate(&mut self) {
        if let Some(t) = self.out.last_mut() {
            t.lone_surrogate = true;
        }
    }
    /// Flag the most recently pushed token as a legacy-octal construct.
    fn mark_legacy_octal(&mut self) {
        if let Some(t) = self.out.last_mut() {
            t.legacy_octal = true;
        }
    }

    fn run(&mut self) -> Result<(), LexError> {
        // Hashbang comment: `#!...` only at the very start of the source.
        if self.peek() == Some('#') && self.peek2() == Some('!') {
            self.skip_line_comment();
        }
        let bytes = self.src.as_bytes();
        while let Some(&byte) = bytes.get(self.pos) {
            self.tok_start = self.pos;
            // Dispatch on the first byte. Only non-ASCII input needs a decoded
            // scalar, and unambiguous single-byte tokens need no lookahead.
            match byte {
                b' ' | b'\t' | 0x0b | 0x0c | b'\n' | b'\r' => self.skip_ascii_whitespace(),
                b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | b'#' => self.read_ident()?,
                b'\\' if bytes.get(self.pos + 1) == Some(&b'u') => self.read_ident()?,
                b'0'..=b'9' => self.read_number()?,
                b'.' if bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit) => {
                    self.read_number()?
                }
                b'"' | b'\'' => self.read_string(byte as char)?,
                b'`' => self.read_template()?,
                b'/' => match bytes.get(self.pos + 1) {
                    Some(b'/') => self.skip_line_comment(),
                    Some(b'*') => self.skip_block_comment()?,
                    _ if self.regex_allowed() => self.read_regex()?,
                    _ => self.read_punct()?,
                },
                b'<' if self.html_comments && bytes[self.pos..].starts_with(b"<!--") => {
                    self.skip_line_comment()
                }
                b'-' if self.html_comments
                    && (self.nl_pending || self.out.is_empty())
                    && bytes[self.pos..].starts_with(b"-->") =>
                {
                    self.skip_line_comment()
                }
                128..=255 => {
                    let c = self.peek().unwrap();
                    if is_line_terminator(c) {
                        self.nl_pending = true;
                        self.bump();
                    } else if c.is_whitespace() || c == '\u{FEFF}' {
                        self.bump();
                    } else if is_ident_start(c) {
                        self.read_ident()?;
                    } else {
                        return Err(self.err(format!("unexpected character {c:?}")));
                    }
                }
                _ => {
                    let single = match byte {
                        b'.' if bytes.get(self.pos + 1) != Some(&b'.') => ".",
                        b'=' if !matches!(bytes.get(self.pos + 1), Some(b'=' | b'>')) => "=",
                        b'<' if !matches!(bytes.get(self.pos + 1), Some(b'=' | b'<')) => "<",
                        b'+' if bytes.get(self.pos + 1) == Some(&b'=') => {
                            self.pos += 1;
                            "+="
                        }
                        b'+' if bytes.get(self.pos + 1) == Some(&b'+') => {
                            self.pos += 1;
                            "++"
                        }
                        b'(' => "(",
                        b')' => ")",
                        b'[' => "[",
                        b']' => "]",
                        b'{' => "{",
                        b'}' => "}",
                        b',' => ",",
                        b':' => ":",
                        b';' => ";",
                        b'~' => "~",
                        b'@' => "@",
                        _ => {
                            self.read_punct()?;
                            continue;
                        }
                    };
                    self.pos += 1;
                    self.push_punct(single);
                }
            }
        }
        self.tok_start = self.pos;
        self.push(Tok::Eof);
        Ok(())
    }

    fn skip_ascii_whitespace(&mut self) {
        while let Some(&byte) = self.src.as_bytes().get(self.pos) {
            match byte {
                b' ' | b'\t' | 0x0b | 0x0c => {}
                b'\n' => {
                    self.line += 1;
                    self.nl_pending = true;
                }
                b'\r' => self.nl_pending = true,
                _ => break,
            }
            self.pos += 1;
        }
    }

    /// ASCII delimiters cannot occur inside UTF-8 continuation bytes. U+2028/U+2029 are the
    /// only non-ASCII comment terminators, so scanning bytes preserves every stopping boundary.
    fn unicode_line_separator(&self) -> bool {
        let bytes = self.src.as_bytes();
        bytes.get(self.pos) == Some(&0xe2)
            && bytes.get(self.pos + 1) == Some(&0x80)
            && matches!(bytes.get(self.pos + 2), Some(0xa8 | 0xa9))
    }

    fn skip_line_comment(&mut self) {
        while let Some(&byte) = self.src.as_bytes().get(self.pos) {
            if matches!(byte, b'\n' | b'\r') || (byte == 0xe2 && self.unicode_line_separator()) {
                break;
            }
            self.pos += 1;
        }
    }

    fn skip_block_comment(&mut self) -> Result<(), LexError> {
        self.pos += 2; // opening /*
        while let Some(&byte) = self.src.as_bytes().get(self.pos) {
            match byte {
                b'*' if self.src.as_bytes().get(self.pos + 1) == Some(&b'/') => {
                    self.pos += 2;
                    return Ok(());
                }
                b'\n' => {
                    self.line += 1;
                    self.nl_pending = true;
                }
                b'\r' => self.nl_pending = true,
                0xe2 if self.unicode_line_separator() => self.nl_pending = true,
                _ => {}
            }
            self.pos += 1;
        }
        Err(self.err("unterminated block comment"))
    }

    fn read_ident(&mut self) -> Result<(), LexError> {
        // Ordinary ASCII identifiers need no per-character String growth or UTF-8 decoding.
        // An escape or non-ASCII continuation falls back before changing the cursor.
        let bytes = self.src.as_bytes();
        if bytes
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
        {
            let mut end = self.pos + 1;
            while bytes
                .get(end)
                .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
            {
                end += 1;
            }
            if !bytes.get(end).is_some_and(|b| !b.is_ascii() || *b == b'\\') {
                let word = &self.src[self.pos..end];
                self.pos = end;
                match keyword(word) {
                    Some(word) => self.push_keyword(word),
                    None => self.push(Tok::Ident(word)),
                }
                return Ok(());
            }
        }
        let mut s = String::new();
        // A leading `#` (private name) is part of the identifier but not an ident-continue char.
        if self.peek() == Some('#') {
            self.has_private_names = true;
            s.push('#');
            self.bump();
        }
        // `\uXXXX` / `\u{...}` escapes may appear in an identifier; track that so an escaped reserved
        // word stays an Identifier (a keyword written with an escape is not the keyword).
        let mut had_escape = false;
        // The first code point must be IdentifierStart; the rest IdentifierPart. This holds for an
        // escaped code point too — so `#x` (escaped `#`) and a leading combining mark are errors.
        let mut first = true;
        loop {
            match self.peek() {
                Some('\\') if self.peek2() == Some('u') => {
                    self.bump();
                    self.bump();
                    match self.read_unicode_escape_char() {
                        Some(ch) => {
                            let ok = if first {
                                is_ident_start(ch)
                            } else {
                                is_ident_part(ch)
                            };
                            if !ok {
                                return Err(self.err("invalid character in escaped identifier"));
                            }
                            had_escape = true;
                            s.push(ch);
                            first = false;
                        }
                        None => return Err(self.err("invalid unicode escape in identifier")),
                    }
                }
                Some(c) if (first && is_ident_start(c)) || (!first && is_ident_part(c)) => {
                    s.push(c);
                    self.bump();
                    first = false;
                }
                _ => break,
            }
        }
        // A reserved word is always a keyword — even spelled with a `\u` escape. An escaped reserved
        // word can't be an Identifier (the parser rejects a keyword there), but it still works as a
        // property name (keywords are accepted in those positions).
        if let Some(word) = keyword(&s) {
            self.push_keyword(word);
            if had_escape {
                self.mark_escaped();
            }
            return Ok(());
        }
        self.push(Tok::OwnedIdent(s.into_boxed_str()));
        if had_escape {
            self.mark_escaped();
        }
        Ok(())
    }

    /// Read the body of a `\u` identifier/string escape (already consumed `\u`): either `{HEX+}` or
    /// exactly four hex digits, yielding the code point as a `char`.
    fn read_unicode_escape_char(&mut self) -> Option<char> {
        let mut hex = String::new();
        if self.peek() == Some('{') {
            self.bump();
            while let Some(c) = self.peek() {
                if c == '}' {
                    self.bump();
                    break;
                } else if c.is_ascii_hexdigit() {
                    hex.push(c);
                    self.bump();
                } else {
                    return None;
                }
            }
        } else {
            for _ in 0..4 {
                match self.peek() {
                    Some(c) if c.is_ascii_hexdigit() => {
                        hex.push(c);
                        self.bump();
                    }
                    _ => return None,
                }
            }
        }
        u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
    }

    fn read_string(&mut self, quote: char) -> Result<(), LexError> {
        // Quote/backslash/CR/LF bytes cannot occur inside a multibyte UTF-8 scalar. A literal
        // without escapes can therefore copy its original byte slice, including Unicode.
        let start = self.pos + 1;
        for (offset, &byte) in self.src.as_bytes()[start..].iter().enumerate() {
            if byte == quote as u8 {
                let end = start + offset;
                let value = self.src[start..end].into();
                self.pos = end + 1;
                self.pending_legacy = false;
                self.pending_lone_surrogate = false;
                self.push(Tok::Str(value));
                return Ok(());
            }
            if matches!(byte, b'\\' | b'\r' | b'\n') {
                break;
            }
        }
        self.bump();
        let mut s = String::new();
        let mut had_escape = false;
        self.pending_legacy = false;
        self.pending_lone_surrogate = false;
        loop {
            match self.bump() {
                None => return Err(self.err("unterminated string literal")),
                Some(c) if c == quote => break,
                Some('\\') => {
                    had_escape = true;
                    self.read_escape(&mut s)?
                }
                // U+2028/U+2029 may appear literally in a string (json-superset); only CR/LF end it.
                Some(c @ ('\u{2028}' | '\u{2029}')) => s.push(c),
                Some(c) if is_line_terminator(c) => {
                    return Err(self.err("unterminated string literal"))
                }
                Some(c) => s.push(c),
            }
        }
        self.push(Tok::Str(s.into()));
        // A directive prologue string that used escapes never matches "use strict".
        if had_escape {
            self.mark_escaped();
        }
        if self.pending_legacy {
            self.mark_legacy_octal();
            self.pending_legacy = false;
        }
        if self.pending_lone_surrogate {
            self.mark_lone_surrogate();
            self.pending_lone_surrogate = false;
        }
        Ok(())
    }

    fn read_template(&mut self) -> Result<(), LexError> {
        self.bump(); // opening backtick
        let mut parts: Vec<TplPart> = Vec::new();
        let mut cooked = String::new();
        // An invalid escape poisons the chunk's cooked value (None) instead of erroring: the
        // parser rejects it later unless the template is tagged.
        let mut invalid = false;
        let mut raw_start = self.pos; // raw source of the current chunk starts here
        loop {
            // The template's raw value normalizes line terminators: <CR><LF> and <CR> → <LF>.
            let raw_of = |text: &str| -> String { text.replace("\r\n", "\n").replace('\r', "\n") };
            match self.peek() {
                None => return Err(self.err("unterminated template literal")),
                Some('`') => {
                    let raw = raw_of(&self.src[raw_start..self.pos]);
                    self.bump();
                    parts.push(TplPart::Str {
                        cooked: (!std::mem::take(&mut invalid))
                            .then(|| std::mem::take(&mut cooked)),
                        raw,
                    });
                    break;
                }
                Some('$') if self.peek2() == Some('{') => {
                    let raw = raw_of(&self.src[raw_start..self.pos]);
                    parts.push(TplPart::Str {
                        cooked: (!std::mem::take(&mut invalid))
                            .then(|| std::mem::take(&mut cooked)),
                        raw,
                    });
                    cooked.clear();
                    self.bump(); // '$'
                    self.bump(); // '{'
                    parts.push(TplPart::Sub {
                        offset: self.pos as u32,
                        source: self.read_template_sub()?,
                    });
                    raw_start = self.pos;
                }
                Some('\\') => {
                    // Octal / `\8` / `\9` / malformed hex-unicode escapes poison the chunk's
                    // cooked value; a tagged template accepts them (cooked = undefined).
                    if !self.template_escape_ok() {
                        invalid = true;
                        self.bump(); // the backslash
                        self.bump(); // the character after it
                        continue;
                    }
                    self.pending_legacy = false;
                    self.bump(); // consume the backslash
                    self.read_escape(&mut cooked)?;
                    if self.pending_legacy {
                        invalid = true;
                    }
                }
                Some('\r') => {
                    // The cooked value normalizes <CR><LF> and lone <CR> to <LF> (like raw).
                    self.bump();
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                    cooked.push('\n');
                }
                Some(c) => {
                    self.bump();
                    cooked.push(c);
                }
            }
        }
        self.push(Tok::Template(parts.into_boxed_slice()));
        Ok(())
    }

    /// Read the raw source inside a `${ ... }` hole, returning it verbatim for the parser to
    /// sub-parse. Tracks `{}` nesting and skips over string/template literals so their braces and
    /// backticks don't confuse the matching.
    fn read_template_sub(&mut self) -> Result<String, LexError> {
        let mut src = String::new();
        let mut depth = 0i32;
        let mut nested = Vec::new();
        // Last non-whitespace char emitted, to disambiguate `/` (regex vs division) the same way the
        // main lexer does — so quotes/braces inside a regex literal don't confuse the brace scan.
        let mut last_sig: Option<char> = None;
        loop {
            // Comments: copy verbatim (their `'"{}` are inert).
            if self.peek() == Some('/') && self.peek2() == Some('/') {
                while let Some(c) = self.peek() {
                    if is_line_terminator(c) {
                        break;
                    }
                    src.push(c);
                    self.bump();
                }
                continue;
            }
            if self.peek() == Some('/') && self.peek2() == Some('*') {
                src.push_str("/*");
                self.bump();
                self.bump();
                loop {
                    match self.bump() {
                        None => return Err(self.err("unterminated comment in template")),
                        Some('*') if self.peek() == Some('/') => {
                            src.push_str("*/");
                            self.bump();
                            break;
                        }
                        Some(c) => src.push(c),
                    }
                }
                continue;
            }
            // Regex literal: copy verbatim (its `'"{}` are inert).
            if self.peek() == Some('/') && regex_allowed_after(last_sig) {
                self.copy_regex(&mut src)?;
                last_sig = Some(')'); // a regex is a value: a following `/` is division
                continue;
            }
            match self.bump() {
                None => return Err(self.err("unterminated template substitution")),
                Some('}') if depth == 0 && nested.is_empty() => return Ok(src),
                Some('}') if depth == 0 => {
                    src.push('}');
                    if self.copy_template_chunk(&mut src)? {
                        last_sig = None;
                    } else {
                        depth = nested.pop().unwrap();
                        last_sig = Some(')');
                    }
                }
                Some('}') => {
                    depth -= 1;
                    src.push('}');
                    last_sig = Some('}');
                }
                Some('{') => {
                    depth += 1;
                    src.push('{');
                    last_sig = Some('{');
                }
                Some(q @ ('"' | '\'')) => {
                    self.copy_quoted(q, &mut src)?;
                    last_sig = Some(')'); // string is a value
                }
                Some('`') => {
                    src.push('`');
                    nested.push(depth);
                    depth = 0;
                    if self.copy_template_chunk(&mut src)? {
                        last_sig = None;
                    } else {
                        depth = nested.pop().unwrap();
                        last_sig = Some(')');
                    }
                }
                Some(c) => {
                    src.push(c);
                    if !c.is_whitespace() {
                        last_sig = Some(c);
                    }
                }
            }
        }
    }

    /// Copy nested template text until a substitution (true) or closing backtick (false).
    /// Inside substitutions the usual regex, comment and quoted-string rules apply.
    fn copy_template_chunk(&mut self, src: &mut String) -> Result<bool, LexError> {
        while let Some(c) = self.bump() {
            src.push(c);
            match c {
                '\\' => {
                    if let Some(next) = self.bump() {
                        src.push(next);
                    }
                }
                '`' => return Ok(false),
                '$' if self.peek() == Some('{') => {
                    self.bump();
                    src.push('{');
                    return Ok(true);
                }
                _ => {}
            }
        }
        Err(self.err("unterminated nested template"))
    }

    /// Copy a string literal (already past the opening `quote` is NOT consumed — we push it) into
    /// `out`, respecting escapes, up to and including the matching quote.
    fn copy_quoted(&mut self, quote: char, out: &mut String) -> Result<(), LexError> {
        out.push(quote);
        loop {
            match self.bump() {
                None => return Err(self.err("unterminated string in template")),
                Some('\\') => {
                    out.push('\\');
                    if let Some(c) = self.bump() {
                        out.push(c);
                    }
                }
                Some(c) if c == quote => {
                    out.push(c);
                    return Ok(());
                }
                Some(c) => out.push(c),
            }
        }
    }

    /// Copy a regex literal `/body/flags` verbatim into `out` (the leading `/` is at the cursor).
    fn copy_regex(&mut self, out: &mut String) -> Result<(), LexError> {
        out.push('/');
        self.bump(); // opening /
        let mut in_class = false;
        loop {
            match self.bump() {
                None => return Err(self.err("unterminated regex in template")),
                Some('\\') => {
                    out.push('\\');
                    if let Some(c) = self.bump() {
                        out.push(c);
                    }
                }
                Some('[') => {
                    in_class = true;
                    out.push('[');
                }
                Some(']') => {
                    in_class = false;
                    out.push(']');
                }
                Some('/') if !in_class => {
                    out.push('/');
                    break;
                }
                Some(c) => out.push(c),
            }
        }
        while let Some(c) = self.peek() {
            if is_ident_part(c) {
                out.push(c);
                self.bump();
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Whether the escape starting at the current `\` is valid in a template's cooked string:
    /// no octal / `\8` / `\9`, `\x` needs two hex digits, `\u` four (or a braced code point).
    fn template_escape_ok(&self) -> bool {
        let at = |k: usize| self.peek_at(k);
        let hex = |c: Option<char>| c.is_some_and(|c| c.is_ascii_hexdigit());
        match at(1) {
            Some('0') => !matches!(at(2), Some(c) if c.is_ascii_digit()),
            Some(c @ '1'..='9') => {
                let _ = c;
                false
            }
            Some('x') => hex(at(2)) && hex(at(3)),
            Some('u') => {
                if at(2) == Some('{') {
                    let mut k = 3;
                    let mut digits = 0u32;
                    let mut v: u64 = 0;
                    loop {
                        match at(k) {
                            Some('}') => return digits > 0 && v <= 0x10FFFF,
                            Some(c) if c.is_ascii_hexdigit() => {
                                digits += 1;
                                v = (v.saturating_mul(16)) + c.to_digit(16).unwrap() as u64;
                                if digits > 8 {
                                    return false;
                                }
                            }
                            _ => return false,
                        }
                        k += 1;
                    }
                } else {
                    hex(at(2)) && hex(at(3)) && hex(at(4)) && hex(at(5))
                }
            }
            None => false,
            _ => true,
        }
    }

    fn read_escape(&mut self, out: &mut String) -> Result<(), LexError> {
        match self.bump() {
            None => Err(self.err("unterminated escape")),
            Some('n') => {
                out.push('\n');
                Ok(())
            }
            Some('t') => {
                out.push('\t');
                Ok(())
            }
            Some('r') => {
                out.push('\r');
                Ok(())
            }
            Some('b') => {
                out.push('\u{0008}');
                Ok(())
            }
            Some('f') => {
                out.push('\u{000C}');
                Ok(())
            }
            Some('v') => {
                out.push('\u{000B}');
                Ok(())
            }
            Some('0') if !self.peek().is_some_and(|c| c.is_ascii_digit()) => {
                out.push('\0');
                Ok(())
            }
            // Legacy octal escape: 1-3 octal digits (first three only if value <= 0o377).
            Some(c @ '0'..='7') => {
                let mut val = c.to_digit(8).unwrap();
                let max = if c <= '3' { 2 } else { 1 };
                let mut taken = 0;
                while taken < max && self.peek().is_some_and(|d| ('0'..='7').contains(&d)) {
                    val = val * 8 + self.bump().unwrap().to_digit(8).unwrap();
                    taken += 1;
                }
                out.push(char::from_u32(val).unwrap_or('\u{FFFD}'));
                self.pending_legacy = true;
                Ok(())
            }
            // `\8` / `\9` (NonOctalDecimalEscape): the digit itself, but still legacy.
            Some(c @ ('8' | '9')) => {
                out.push(c);
                self.pending_legacy = true;
                Ok(())
            }
            Some('x') => {
                let hi = self.bump().ok_or_else(|| self.err("bad \\x escape"))?;
                let lo = self.bump().ok_or_else(|| self.err("bad \\x escape"))?;
                let n = u32::from_str_radix(&format!("{hi}{lo}"), 16)
                    .map_err(|_| self.err("bad \\x escape"))?;
                out.push(char::from_u32(n).unwrap_or('\u{FFFD}'));
                Ok(())
            }
            Some('u') => self.read_unicode_escape(out),
            Some('\r') => {
                // A CRLF pair is a single LineTerminatorSequence for a line continuation.
                if self.peek() == Some('\n') {
                    self.bump();
                }
                Ok(())
            }
            Some(c) if is_line_terminator(c) => Ok(()), // line continuation
            Some(c) => {
                out.push(c);
                Ok(())
            }
        }
    }

    fn read_unicode_escape(&mut self, out: &mut String) -> Result<(), LexError> {
        let mut hex = String::new();
        if self.peek() == Some('{') {
            self.bump();
            while let Some(c) = self.peek() {
                if c == '}' {
                    break;
                }
                hex.push(c);
                self.bump();
            }
            if self.bump() != Some('}') {
                return Err(self.err("unterminated \\u{...} escape"));
            }
        } else {
            for _ in 0..4 {
                hex.push(self.bump().ok_or_else(|| self.err("bad \\u escape"))?);
            }
        }
        let n = u32::from_str_radix(&hex, 16).map_err(|_| self.err("bad \\u escape"))?;
        if n > 0x10FFFF {
            return Err(self.err("undefined Unicode code-point"));
        }
        if n >= crate::jstr::SMUGGLE_BASE {
            // A smuggle-range character is canonically its smuggled surrogate pair.
            let v = n - 0x10000;
            out.push(crate::jstr::smuggle(0xD800 + (v >> 10) as u16));
            out.push(crate::jstr::smuggle(0xDC00 + (v & 0x3FF) as u16));
            return Ok(());
        }
        if let Some(c) = char::from_u32(n) {
            out.push(c);
            return Ok(());
        }
        // `n` is a surrogate code point. A high surrogate followed by a `\u` low surrogate combines
        // into a single astral code point; anything else is a lone surrogate (representable as a JS
        // string but flagged so it can be rejected as a ModuleExportName).
        if (0xD800..=0xDBFF).contains(&n) && self.peek() == Some('\\') && self.peek2() == Some('u')
        {
            let save = self.pos;
            let save_line = self.line;
            self.bump(); // '\'
            self.bump(); // 'u'
            let mut lo = String::new();
            let mut ok = true;
            if self.peek() == Some('{') {
                self.bump();
                while let Some(c) = self.peek() {
                    if c == '}' {
                        break;
                    }
                    lo.push(c);
                    self.bump();
                }
                if self.bump() != Some('}') {
                    ok = false;
                }
            } else {
                for _ in 0..4 {
                    match self.peek() {
                        Some(c) if c.is_ascii_hexdigit() => {
                            lo.push(c);
                            self.bump();
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
            }
            let low = if ok {
                u32::from_str_radix(&lo, 16).ok()
            } else {
                None
            };
            if let Some(low) = low.filter(|l| (0xDC00..=0xDFFF).contains(l)) {
                let cp = 0x10000 + ((n - 0xD800) << 10) + (low - 0xDC00);
                if cp < crate::jstr::SMUGGLE_BASE {
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                } else {
                    // A smuggle-range character is canonically its smuggled pair.
                    out.push(crate::jstr::smuggle(n as u16));
                    out.push(crate::jstr::smuggle(low as u16));
                }
                return Ok(());
            }
            // Not a valid low surrogate: rewind and treat the high surrogate as lone.
            self.pos = save;
            self.line = save_line;
        }
        self.pending_lone_surrogate = true;
        out.push(crate::jstr::smuggle(n as u16));
        Ok(())
    }

    /// A numeric separator `_` is only legal immediately between two digits of the given radix.
    fn validate_seps(&self, lo: usize, hi: usize, radix: u32) -> Result<(), LexError> {
        let s = &self.src.as_bytes()[lo..hi];
        for (i, &c) in s.iter().enumerate() {
            if c == b'_' {
                let prev = i.checked_sub(1).and_then(|j| s.get(j));
                let next = s.get(i + 1);
                let ok = prev.is_some_and(|p| (*p as char).is_digit(radix))
                    && next.is_some_and(|n| (*n as char).is_digit(radix));
                if !ok {
                    return Err(self.err("invalid use of numeric separator"));
                }
            }
        }
        Ok(())
    }

    fn read_number(&mut self) -> Result<(), LexError> {
        self.read_number_inner()?;
        // The SourceCharacter following a NumericLiteral must not be an IdentifierStart or digit.
        if self
            .peek()
            .is_some_and(|c| is_ident_start(c) || c.is_ascii_digit() || c == '\\')
        {
            return Err(self.err("identifier starts immediately after numeric literal"));
        }
        Ok(())
    }

    fn read_number_inner(&mut self) -> Result<(), LexError> {
        let start = self.pos;
        // Short decimal integers are exact. Exclude legacy leading
        // zeroes and every suffix that could extend the number.
        let bytes = self.src.as_bytes();
        if bytes[start].is_ascii_digit() {
            let mut end = start + 1;
            let mut n = u32::from(bytes[start] - b'0');
            while end - start < 9 && bytes.get(end).is_some_and(u8::is_ascii_digit) {
                n = n * 10 + u32::from(bytes[end] - b'0');
                end += 1;
            }
            if (end == start + 1 || bytes[start] != b'0')
                && !bytes
                    .get(end)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
            {
                self.pos = end;
                self.push(Tok::Num(f64::from(n)));
                return Ok(());
            }
        }
        let mut radix = 10u32;
        if self.peek() == Some('0') {
            match self.peek2() {
                Some('x' | 'X') => radix = 16,
                Some('o' | 'O') => radix = 8,
                Some('b' | 'B') => radix = 2,
                _ => {}
            }
        }
        if radix != 10 {
            self.bump();
            self.bump();
            let digits_start = self.pos;
            while let Some(c) = self.peek() {
                if c == '_' || c.is_digit(radix) {
                    self.bump();
                } else {
                    break;
                }
            }
            self.validate_seps(digits_start, self.pos, radix)?;
            let digits: String = self.src[digits_start..self.pos]
                .chars()
                .filter(|c| *c != '_')
                .collect();
            if self.peek() == Some('n') {
                self.bump();
                let n = crate::bigint::JsBigInt::parse_radix(&digits, radix)
                    .ok_or_else(|| self.err("invalid BigInt literal"))?;
                self.push(Tok::BigInt(n));
                return Ok(());
            }
            let n =
                integer_value(&digits, radix).ok_or_else(|| self.err("invalid numeric literal"))?;
            self.push(Tok::Num(n));
            return Ok(());
        }
        // Decimal: integer . fraction e exponent
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
            self.bump();
        }
        // Legacy octal (`010`) / non-octal-decimal (`08`): a leading-zero integer with no fraction,
        // exponent, or `n` suffix. Octal value in sloppy mode; the parser rejects it in strict.
        if self.src.as_bytes()[start] == b'0'
            && self.pos - start > 1
            && !matches!(self.peek(), Some('.' | 'e' | 'E' | 'n' | '_'))
        {
            // A leading-zero integer (legacy octal / non-octal decimal) admits no separators.
            if self.src[start..self.pos].contains('_') {
                return Err(self.err("numeric separator not allowed in legacy literal"));
            }
            let text = &self.src[start..self.pos];
            if text.chars().all(|c| ('0'..='7').contains(&c)) {
                let n =
                    integer_value(text, 8).ok_or_else(|| self.err("invalid numeric literal"))?;
                self.push(Tok::Num(n));
                self.mark_legacy_octal();
                return Ok(());
            } else if text.chars().all(|c| c.is_ascii_digit()) {
                let n: f64 = text.parse().unwrap_or(0.0);
                self.push(Tok::Num(n));
                self.mark_legacy_octal();
                return Ok(());
            }
        }
        // A BigInt literal is an integer immediately followed by `n` (no fraction/exponent).
        if self.peek() == Some('n') {
            // A leading-zero integer (legacy octal / non-octal decimal) admits no BigInt suffix.
            if self.src.as_bytes()[start] == b'0' && self.pos - start > 1 {
                return Err(self.err("invalid BigInt literal (leading zero)"));
            }
            self.validate_seps(start, self.pos, 10)?;
            let text: String = self.src[start..self.pos]
                .chars()
                .filter(|c| *c != '_')
                .collect();
            self.bump(); // n
            let n = crate::bigint::JsBigInt::parse_radix(&text, 10)
                .ok_or_else(|| self.err("invalid BigInt literal"))?;
            self.push(Tok::BigInt(n));
            return Ok(());
        }
        if self.peek() == Some('.') {
            self.bump();
            while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
                self.bump();
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
                self.bump();
            }
        }
        // A plain decimal is already a valid input slice for Rust's parser.
        let raw = &self.src[start..self.pos];
        let cleaned;
        let text = if raw.contains('_') {
            self.validate_seps(start, self.pos, 10)?;
            cleaned = raw.replace('_', "");
            cleaned.as_str()
        } else {
            raw
        };
        let n: f64 = text
            .parse()
            .map_err(|_| self.err("invalid numeric literal"))?;
        self.push(Tok::Num(n));
        Ok(())
    }

    fn read_regex(&mut self) -> Result<(), LexError> {
        self.bump(); // opening /
        let mut body = String::new();
        let mut in_class = false;
        loop {
            match self.bump() {
                None => return Err(self.err("unterminated regular expression")),
                Some(c) if is_line_terminator(c) => {
                    return Err(self.err("unterminated regular expression"))
                }
                Some('\\') => {
                    body.push('\\');
                    // A backslash sequence can't contain a line terminator either.
                    match self.bump() {
                        Some(c) if is_line_terminator(c) => {
                            return Err(self.err("unterminated regular expression"))
                        }
                        Some(c) => body.push(c),
                        None => return Err(self.err("unterminated regular expression")),
                    }
                }
                Some('[') => {
                    in_class = true;
                    body.push('[');
                }
                Some(']') => {
                    in_class = false;
                    body.push(']');
                }
                Some('/') if !in_class => break,
                Some(c) => body.push(c),
            }
        }
        let mut flags = String::new();
        while let Some(c) = self.peek() {
            if is_ident_part(c) {
                flags.push(c);
                self.bump();
            } else {
                break;
            }
        }
        self.push(Tok::Regex(Box::new(crate::token::RegexToken {
            body,
            flags,
        })));
        Ok(())
    }

    fn read_punct(&mut self) -> Result<(), LexError> {
        // `?.` followed by a digit is `?` then `.` (a conditional like `x ? .5 : .3`), not optional
        // chaining.
        if self.peek() == Some('?')
            && self.peek2() == Some('.')
            && self.peek_at(2).is_some_and(|c| c.is_ascii_digit())
        {
            self.bump();
            self.push_punct("?");
            return Ok(());
        }
        if let Some(p) = punctuator(&self.src.as_bytes()[self.pos..]) {
            self.pos += p.len();
            self.push_punct(p);
            return Ok(());
        }
        Err(self.err(format!(
            "unexpected character {:?}",
            self.peek().unwrap_or('\0')
        )))
    }
}

/// Whether a `/` following `last` (the previous significant char) starts a regex rather than being
/// a division operator. A value-terminator (identifier char, `)`, `]`, `}`) means division.
fn regex_allowed_after(last: Option<char>) -> bool {
    match last {
        None => true,
        Some(c) => !(c.is_alphanumeric() || matches!(c, '_' | '$' | ')' | ']' | '}')),
    }
}

/// The Number closest to an integer literal's digits, for radix 2, 8 or 16. `None` when there are no
/// digits or one is invalid.
fn integer_value(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    Some(crate::eval::parse_power_of_two_radix(digits, radix))
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}
/// Whether code point `c` is in the Unicode property `name` (an ASCII-free path; the bundled UCD
/// tables give the exact ID_Start/ID_Continue sets).
fn prop_has(name: &str, c: char) -> bool {
    let u = c as u32;
    crate::unicode_props::lookup(name, None)
        .map(|r| {
            r.binary_search_by(|&(lo, hi)| {
                if u < lo {
                    std::cmp::Ordering::Greater
                } else if u > hi {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
        })
        .unwrap_or(false)
}
/// An unescaped identifier reference in module code, optionally followed by
/// dot-separated property names. Only the first segment excludes reserved words.
pub fn is_qualified_name(name: &str) -> bool {
    name.split('.').enumerate().all(|(index, part)| {
        let mut chars = part.chars();
        chars.next().is_some_and(is_ident_start)
            && chars.all(is_ident_part)
            && (index != 0
                || (keyword(part).is_none()
                    && !crate::parser::is_strict_reserved_word(part)
                    && part != "await"))
    })
}

fn is_ident_start(c: char) -> bool {
    // IdentifierStart = ID_Start ∪ {$, _} (plus `\u` escapes, handled by the caller).
    if c.is_ascii() {
        return c == '_' || c == '$' || c.is_ascii_alphabetic();
    }
    prop_has("ID_Start", c)
}
fn is_ident_part(c: char) -> bool {
    // IdentifierPart = ID_Continue ∪ {$, _, ZWNJ, ZWJ}.
    if c.is_ascii() {
        return c == '_' || c == '$' || c.is_ascii_alphanumeric();
    }
    c == '\u{200C}' || c == '\u{200D}' || prop_has("ID_Continue", c)
}

#[cfg(test)]
mod byte_offset_tests {
    #[test]
    fn slash_context_survives_mixed_token_emission() {
        use super::Tok;
        let source = r"function f(){} /abc/; if (x) /def/; obj.if(x) / 2; x++ / 3; class C {} /ghi/; \u0069f (y) /jkl/;";
        let tokens = super::tokenize(source).unwrap_or_else(|e| panic!("{}", e.message));
        let slashes: Vec<_> = tokens
            .iter()
            .filter(|t| matches!(t.kind, Tok::Regex(_) | Tok::Punct("/")))
            .map(|t| &source[t.start as usize..t.end as usize])
            .collect();
        assert_eq!(slashes, ["/abc/", "/def/", "/", "/", "/ghi/", "/jkl/"]);
        assert!(tokens
            .iter()
            .any(|t| t.escaped && matches!(t.kind, Tok::Keyword("if"))));
    }

    #[test]
    fn division_after_keyword_property_name() {
        use super::Tok;
        let source = r#"
            obj.if / 2;
            obj?.if / 2;
            obj.return / 2;
            obj.class / 2;
            obj.await / 2;
            obj?.yield / 2;
            if (true) /abc/.test("abc");
            return /def/;
        "#;
        let tokens = super::tokenize(source).unwrap_or_else(|e| panic!("{}", e.message));
        let slashes: Vec<_> = tokens
            .iter()
            .filter(|t| matches!(t.kind, Tok::Regex(_) | Tok::Punct("/")))
            .map(|t| &source[t.start as usize..t.end as usize])
            .collect();
        assert_eq!(slashes, ["/", "/", "/", "/", "/", "/", "/abc/", "/def/"]);

        crate::parser::parse_script(
            r#"const obj = { if: 8, return: 8, class: 8, await: 8, yield: 8 };
               obj.if / 2;
               obj?.if / 2;
               obj.return / 2;
               obj.class / 2;
               obj.await / 2;
               obj?.yield / 2;
               if (true) /abc/.test("abc");"#,
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
    }

    #[test]
    fn speculative_surrogate_lookahead_restores_line() {
        for padding in [0, 70000] {
            let prefix = format!("tag`{}\\uD800\\u{{\n}}`;\n", "a".repeat(padding));
            let lex_source = format!("{prefix}~\0");
            let error = super::tokenize(&lex_source).expect_err("invalid character accepted");
            assert_eq!(error.line, 3);
            let parse_source = format!("{prefix}const =;");
            let error = crate::parser::parse_script(&parse_source, false)
                .expect_err("invalid declaration accepted");
            assert_eq!(error.line, 3);
        }
    }

    #[test]
    fn trivia_preserves_token_boundaries_and_line_terminators() {
        for (trivia, newline) in [
            (" \t\u{000b}\u{000c} ", false),
            ("\r\n \t\n", true),
            ("\u{00a0}\u{feff}", false),
            ("/**/", false),
            ("/* € 💡 \" // * ** α */", false),
            ("/* \r\n €\u{2028}💡\u{2029} */", true),
            ("// € 💡 * / \"\n", true),
            ("// € 💡\r", true),
            ("// € 💡\u{2028}", true),
            ("// € 💡\u{2029}", true),
        ] {
            let source = format!("α{trivia}β");
            let tokens = super::tokenize(&source).unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(tokens.len(), 3, "{trivia:?}");
            assert_eq!(
                &source[tokens[0].start as usize..tokens[0].end as usize],
                "α"
            );
            assert_eq!(
                &source[tokens[1].start as usize..tokens[1].end as usize],
                "β"
            );
            assert_eq!(tokens[1].nl_before, newline, "{trivia:?}");
            assert_eq!(tokens[2].start as usize, source.len());
        }
        for source in ["/*", "/* € 💡", "/*\n α *", "/*\u{2028}"] {
            let error = match super::tokenize(source) {
                Ok(_) => panic!("unterminated comment accepted"),
                Err(error) => error,
            };
            assert!(error.at_eof);
            assert_eq!(error.message, "unterminated block comment");
        }
    }

    #[test]
    fn unicode_tokens_keep_utf8_boundaries() {
        let source = "λ + '💡' + /é/u; `α${β}💡`";
        let tokens = super::tokenize(source).unwrap_or_else(|e| panic!("{}", e.message));
        let slices: Vec<_> = tokens
            .iter()
            .map(|t| &source[t.start as usize..t.end as usize])
            .collect();
        assert_eq!(
            slices,
            ["λ", "+", "'💡'", "+", "/é/u", ";", "`α${β}💡`", ""]
        );
    }
}

#[test]
fn short_decimal_paths_preserve_suffixes_and_octal_flags() {
    let tokens = tokenize("0 999999999 1234567890 1.5 .5 1e2 2E-1 0o12 0b10 0XFF 1_234 010 2n")
        .ok()
        .unwrap();
    for (token, expected) in tokens.iter().zip([
        0.,
        999999999.,
        1234567890.,
        1.5,
        0.5,
        100.,
        0.2,
        10.,
        2.,
        255.,
        1234.,
        8.,
    ]) {
        assert!(matches!(token.kind, Tok::Num(x) if x == expected));
    }
    assert!(tokens[11].legacy_octal);
    assert!(matches!(tokens[12].kind, Tok::BigInt(_)));
    for invalid in ["4abc", "4π", "4_", "2e", "0x"] {
        assert!(tokenize(invalid).is_err(), "{invalid}");
    }
}
