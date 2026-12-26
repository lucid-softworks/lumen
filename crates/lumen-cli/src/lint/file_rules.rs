//! Optional file, comment, regexp, and global-call rules.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::{File, Kind},
    scope::Index,
    Result,
};
use std::ops::Range;

fn unparen(f: &File<'_>, mut a: usize, mut b: usize) -> (usize, usize) {
    while a < b && f.at(a) == "(" && f.after(a) == b {
        a += 1;
        b -= 1
    }
    (a, b)
}
fn literal<'a>(f: &File<'a>, a: usize, b: usize) -> Option<&'a str> {
    let (a, b) = unparen(f, a, b);
    if b != a + 1 {
        return None;
    }
    let text = f.at(a);
    if text.len() >= 2
        && (f.t[a].kind == Kind::String || text.starts_with('`') && text.ends_with('`'))
    {
        Some(&text[1..text.len() - 1])
    } else {
        None
    }
}

fn regex_flags(f: &File<'_>, ix: &Index<'_>, a: usize, b: usize, depth: usize) -> Option<String> {
    if depth > 8 {
        return None;
    }
    if a >= b {
        return Some(String::new());
    }
    let (a, b) = unparen(f, a, b);
    if let Some(raw) = literal(f, a, b) {
        let decoded = super::node::property_display(raw);
        let mut flags = String::new();
        let mut chars = decoded.chars();
        while let Some(c) = chars.next() {
            if c == '\\' && chars.clone().next() == Some('u') {
                chars.nth(4);
                flags.push('\u{fffd}');
            } else {
                flags.push(c)
            }
        }
        return Some(flags);
    }
    if f.at(a).starts_with('\x60') && f.at(a).ends_with('$') && f.at(a + 1) == "{" {
        let mut flags = f
            .at(a)
            .trim_start_matches('\x60')
            .trim_end_matches('$')
            .to_owned();
        let mut j = a + 1;
        while j < b && f.at(j) == "{" {
            flags.push_str(&regex_flags(f, ix, j + 1, f.t[j].pair, depth + 1)?);
            j = f.after(j);
            flags.push_str(f.at(j).trim_end_matches(['$', '\x60']));
            j += 1;
        }
        if j == b {
            return Some(flags);
        }
    }
    let op = f.until(a, b, &[",", "=", "as", "satisfies"]);
    if op < b {
        return if matches!(f.at(op), "," | "=") {
            regex_flags(f, ix, op + 1, b, depth + 1)
        } else {
            regex_flags(f, ix, a, op, depth + 1)
        };
    }
    if b == a + 4 && f.at(a + 1) == "[" && f.at(a + 3) == "]" {
        let n = f.at(a + 2).parse::<usize>().ok()?;
        return regex_flags(f, ix, a, a + 1, depth + 1).map(|s| {
            s.encode_utf16()
                .nth(n)
                .and_then(|u| char::from_u32(u.into()))
                .map_or_else(String::new, |c| c.to_string())
        });
    }
    let add = f.until(a, b, &["+"]);
    if add < b {
        return Some(
            regex_flags(f, ix, a, add, depth + 1)? + &regex_flags(f, ix, add + 1, b, depth + 1)?,
        );
    }
    if a + 1 == b {
        if matches!(f.at(a), "null" | "true" | "false" | "undefined") || f.t[a].kind == Kind::Number
        {
            return Some(String::new());
        }
        let def = ix.definition(a, f.at(a))?;
        if f.prev(def) == "const" && f.at(def + 1) == "=" {
            return regex_flags(
                f,
                ix,
                def + 2,
                f.until(def + 2, f.t.len(), &[";", ",", ")", "}"]),
                depth + 1,
            );
        }
    }
    None
}
fn comment_term(text: &str, term: &str, anywhere: bool, deco: &str) -> bool {
    if term.is_empty() {
        return false;
    }
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let whole_end = |tail: &str| !term.ends_with(word) || !tail.starts_with(word);
    if !anywhere {
        let mut rest = text;
        loop {
            if rest.strip_prefix(term).is_some_and(whole_end) {
                return true;
            }
            let Some(c) = rest.chars().next() else {
                return false;
            };
            if !c.is_whitespace() && !deco.contains(c) {
                return false;
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    text.match_indices(term).any(|(i, _)| {
        (!term.starts_with(word) || !text[..i].ends_with(word))
            && whole_end(&text[i + term.len()..])
    })
}
fn string_expression(f: &File<'_>, ix: &Index<'_>, a: usize, b: usize, depth: usize) -> bool {
    if depth >= 12 || a >= b {
        return false;
    }
    let (mut a, b) = unparen(f, a, b);
    let mut j = a;
    while j < b {
        if f.at(j) == "," {
            a = j + 1
        }
        j = f.after(j);
    }
    if a >= b {
        return false;
    }
    let b = if f.ts {
        f.until(a, b, &["as", "satisfies"])
    } else {
        b
    };
    let s = f.at(a);
    if f.at(a + 1) == "("
        && matches!(s, "String" | "Date")
        && ix.global(a, s)
        && f.after(a + 1) == b
    {
        return true;
    }
    if s == "typeof" {
        return true;
    }
    if a + 1 == b && f.name(a) {
        if let Some(def) = ix.definition(a, s) {
            if f.at(def + 1) == "=" && matches!(f.prev(def), "var" | "let" | "const" | ",") {
                let end = f.until(def + 2, f.t.len(), &[";", ",", "}", ")"]);
                return string_expression(f, ix, def + 2, end, depth + 1);
            }
        }
    }
    let mut j = a;
    let mut text = false;
    while j < b {
        if f.t[j].kind == Kind::String || f.at(j).starts_with('`') {
            if matches!(f.at(j + 1), "." | "[" | "?.") {
                return false;
            }
            text = true;
            if f.at(j).ends_with('$') && f.at(j).starts_with('`') {
                return true;
            }
        } else if f.at(j) == "(" && string_expression(f, ix, j + 1, f.t[j].pair, depth + 1) {
            text = true
        }
        j = f.chain_end(j);
        if j < b && f.at(j) != "+" {
            return false;
        }
        j += 1;
    }
    text
}

impl Checks<'_, '_> {
    pub(super) fn file_rules(&mut self, ix: &Index<'_>) -> Result<()> {
        let f = self.f;
        let o = &self.opts.native;
        let bom = f.src.starts_with('\u{feff}');
        if self.level(Bom) > 0 && o.bom != bom {
            if bom {
                self.emit(Bom, 0..0, RULES[Bom as usize].3, Some((0..3, "")))
            } else {
                self.emit(
                    Bom,
                    0..0,
                    "Expected Unicode BOM (Byte Order Mark)",
                    Some((0..0, "\u{feff}")),
                )
            }
        }
        if self.level(MaxLines) > 0 {
            self.line_count()
        }
        if self.level(WarningComment) > 0 || self.level(InlineComment) > 0 {
            self.comment_checks()?
        }
        let mut count = 0;
        for (i, t) in f.t.iter().enumerate() {
            let s = f.at(i);
            if t.kind == Kind::String
                && self.level(MultiStr) > 0
                && !(f.jsx
                    && f.prev(i) == "="
                    && f.t
                        .get(i.wrapping_sub(2))
                        .is_some_and(|tok| tok.kind == Kind::Tag))
            {
                if let Some(pos) = s.find(['\r', '\n', '\u{2028}', '\u{2029}']) {
                    self.warn(MultiStr, t.start + pos.saturating_sub(1)..t.start + pos)
                }
            }
            if t.kind == Kind::Regex {
                let end = s.rfind('/').unwrap();
                if s.starts_with("/=") {
                    self.emit(
                        DivRegex,
                        t.range(),
                        RULES[DivRegex as usize].3,
                        self.opts
                            .suggest
                            .then_some((t.start + 1..t.start + 2, "[=]")),
                    )
                }
                self.regex_options(t.range(), t.start + 1..t.start + end, &s[end + 1..], false);
            }
            if t.kind != Kind::Name || f.property(i) {
                continue;
            }
            if s == "class"
                && !matches!(f.at(i + 1), ":" | "(" | ";" | "," | "=")
                && (!o.skip_expr
                    || matches!(
                        f.prev(i),
                        "" | ";" | "}" | "{" | "export" | "default" | "declare" | "abstract"
                    ))
            {
                count += 1
            }
            if !matches!(
                s,
                "Symbol"
                    | "parseInt"
                    | "Number"
                    | "global"
                    | "window"
                    | "globalThis"
                    | "self"
                    | "setTimeout"
                    | "setInterval"
                    | "execScript"
                    | "RegExp"
            ) && self.level(ExtendNative) == 0
            {
                continue;
            }
            if !ix.global(i, s) {
                continue;
            }
            if self.level(ExtendNative) > 0 {
                self.native_prototype(i, ix)
            }
            let mut root = i;
            let mut next = i + 1;
            if f.ts && f.prev(i) == "(" && matches!(f.at(next), "as" | "satisfies") {
                next = f.t[i - 1].pair
            }

            while root > 0
                && f.prev(root) == "("
                && f.at(next) == ")"
                && f.t[root - 1].pair == next
                && !(root >= 2
                    && f.name(root - 2)
                    && !matches!(
                        f.at(root - 2),
                        "yield" | "return" | "throw" | "await" | "void" | "typeof" | "new"
                    ))
            {
                root -= 1;
                next += 1
            }
            let mut method = s;
            if matches!(s, "global" | "window" | "globalThis" | "self" | "Number") {
                while let Some((member, end)) = f.member(next) {
                    next = end;
                    method = member;
                    if member != s {
                        break;
                    }
                }
            }
            while root > 0
                && f.prev(root) == "("
                && f.at(next) == ")"
                && f.t[root - 1].pair == next
                && !(root >= 2
                    && f.name(root - 2)
                    && !matches!(
                        f.at(root - 2),
                        "yield" | "return" | "throw" | "await" | "void" | "typeof" | "new"
                    ))
            {
                root -= 1;
                next += 1
            }
            if f.ts && f.prev(root) == "(" && matches!(f.at(next), "as" | "satisfies") {
                next = f.t[root - 1].pair + 1;
                root -= 1
            }
            if f.ts && f.at(next) == "<" && f.name(next + 1) && f.at(next + 2) == ">" {
                next += 3
            }
            if f.at(next) == "?." {
                next += 1
            }
            if f.at(next) != "(" {
                continue;
            }
            let close = f.t[next].pair;
            let a = next + 1;
            let b = f.until(a, close, &[","]);
            let call = f.span(root, close + 1);
            match method {
                "Symbol" if s == "Symbol" && a == close && f.prev(root) != "new" => {
                    self.warn(SymbolDescription, call)
                }
                "parseInt"
                    if matches!(s, "Number" | "parseInt")
                        && self.level(NumericLiterals) > 0
                        && b < close
                        && f.prev(root) != "new" =>
                {
                    self.numeric_literal(call, a, b, close)
                }
                "RegExp" if s != "Number" => {
                    if f.at(a) == "..." || f.at(b + 1) == "..." {
                        continue;
                    }
                    let arg_end = f.until(b + 1, close, &[","]);
                    let Some(flags) = regex_flags(f, ix, b + 1, arg_end, 0) else {
                        continue;
                    };
                    let start = if f.prev(root) == "new" {
                        root - 1
                    } else {
                        root
                    };
                    if a < b
                        && self.level(NamedCapture) > 0
                        && !flags.contains('\u{fffd}')
                        && (f.until(a, b, &["+"]) < b
                            || f.at(a).starts_with('`') && f.at(a).ends_with('$'))
                    {
                        let mut parts = Vec::new();
                        let mut j = a;
                        while j < b {
                            let end = f.until(j, b, &["+"]);
                            if let Some(raw) = literal(f, j, end) {
                                parts.push(raw)
                            } else if f.at(j).starts_with('`') && f.at(j).ends_with('$') {
                                let mut part = j;
                                while part < end {
                                    parts.push(
                                        f.at(part)
                                            .trim_start_matches('`')
                                            .trim_end_matches(['$', '`']),
                                    );
                                    if part + 1 >= end {
                                        break;
                                    }
                                    if f.at(part + 1) != "{" {
                                        parts.clear();
                                        break;
                                    }
                                    let Some(sub) = literal(f, part + 2, f.t[part + 1].pair) else {
                                        parts.clear();
                                        break;
                                    };
                                    parts.push(sub);
                                    part = f.after(part + 1);
                                }
                            } else {
                                parts.clear();
                                break;
                            }
                            j = end + 1;
                        }
                        if !parts.is_empty() {
                            let source = parts.concat().replace("\\\\", "\\");
                            if lumen_host::TextPattern::new(&source).is_ok() {
                                let mut escaped = false;
                                let mut class = false;
                                for (k, c) in source.bytes().enumerate() {
                                    if escaped {
                                        escaped = false;
                                        continue;
                                    }
                                    match c {
                                        b'\\' => escaped = true,
                                        b'[' => class = true,
                                        b']' => class = false,
                                        b'(' if !class
                                            && source.as_bytes().get(k + 1) != Some(&b'?') =>
                                        {
                                            self.warn(NamedCapture, f.span(a, b))
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    let pattern = if literal(f, a, b).is_some() {
                        let (k, _) = unparen(f, a, b);
                        f.t[k].start + 1..f.t[k].end - 1
                    } else {
                        0..0
                    };
                    self.regex_options(f.span(start, close + 1), pattern, &flags, true)
                }
                "setTimeout" | "setInterval" | "execScript"
                    if s != "Number"
                        && self.level(ImpliedEval) > 0
                        && f.prev(root) != "new"
                        && o.globals.get(s).copied().unwrap_or_else(|| {
                            let env = |name: &str| o.env.get(name) == Some(&true);
                            match s {
                                "globalThis" => true,
                                "global" => env("node"),
                                "setInterval" | "setTimeout" => {
                                    env("browser") || env("node") || env("worker")
                                }
                                "self" => env("browser") || env("worker"),
                                "window" => env("browser"),
                                _ => false,
                            }
                        })
                        && string_expression(f, ix, a, b, 0) =>
                {
                    if method == "execScript" {
                        self.emit(
                            ImpliedEval,
                            call,
                            "Implied eval. Do not use execScript().",
                            None,
                        )
                    } else {
                        self.warn(ImpliedEval, call)
                    }
                }
                _ => {}
            }
        }
        if count > o.max_classes.unwrap_or(1) && self.level(MaxClasses) > 0 {
            let pos = f.t[0].start;
            self.emit(
                MaxClasses,
                pos..pos + f.src[pos..].chars().next().unwrap().len_utf8(),
                format!(
                    "File has too many classes ({count}). Maximum allowed is {}",
                    o.max_classes.unwrap_or(1)
                ),
                None,
            )
        }
        Ok(())
    }
    fn line_count(&mut self) {
        let f = self.f;
        let o = &self.opts.native;
        let mut count = 0;
        let mut comment = 0;
        let mut start = 0;
        for line in f.src.split_inclusive('\n') {
            let end = start + line.len();
            if !(o.skip_blank && line.trim().is_empty()) {
                let mut code = false;
                let mut has_comment = false;
                if o.skip_comments {
                    let mut pos = start;
                    while comment < f.comments.len() && f.comments[comment].start < end {
                        let r = &f.comments[comment];
                        has_comment = true;
                        if pos < r.start && !f.src[pos..r.start].trim().is_empty() {
                            code = true
                        }
                        pos = r.end.min(end);
                        if r.end > end {
                            break;
                        }
                        comment += 1;
                    }
                    code |= !f.src[pos..end].trim().is_empty();
                }
                if !has_comment || code {
                    count += 1
                }
            }
            start = end;
        }
        if f.src.is_empty() || o.skip_blank && f.src.trim().is_empty() {
            count = 1
        }
        if count > o.max_lines.unwrap_or(300) {
            let end = if f.src.ends_with("\r\n") {
                f.src.len() - 2
            } else {
                f.src.char_indices().next_back().map_or(0, |(i, _)| i)
            };
            self.emit(
                MaxLines,
                end..end,
                format!("File has too many lines ({count})."),
                None,
            )
        }
    }
    fn comment_checks(&mut self) -> Result<()> {
        let f = self.f;
        let o = &self.opts.native;
        let ignore = o
            .inline_ignore
            .as_deref()
            .map(lumen_host::TextPattern::new)
            .transpose()?;
        for r in &f.comments {
            let raw = &f.src[r.clone()];
            let block = raw.starts_with("/*");
            if !block && !raw.starts_with("//") {
                continue;
            }
            let body = if block {
                &raw[2..raw.len() - 2]
            } else {
                &raw[2..]
            };
            let text = body.trim();
            if self.level(WarningComment) > 0 && !text.contains("no-warning-comments") {
                let lower = text.to_lowercase();
                let matched = |term: &str| comment_term(&lower, term, o.anywhere, &o.decoration);
                let term = if let Some(terms) = &o.warn_terms {
                    terms.iter().map(String::as_str).find(|s| matched(s))
                } else {
                    ["todo", "fixme", "xxx"].into_iter().find(|s| matched(s))
                };
                if let Some(term) = term {
                    let mut message = String::new();
                    for word in text.split_whitespace() {
                        if message.len() + usize::from(!message.is_empty()) + word.len() > 40 {
                            message.push_str("...");
                            break;
                        }
                        if !message.is_empty() {
                            message.push(' ')
                        }
                        message.push_str(word)
                    }
                    self.emit(
                        WarningComment,
                        r.clone(),
                        format!("Unexpected '{term}' comment: {message}"),
                        None,
                    )
                }
            }
            if self.level(InlineComment) == 0
                || text.starts_with("eslint-")
                || text.starts_with("oxlint-")
                || block
                    && ["eslint ", "oxlint ", "eslint\t", "oxlint\t"]
                        .iter()
                        .any(|k| text.starts_with(k))
            {
                continue;
            }
            if let Some(re) = &ignore {
                if re.is_match(body)? {
                    continue;
                }
            }
            let left = f.src[..r.start].rsplit(['\r', '\n']).next().unwrap().trim();
            let right = f.src[r.end..].split(['\r', '\n']).next().unwrap().trim();
            if (!left.is_empty() || !right.is_empty())
                && !(f.jsx && matches!(left, "" | "{") && matches!(right, "" | "}") && {
                    let k = f.t.partition_point(|t| t.start < r.start);
                    f.prev(k) == "{"
                        && f.at(k) == "}"
                        && f.t
                            .get(k.wrapping_sub(2))
                            .is_some_and(|t| t.kind == Kind::Text)
                })
            {
                self.warn(InlineComment, r.clone())
            }
        }
        Ok(())
    }

    fn native_prototype(&mut self, i: usize, ix: &Index<'_>) {
        let f = self.f;
        let name = f.at(i);
        if !matches!(
            name,
            "Object"
                | "Function"
                | "Array"
                | "String"
                | "Boolean"
                | "RegExp"
                | "Number"
                | "Symbol"
                | "BigInt"
                | "Date"
                | "Promise"
                | "Map"
                | "WeakMap"
                | "Set"
                | "WeakSet"
                | "WeakRef"
                | "FinalizationRegistry"
                | "Error"
                | "AggregateError"
                | "TypeError"
                | "SyntaxError"
                | "RangeError"
                | "EvalError"
                | "ReferenceError"
                | "URIError"
                | "ArrayBuffer"
                | "DataView"
                | "SharedArrayBuffer"
                | "Int8Array"
                | "Uint8Array"
                | "Uint8ClampedArray"
                | "Int16Array"
                | "Uint16Array"
                | "Int32Array"
                | "Uint32Array"
                | "Float32Array"
                | "Float64Array"
                | "BigInt64Array"
                | "BigUint64Array"
        ) {
            return;
        }
        let Some(("prototype", mut end)) = f.member(i + 1) else {
            return;
        };
        if self
            .opts
            .native
            .allowed_native
            .iter()
            .any(|key| key == name)
        {
            return;
        }
        let mut start = i;
        while f.prev(start) == "(" && f.at(end) == ")" && f.t[start - 1].pair == end {
            start -= 1;
            end += 1;
        }
        let target = if let Some((_, n)) = f.member(end) {
            n
        } else if f.at(end) == "[" {
            f.after(end)
        } else {
            end
        };
        let span = if target > end
            && matches!(
                f.at(target),
                "=" | "+=" | "-=" | "*=" | "/=" | "||=" | "&&=" | "??="
            ) {
            f.span(
                start,
                f.until(target + 1, f.t.len(), &[";", ",", "}", ")", "]"]),
            )
        } else if target > end && f.prev(i) == "[" && f.at(target) == "]" && f.at(target + 1) == "="
        {
            f.span(i - 1, target + 1)
        } else if f.prev(i) == "(" && f.at(end) == "," {
            let Some(root) = (i.saturating_sub(9)..i).rev().find(|&r| {
                if f.at(r) != "Object" || !ix.global(r, "Object") {
                    return false;
                }
                f.member(r + 1).is_some_and(|(m, k)| {
                    matches!(m, "defineProperty" | "defineProperties")
                        && (k == i - 1 || k + 1 == i - 1 && f.at(k) == ")")
                })
            }) else {
                return;
            };
            let root = if f.prev(root) == "(" && i >= 2 && f.at(i - 2) == ")" {
                root - 1
            } else {
                root
            };
            f.span(root, f.after(i - 1))
        } else {
            return;
        };
        self.emit(
            ExtendNative,
            span,
            format!("{name} prototype is read-only, properties should not be added."),
            None,
        )
    }
    fn numeric_literal(&mut self, span: Range<usize>, a: usize, b: usize, close: usize) {
        let f = self.f;
        let Some(s) = literal(f, a, b) else { return };
        let (arg, last) = unparen(f, b + 1, close - usize::from(f.prev(close) == ","));
        if arg + 1 != last {
            return;
        }
        let (base, kind, prefix) = match f.at(arg) {
            "2" => (2, "binary", "0b"),
            "8" => (8, "octal", "0o"),
            "16" => (16, "hexadecimal", "0x"),
            _ => return,
        };
        let idx = self.out.len();
        self.emit(
            NumericLiterals,
            span.clone(),
            format!("Use {kind} literals instead of parseInt()."),
            None,
        );
        if self.opts.fix
            && self.out.len() > idx
            && !s.starts_with(['-', '+'])
            && i64::from_str_radix(s, base).is_ok()
            && !f
                .comments
                .iter()
                .any(|c| c.start < span.end && c.end > span.start)
        {
            let ident = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
            let l = if f.src[..span.start].ends_with(ident) {
                " "
            } else {
                ""
            };
            let r = if f.src[span.end..].starts_with(ident) {
                " "
            } else {
                ""
            };
            self.out[idx].fix = Some((span, format!("{l}{prefix}{s}{r}")))
        }
    }
    fn regex_options(
        &mut self,
        range: Range<usize>,
        body: Range<usize>,
        flags: &str,
        constructor: bool,
    ) {
        let f = self.f;
        let flag = self.opts.native.require_unicode;
        if flag.map_or(!flags.contains(['u', 'v']), |c| !flags.contains(c)) {
            if flag == Some('v') {
                self.emit(UnicodeRegex, range, "Use the 'v' flag.", None)
            } else {
                self.warn(UnicodeRegex, range)
            }
        }
        if self.level(RegexSpaces) == 0 && self.level(NamedCapture) == 0 {
            return;
        }
        let bytes = f.src.as_bytes();
        let mut groups = Vec::new();
        let mut i = body.start;
        let mut class = 0usize;
        let mut reported = false;
        while i < body.end {
            match bytes[i] {
                b'\\' => {
                    if constructor && matches!(bytes.get(i + 1), Some(b'[' | b']' | b'(' | b')')) {
                        i += 1;
                        continue;
                    }
                    // In Unicode sets mode, the class string disjunction
                    // escape requires a braced list. Do not report captures
                    // from a malformed pattern.
                    let escape =
                        i + 1 + usize::from(constructor && bytes.get(i + 1) == Some(&b'\\'));
                    if class > 0
                        && flags.contains('v')
                        && bytes.get(escape) == Some(&b'q')
                        && bytes.get(escape + 1) != Some(&b'{')
                    {
                        return;
                    }
                    i += if constructor && bytes.get(i + 1) == Some(&b'\\') {
                        3
                    } else {
                        2
                    };
                    continue;
                }
                b'[' if class == 0 || (!constructor && flags.contains('v')) => class += 1,
                b']' => class = class.saturating_sub(1),
                b'(' if class == 0 => groups.push(i),
                b')' if class == 0 => {
                    if let Some(start) = groups.pop() {
                        if bytes[start + 1] != b'?' {
                            self.warn(NamedCapture, start..i + 1)
                        }
                    }
                }
                b' ' if class == 0 && !reported && self.level(RegexSpaces) > 0 => {
                    let start = i;
                    while i < body.end && bytes[i] == b' ' {
                        i += 1
                    }
                    let end = i - usize::from(
                        i < body.end && matches!(bytes[i], b'*' | b'+' | b'?' | b'{'),
                    );
                    if end > start + 1 {
                        let idx = self.out.len();
                        self.warn(RegexSpaces, start..end);
                        if self.opts.suggest && self.out.len() > idx {
                            self.out[idx].fix = Some((start..end, format!(" {{{}}}", end - start)))
                        }
                        reported = true;
                    }
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
    }
}
