//! Location-preserving erasure of the strip-only TypeScript subset.
//! All passes read the original source. Record edits separately so overlapping
//! erasures cannot shift later offsets or turn literal contents into syntax.

#[derive(Debug, PartialEq, Eq)]
pub enum StripError {
    Syntax(String),
    Unsupported(String),
}

impl StripError {
    pub fn message(&self) -> &str {
        match self {
            Self::Syntax(s) | Self::Unsupported(s) => s,
        }
    }
}

impl std::fmt::Display for StripError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyntaxError: {}", self.message())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mask {
    Code,
    Protected,
    Trivia,
}

// Index candidate tokens once, then visit only the relevant positions in
// each pass. Module clauses can still protect candidates in later passes.
#[derive(Default)]
struct Candidates {
    declarations: Vec<usize>,
    variables: Vec<usize>,
    functions: Vec<usize>,
    assertions: Vec<usize>,
}

struct Source<'a> {
    text: &'a str,
    mask: Vec<Mask>,
    output: Vec<u8>,
}

fn id_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || matches!(c, b'_' | b'$')
}
fn id_part(c: u8) -> bool {
    id_start(c) || c.is_ascii_digit()
}

/// Replace each erased UTF-16 code unit with a space, retaining line breaks.
pub fn strip_typescript(text: &str) -> Result<String, StripError> {
    strip_typescript_with_width(text, char::len_utf16)
}

/// For hosts with an internal encoding of isolated UTF-16 surrogate units.
pub fn strip_typescript_with_width(
    text: &str,
    width: impl Fn(char) -> usize,
) -> Result<String, StripError> {
    let mut s = Source {
        text,
        mask: vec![Mask::Code; text.len()],
        output: text.as_bytes().to_vec(),
    };
    let tokens = s.lex();
    s.declarations(tokens.declarations)?;
    s.variables(tokens.variables)?;
    s.functions(tokens.functions)?;
    s.assertions(tokens.assertions)?;
    if text.is_ascii() {
        return Ok(String::from_utf8(s.output).expect("ASCII source"));
    }
    // Each erased byte was blanked in place. Collapse multibyte characters
    // to their UTF-16 widths without changing any surviving source text.
    let mut result = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        if s.output[i] == b' ' && !c.is_ascii() && !matches!(c, '\u{2028}' | '\u{2029}') {
            result.extend(std::iter::repeat_n(' ', width(c)));
        } else {
            result.push(if c.is_ascii() { s.output[i] as char } else { c });
        }
    }
    Ok(result)
}

impl<'a> Source<'a> {
    fn at(&self, i: usize) -> u8 {
        self.text.as_bytes().get(i).copied().unwrap_or(0)
    }

    fn lex(&mut self) -> Candidates {
        let mut tokens = Candidates::default();
        let mut i = 0;
        while i < self.text.len() {
            let start = i;
            let mask = match self.at(i) {
                quote @ (b'\'' | b'"' | b'`') => {
                    i += 1;
                    while i < self.text.len() {
                        let c = self.at(i);
                        i += 1;
                        if c == quote {
                            break;
                        }
                        if c == b'\\' && i < self.text.len() {
                            i += 1;
                        }
                    }
                    Mask::Protected
                }
                b'/' if self.at(i + 1) == b'/' => {
                    i += 2;
                    while i < self.text.len() && !matches!(self.at(i), b'\r' | b'\n') {
                        i += 1;
                    }
                    Mask::Trivia
                }
                b'/' if self.at(i + 1) == b'*' => {
                    i += 2;
                    while i < self.text.len() && !(self.at(i) == b'*' && self.at(i + 1) == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(self.text.len());
                    Mask::Trivia
                }
                b'/' if matches!(
                    self.previous(i),
                    "" | "="
                        | "("
                        | "["
                        | "{"
                        | ","
                        | ":"
                        | "!"
                        | "?"
                        | ";"
                        | "return"
                        | "throw"
                        | "case"
                ) =>
                {
                    // A regexp can contain unmatched delimiters and TS keywords.
                    // Only protect it if a closing slash exists on this line.
                    let mut j = i + 1;
                    let mut class = false;
                    while j < self.text.len() {
                        match self.at(j) {
                            b'\r' | b'\n' => break,
                            b'\\' => j += 1,
                            b'[' => class = true,
                            b']' => class = false,
                            b'/' if !class => {
                                i = j + 1;
                                break;
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    if i == start {
                        i += 1;
                        continue;
                    }
                    Mask::Protected
                }
                c if id_part(c) => {
                    i += 1;
                    while id_part(self.at(i)) {
                        i += 1;
                    }
                    match &self.text[start..i] {
                        "export" | "import" | "interface" | "namespace" | "enum" | "type" => {
                            tokens.declarations.push(start)
                        }
                        "let" | "const" | "var" => tokens.variables.push(start),
                        "as" | "satisfies" => tokens.assertions.push(start),
                        _ => {}
                    }
                    continue;
                }
                b'(' => {
                    tokens.functions.push(i);
                    i += 1;
                    continue;
                }
                c if !c.is_ascii() => {
                    let ch = self.text[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                    if !ch.is_whitespace() && ch != '\u{feff}' {
                        continue;
                    }
                    Mask::Trivia
                }
                _ => {
                    i += 1;
                    continue;
                }
            };
            self.mask[start..i].fill(mask);
        }
        tokens
    }

    fn blank(&mut self, start: usize, end: usize) {
        for byte in &mut self.output[start..end] {
            if !matches!(*byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
    }

    fn trivia(&self, i: usize) -> bool {
        self.mask.get(i) == Some(&Mask::Trivia)
            || self.at(i).is_ascii_whitespace()
            || self.at(i) == 11
    }

    fn next(&self, mut i: usize) -> usize {
        while self.trivia(i) {
            i += 1;
        }
        i
    }

    fn previous(&self, mut i: usize) -> &'a str {
        while i > 0 && self.trivia(i - 1) {
            i -= 1;
        }
        if i == 0 {
            return "";
        }
        let end = i;
        if id_part(self.at(i - 1)) {
            while i > 0 && id_part(self.at(i - 1)) {
                i -= 1;
            }
        } else {
            i -= self.text[..end].chars().next_back().unwrap().len_utf8();
        }
        &self.text[i..end]
    }

    fn word(&self, i: usize) -> &'a str {
        if !id_start(self.at(i)) || self.mask[i] != Mask::Code || (i > 0 && id_part(self.at(i - 1)))
        {
            return "";
        }
        let mut end = i + 1;
        while id_part(self.at(end)) {
            end += 1;
        }
        &self.text[i..end]
    }

    fn type_end(&self, start: usize, stops: &[u8]) -> usize {
        let mut depth = [0usize; 4];
        for i in start..self.text.len() {
            if self.mask[i] != Mask::Code {
                continue;
            }
            let c = self.at(i);
            if c == b'>' && i > 0 && self.at(i - 1) == b'=' {
                continue;
            }
            if depth == [0; 4] && stops.contains(&c) {
                return i;
            }
            match c {
                b'<' => depth[0] += 1,
                b'[' => depth[1] += 1,
                b'(' => depth[2] += 1,
                b'{' => depth[3] += 1,
                b'>' => depth[0] = depth[0].saturating_sub(1),
                b']' => depth[1] = depth[1].saturating_sub(1),
                b')' => depth[2] = depth[2].saturating_sub(1),
                b'}' => depth[3] = depth[3].saturating_sub(1),
                _ => {}
            }
        }
        self.text.len()
    }

    fn matching(&self, start: usize) -> Result<usize, StripError> {
        let open = self.at(start);
        let close = match open {
            b'(' => b')',
            b'[' => b']',
            b'{' => b'}',
            _ => unreachable!(),
        };
        let mut depth = 1;
        for i in start + 1..self.text.len() {
            if self.mask[i] != Mask::Code {
                continue;
            }
            if self.at(i) == open {
                depth += 1;
            }
            if self.at(i) == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
        }
        Err(StripError::Syntax(format!(
            "Unterminated '{}' in TypeScript source",
            open as char
        )))
    }

    // Protect value aliases from the assertion pass, including a default
    // binding literally named 'type'. Erase explicit type specifiers only.
    fn module_clause(&mut self, import: bool, end: usize) -> Result<(), StripError> {
        let mut i = self.next(end);
        if import {
            let binding = self.word(i);
            if !binding.is_empty() {
                let after = self.next(i + binding.len());
                if self.at(after) == b','
                    || (self.word(after) == "from"
                        && matches!(self.at(self.next(after + 4)), b'"' | b'\''))
                {
                    self.mask[i..i + binding.len()].fill(Mask::Protected);
                }
                if self.at(after) != b',' {
                    return Ok(());
                }
                i = self.next(after + 1);
            }
        }
        if self.at(i) == b'*' {
            let alias = self.next(i + 1);
            if self.word(alias) == "as" {
                self.mask[i..alias + 2].fill(Mask::Protected);
            }
        } else if self.at(i) == b'{' {
            let close = self.matching(i)?;
            let mut start = self.next(i + 1);
            while start < close {
                let mut end = start;
                while end < close && (self.mask[end] != Mask::Code || self.at(end) != b',') {
                    end += 1;
                }
                if self.word(start) == "type"
                    && !matches!(self.word(self.next(start + 4)), "" | "as")
                {
                    self.blank(start, (end + 1).min(close));
                }
                start = self.next(end + 1);
            }
            self.mask[i..=close].fill(Mask::Protected);
        }
        Ok(())
    }

    fn declarations(&mut self, positions: Vec<usize>) -> Result<(), StripError> {
        let mut i = 0;
        for start in positions {
            if start < i || self.mask[start] != Mask::Code {
                continue;
            }
            let token = self.word(start);
            i = start + token.len();
            if matches!(token, "import" | "export") {
                self.module_clause(token == "import", i)?;
            }
            let at = if token == "export" {
                self.next(i)
            } else {
                start
            };
            let kind = if at == start { token } else { self.word(at) };
            let cursor = at + kind.len();
            match kind {
                "enum" | "namespace" => {
                    return Err(StripError::Unsupported(format!(
                        "TypeScript {kind} declarations require transformation"
                    )))
                }
                "interface" => {
                    let open = (cursor..self.text.len())
                        .find(|&j| self.at(j) == b'{' && self.mask[j] == Mask::Code)
                        .ok_or_else(|| {
                            StripError::Syntax("Invalid TypeScript interface declaration".into())
                        })?;
                    i = self.matching(open)? + 1;
                    self.blank(start, i);
                }
                "type" | "import" => {
                    let name = self.next(cursor);
                    let word = self.word(name);
                    if kind == "import" {
                        if word != "type" {
                            continue;
                        }
                    } else if token != "export"
                        && (word.is_empty()
                            || !matches!(self.at(self.next(name + word.len())), b'=' | b'<'))
                    {
                        continue;
                    }
                    i = self.type_end(cursor, b";\n");
                    if self.at(i) == b';' {
                        i += 1;
                    }
                    self.blank(start, i);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn annotation(&mut self, colon: usize, stops: &[u8]) -> Result<usize, StripError> {
        let mut start = colon + 1;
        while self.trivia(start) && !stops.contains(&self.at(start)) {
            start += 1;
        }
        // A single identifier accounts for most annotations. Skip its
        // contents before tracking delimiters in more complex types.
        let end = self.type_end(start + self.word(start).len(), stops);
        if start >= end {
            return Err(StripError::Syntax(
                "Empty TypeScript type annotation".into(),
            ));
        }
        self.blank(colon - usize::from(self.at(colon - 1) == b'?'), end);
        Ok(end)
    }

    fn variables(&mut self, positions: Vec<usize>) -> Result<(), StripError> {
        for start in positions {
            if self.mask[start] != Mask::Code {
                continue;
            }
            let i = start + self.word(start).len();
            let name = self.next(i);
            let word = self.word(name);
            if word.is_empty() {
                continue;
            }
            let mut colon = self.next(name + word.len());
            if self.at(colon) == b'?' {
                colon = self.next(colon + 1);
            }
            if self.at(colon) == b':' {
                self.annotation(colon, b"=,;\n")?;
            }
        }
        Ok(())
    }

    fn parameters(&mut self, open: usize, close: usize) -> Result<(), StripError> {
        let mut depth = 0;
        let mut binding = true;
        let mut i = open + 1;
        while i < close {
            if self.mask[i] == Mask::Code {
                match self.at(i) {
                    b'(' | b'[' | b'{' | b'<' => depth += 1,
                    b')' | b']' | b'}' | b'>' if depth > 0 => depth -= 1,
                    _ if depth > 0 => {}
                    b',' => binding = true,
                    b'=' => binding = false,
                    b'?' if self.at(self.next(i + 1)) != b':' => binding = false,
                    b':' if binding => {
                        i = self.annotation(i, b"=,)")?;
                        continue;
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        Ok(())
    }

    fn starts_parameters(&self, open: usize) -> Result<bool, StripError> {
        let i = self.next(open + 1);
        if self.at(i) == b')' || self.text.as_bytes()[i..].starts_with(b"...") {
            return Ok(true);
        }
        let end = if matches!(self.at(i), b'{' | b'[') {
            self.matching(i)? + 1
        } else if !self.word(i).is_empty() {
            i + self.word(i).len()
        } else {
            return Ok(false);
        };
        Ok(b":?,)=".contains(&self.at(self.next(end))))
    }

    fn number_end(&self, start: usize) -> Option<usize> {
        let mut i = start + usize::from(self.at(start) == b'-');
        let radix = match (self.at(i), self.at(i + 1)) {
            (b'0', b'x' | b'X') => 16,
            (b'0', b'b' | b'B') => 2,
            (b'0', b'o' | b'O') => 8,
            _ => 10,
        };
        if radix != 10 {
            i += 2;
        }
        let digits = |mut j| {
            while (self.at(j) as char).is_digit(radix) || self.at(j) == b'_' {
                j += 1;
            }
            j
        };
        let mut end = digits(i);
        if radix == 10 && self.at(end) == b'.' {
            let fraction = digits(end + 1);
            if end == i && fraction == end + 1 {
                return None;
            }
            end = fraction;
        }
        if end == i {
            return None;
        }
        if radix == 10 && matches!(self.at(end), b'e' | b'E') {
            let exp = end + 1 + usize::from(matches!(self.at(end + 1), b'+' | b'-'));
            if digits(exp) > exp {
                end = digits(exp);
            }
        }
        Some(end + usize::from(self.at(end) == b'n'))
    }

    fn arrow(&self, i: usize) -> bool {
        self.at(i) == b'=' && self.at(i + 1) == b'>'
    }

    // Assertions lack a delimiter. Stop at the first runtime operator, and
    // distinguish a function type's arrow from the start of an arrow body.
    fn expression_end(&self, start: usize) -> Result<usize, StripError> {
        let mut i = self.next(start);
        let mut conditional = 0;
        loop {
            let word = self.word(i);
            if !word.is_empty() {
                i += word.len();
                if matches!(word, "typeof" | "keyof" | "readonly" | "unique" | "asserts") {
                    i = self.next(i);
                    continue;
                }
            } else if matches!(self.at(i), b'(' | b'{' | b'[') {
                let open = i;
                i = self.matching(i)? + 1;
                let arrow = self.next(i);
                if self.at(open) == b'(' && self.arrow(arrow) && self.starts_parameters(open)? {
                    i = self.next(arrow + 2);
                    continue;
                }
            } else if self.mask.get(i) == Some(&Mask::Protected) {
                while self.mask.get(i) == Some(&Mask::Protected) {
                    i += 1;
                }
            } else if let Some(end) = self.number_end(i) {
                i = end;
            } else {
                return Ok(start);
            }
            loop {
                let at = self.next(i);
                match self.at(at) {
                    b'.' if id_start(self.at(at + 1)) => i = at + 1 + self.word(at + 1).len(),
                    b'[' => i = self.matching(at)? + 1,
                    b'<' if !intrinsic(word) && !matches!(self.at(at + 1), b'=' | b'<') => {
                        let close = self.type_end(at + 1, b">;");
                        if self.at(close) != b'>' {
                            return Ok(i);
                        }
                        i = close + 1;
                    }
                    b'i' if self.word(at) == "is" => {
                        i = self.next(at + 2);
                        break;
                    }
                    b'e' if self.word(at) == "extends" => {
                        conditional += 1;
                        i = self.next(at + 7);
                        break;
                    }
                    c @ (b'?' | b':') if conditional > 0 => {
                        if c == b':' {
                            conditional -= 1;
                        }
                        i = self.next(at + 1);
                        break;
                    }
                    c @ (b'|' | b'&') if self.at(at + 1) != c => {
                        i = self.next(at + 1);
                        break;
                    }
                    _ => return Ok(i),
                }
            }
        }
    }

    fn can_start_arrow(&self, open: usize, arrow: usize) -> bool {
        match self.previous(open) {
            "?" => self.at(self.type_end(arrow + 2, b"?:;,)}]")) == b':',
            ")" | "]" => false,
            "" | "async" | "return" | "yield" | "default" | "await" => true,
            before => !id_part(before.as_bytes()[0]),
        }
    }

    fn functions(&mut self, positions: Vec<usize>) -> Result<(), StripError> {
        let mut i = 0;
        for open in positions {
            if open < i || self.mask[open] != Mask::Code {
                continue;
            }
            let close = self.matching(open)?;
            let after = self.next(close + 1);
            if self.at(after) == b':' {
                let end = self.expression_end(after + 1)?;
                if end == after + 1 {
                    continue;
                }
                let body = self.next(end);
                if self.at(body) != b'{' && !(self.arrow(body) && self.can_start_arrow(open, body))
                {
                    continue;
                }
                self.blank(after, end);
            } else if self.at(after) != b'{' && !self.arrow(after) {
                continue;
            }
            self.parameters(open, close)?;
            i = close + 1;
        }
        Ok(())
    }

    fn assertions(&mut self, positions: Vec<usize>) -> Result<(), StripError> {
        let mut i = 0;
        for start in positions {
            if start < i || self.mask[start] != Mask::Code {
                continue;
            }
            let token = self.word(start);
            i = start + token.len();
            if !matches!(
                self.previous(start),
                "" | "." | "(" | "," | "{" | "=" | "function" | "return"
            ) {
                let end = self.expression_end(i)?;
                if end != i {
                    self.blank(start, end);
                    i = end;
                }
            }
        }
        Ok(())
    }
}

fn intrinsic(word: &str) -> bool {
    matches!(
        word,
        "" | "any"
            | "bigint"
            | "boolean"
            | "const"
            | "false"
            | "never"
            | "null"
            | "number"
            | "object"
            | "string"
            | "symbol"
            | "this"
            | "true"
            | "undefined"
            | "unknown"
            | "void"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_utf16_columns_and_line_breaks() {
        let source = "interface X {\r\n  s: '🍋'\r\n}\nconst x: 'é🍋' = '🍋';";
        let result = strip_typescript(source).unwrap();
        assert_eq!(
            result,
            "             \r\n         \r\n \nconst x        = '🍋';"
        );
        assert_eq!(source.encode_utf16().count(), result.encode_utf16().count());
    }

    #[test]
    fn protects_module_aliases_and_literals() {
        let source = r#"import type, { type T, x as value } from "m";
export { type as t, type U, value as v };
import * as ns from "n";
// namespace A { }
const text = `enum E { A }`;
const regex = /enum[(]x as T[\/]/;
const str = "x as number"; /* satisfies T */"#;
        let expected = source
            .replace("type T,", "       ")
            .replace("type U,", "       ");
        assert_eq!(strip_typescript(source).unwrap(), expected);
    }

    #[test]
    fn assertions_keep_runtime_operators() {
        for ty in [
            "Box<Map<K, V>>",
            "T extends U ? A : B",
            "readonly T[]",
            "A['b']",
            "0xffn",
            "-1.2e+3",
            "typeof ns.value",
            "(n: number) => string",
        ] {
            let source = format!("x as {ty} + 1");
            assert_eq!(
                strip_typescript(&source).unwrap(),
                format!("x{} + 1", " ".repeat(4 + ty.len()))
            );
        }
    }
}
