//! TypeScript directives, type positions and declarations.
use super::{
    config::Directive,
    rules::{Checks, Rule::*, RULES},
    scan::{File, Kind},
    scope::Index,
    Result,
};
use std::ops::Range;

fn tslint(text: &str) -> bool {
    let Some(command) = text.strip_prefix("tslint:") else {
        return false;
    };
    let name = command
        .split([':', ' ', '\t', '\n', '\r'])
        .next()
        .unwrap_or("");
    matches!(
        name,
        "disable"
            | "enable"
            | "enable-line"
            | "disable-line"
            | "disable-next-line"
            | "enable-next-line"
    )
}

impl Checks<'_, '_> {
    pub(super) fn type_comment(&mut self, span: Range<usize>) -> Result<()> {
        let f = self.f;
        let full = &f.src[span.clone()];
        let block = full.starts_with("/*");
        let inner = span.start + 2..span.end - if block { 2 } else { 0 };
        let Some(raw) = f.src.get(inner.clone()) else {
            return Ok(());
        };
        if self.level(BanTslint) > 0 && tslint(raw.trim()) {
            let mut r = span.clone();
            if f.src[r.end..].starts_with('\n')
                && f.src[..r.start]
                    .rsplit_once(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .map_or(&f.src[..r.start], |(_, s)| s)
                    .trim()
                    .is_empty()
            {
                r.end += 1
            }
            let replacement = if block && raw.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                "\n"
            } else {
                ""
            };
            self.emit(
                BanTslint,
                r.clone(),
                format!("tslint comment detected: \"{}\"", raw.trim()),
                Some((r, replacement)),
            );
        }
        if !f.ts {
            return Ok(());
        }
        if raw.starts_with('/')
            && !block
            && self.level(TripleSlash) > 0
            && f.t.first().is_none_or(|t| t.start >= span.end)
        {
            self.type_reference(span.clone(), raw[1..].trim_start());
        }
        if (self.level(TsComment) == 0 && self.level(PreferExpect) == 0) || !raw.contains("@ts-") {
            return Ok(());
        }
        let line = raw.rsplit('\n').next().unwrap_or("");
        let prefix =
            line.trim_start_matches(|c: char| c.is_whitespace() || c == '/' || block && c == '*');
        let Some(tag) = prefix.strip_prefix("@ts-") else {
            return Ok(());
        };
        let Some((n, name)) = ["check", "nocheck", "ignore", "expect-error"]
            .into_iter()
            .enumerate()
            .find(|(_, s)| tag.starts_with(s))
        else {
            return Ok(());
        };
        if n < 2 && (block || raw.trim_start().starts_with('/')) {
            return Ok(());
        }
        let at = inner.end - prefix.len();
        let edit = self
            .opts
            .suggest
            .then_some((at..at + 10, "@ts-expect-error"));
        if n == 2 {
            self.emit(
                PreferExpect,
                span,
                RULES[PreferExpect as usize].3,
                edit.clone(),
            )
        }
        if self.level(TsComment) == 0 {
            return Ok(());
        }
        let o = &self.opts.native.ts;
        let mode = match &o.directive[n] {
            Directive::Default => match n {
                0 => &Directive::Allow,
                3 => &Directive::Description(None),
                _ => &Directive::Ban,
            },
            other => other,
        };
        match mode {
            Directive::Ban if n == 2 => {
                self.emit(TsComment, inner, RULES[TsComment as usize].3, edit)
            }
            Directive::Ban => self.emit(
                TsComment,
                inner,
                format!("Do not use @ts-{name} because it alters compilation errors."),
                None,
            ),
            Directive::Description(pattern) => {
                let desc = &tag[name.len()..];
                let min = o.min_desc.unwrap_or(3);
                if desc.trim().len() < min {
                    self.emit(TsComment,inner,format!("Include a description after the @ts-{name} directive to explain why the @ts-{name} is necessary. The description must be {min} characters or longer."),None)
                } else if let Some(pat) = pattern {
                    if !lumen_host::TextPattern::new(pat)?.is_match(desc)? {
                        self.emit(TsComment,inner,format!("The description for the @ts-{name} directive must match the {pat} format."),None)
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn type_reference(&mut self, span: Range<usize>, text: &str) {
        let Some((key, value)) = text
            .strip_prefix("<reference")
            .and_then(|s| s.split_once('='))
        else {
            return;
        };
        let n = match key.trim() {
            "lib" => 0,
            "path" => 1,
            "types" => 2,
            _ => return,
        };
        let value = value.trim_start();
        let Some(q @ ('\'' | '"')) = value.chars().next() else {
            return;
        };
        let Some((path, _)) = value[1..].split_once(q) else {
            return;
        };
        let mode = self.opts.native.ts.triple[n]
            .as_deref()
            .unwrap_or(["always", "never", "prefer-import"][n]);
        let f = self.f;
        let report = match mode {
            "never" => true,
            "prefer-import" => f.t.iter().enumerate().any(|(i, t)| {
                if t.kind != Kind::String || f.at(i).trim_matches(['\'', '"']) != path {
                    return false;
                }
                let start = i.saturating_sub(1);
                if f.prev(i) == "import" {
                    return true;
                }
                if f.prev(i) == "from" {
                    return (0..start)
                        .rev()
                        .take_while(|&k| !matches!(f.at(k), ";" | "export"))
                        .any(|k| f.at(k) == "import");
                }
                i >= 5
                    && f.at(i - 5) == "import"
                    && f.at(i - 3) == "="
                    && f.at(i - 2) == "require"
                    && f.prev(i) == "("
            }),
            _ => false,
        };
        if report {
            self.emit(
                TripleSlash,
                span,
                format!(
                    "Do not use a triple slash reference for {path}, use `import` style instead."
                ),
                None,
            )
        }
    }

    pub(super) fn alias_this(&mut self, i: usize) {
        let f = self.f;
        if i < 2 || !matches!(f.at(i + 1), "" | ";" | "," | ")" | "}" | "]") && !f.newline(i + 1) {
            return;
        }
        let mut lhs = i - 2;
        let p = f.t[lhs].parent as usize;
        if f.at(p) == "(" && matches!(f.at(f.after(p)), "{" | "=>") {
            return;
        }
        if f.at(lhs) == ")" {
            let open = f.t[lhs].pair;
            if f.at(open + 2) == "as" {
                self.one(ThisAlias, open + 1)
            }
            return;
        }
        if matches!(f.at(lhs), "}" | "]") {
            let open = f.t[lhs].pair;
            if self.opts.native.ts.deny_destructure
                && (!f.name(open.wrapping_sub(1))
                    || matches!(f.prev(open), "const" | "var" | "let"))
            {
                self.emit(
                    ThisAlias,
                    f.span(open, lhs + 1),
                    "Unexpected aliasing of members of 'this' to local variables.",
                    None,
                )
            }
            return;
        }
        if lhs >= 2
            && f.prev(lhs) == ":"
            && matches!(f.at(lhs.wrapping_sub(3)), "let" | "var" | "const")
        {
            lhs -= 2
        }
        if f.name(lhs)
            && !f.property(lhs)
            && !self.opts.native.ts.aliases.iter().any(|n| n == f.at(lhs))
        {
            self.one(ThisAlias, lhs);
        }
    }
    pub(super) fn explicit_any(&mut self, i: usize) {
        let f = self.f;
        if !type_use(f, i) {
            return;
        }
        let p = f.t[i].parent as usize;
        let rest = f.at(p) == "("
            && (p + 1..i)
                .rev()
                .take_while(|&k| f.at(k) != "," || f.t[k].parent as usize != p)
                .any(|k| f.at(k) == "...");
        if self.opts.native.ts.ignore_rest && rest {
            return;
        }
        let span = f.t[i].range();
        let bare = rest && f.prev(i) == ":" && matches!(f.at(i + 1), ")" | ",");
        let fix = self
            .opts
            .native
            .ts
            .fix_unknown
            .then_some((span.clone(), if bare { "unknown[]" } else { "unknown" }));
        self.emit(Any, span, RULES[Any as usize].3, fix)
    }
    pub(super) fn typescript(&mut self, ix: &Index<'_>) -> Result<()> {
        let f = self.f;
        let o = &self.opts.native.ts;
        let definition = self
            .path
            .file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|s| {
                [".d.ts", ".d.mts", ".d.cts"]
                    .iter()
                    .any(|ext| s.ends_with(ext))
            });
        let mut ambient = 0;
        for (i, t) in f.t.iter().enumerate() {
            if t.kind != Kind::Name && f.at(i) != "??" || f.property(i) {
                continue;
            }
            let s = f.at(i);
            match s {
                "delete" if self.level(DynamicDelete) > 0 => {
                    let end = f.chain_end(i + 1);
                    if f.prev(end) != "]" {
                        continue;
                    }
                    let bracket = f.t[end - 1].pair;
                    if bracket <= i + 1 || (i + 1..bracket).any(|k| f.at(k) == "?.") {
                        continue;
                    }
                    let mut a = bracket + 1;
                    let mut b = end - 1;
                    while a < b && f.at(a) == "(" && f.after(a) == b {
                        a += 1;
                        b -= 1
                    }
                    if a + 1 == b && matches!(f.t[a].kind, Kind::String | Kind::Number)
                        || a + 2 == b && f.at(a) == "-" && f.t[a + 1].kind == Kind::Number
                    {
                        continue;
                    }
                    self.warn(DynamicDelete, f.span(i, end))
                }
                "require"
                    if (self.level(RequireImports) > 0 || self.level(VarRequires) > 0)
                        && (ix.global(i, "require")
                            || i >= 3 && f.prev(i) == "=" && f.at(i - 3) == "import") =>
                {
                    let open = i + 1 + usize::from(f.at(i + 1) == "?.");
                    if f.at(open) != "(" {
                        continue;
                    }
                    let end = f.after(open);
                    let eq = i >= 3 && f.prev(i) == "=" && f.at(i - 3) == "import";
                    if f.at(end) == "{" {
                        continue;
                    }
                    let standalone =
                        (i == 0 || matches!(f.prev(i), ";" | "{" | "}") || f.newline(i))
                            && (matches!(f.at(end), "" | ";" | "}") || f.newline(end));
                    for (n, rule) in [RequireImports, VarRequires].into_iter().enumerate() {
                        if self.level(rule) == 0
                            || n == 1 && (eq || standalone)
                            || n == 0 && eq && o.import_equals
                        {
                            continue;
                        }
                        let mut allowed = false;
                        if f.t
                            .get(open + 1)
                            .is_some_and(|t| matches!(t.kind, Kind::String | Kind::Text))
                            && matches!(f.at(open + 2), "," | ")")
                        {
                            for pattern in &o.require[n] {
                                let name = super::node::property_display(
                                    f.at(open + 1).trim_matches(['\'', '"', '`']),
                                );
                                if !name.contains("\\u") {
                                    allowed |=
                                        lumen_host::TextPattern::new(pattern)?.is_match(&name)?;
                                }
                            }
                        }
                        if !allowed {
                            self.warn(
                                rule,
                                if eq {
                                    f.span(i - 3, end + usize::from(f.at(end) == ";"))
                                } else {
                                    f.span(i, end)
                                },
                            )
                        }
                    }
                }
                _ if !f.ts => {}
                "global" if f.at(i + 1) == "{" && o.allow_declarations => {
                    ambient = ambient.max(f.after(i + 1))
                }
                "module" | "namespace" if f.name(i + 1) && matches!(f.at(i + 2), "." | "{") => {
                    if o.allow_declarations && (f.prev(i) == "declare" || i < ambient) {
                        let open = f.until(i + 2, f.t.len(), &["{", ";"]);
                        ambient = ambient.max(f.after(open));
                        continue;
                    }
                    if !definition || !o.allow_definition.unwrap_or(true) {
                        self.one(NoNamespace, i)
                    }
                }
                "Function"
                    if self.level(UnsafeFunction) > 0
                        && ix.global(i, "Function")
                        && !(0..i).rev().any(|k| {
                            matches!(f.at(k), "type" | "interface")
                                && f.at(k + 1) == "Function"
                                && (f.t[k].parent == u32::MAX
                                    || f.after(f.t[k].parent as usize) > i)
                        })
                        && type_use(f, i) =>
                {
                    self.one(UnsafeFunction, i)
                }
                "import" if self.level(ImportTypeEffects) > 0 && f.at(i + 1) == "{" => {
                    self.import_type_effect(i)
                }
                "extends"
                    if self.level(TypeConstraint) > 0
                        && matches!(f.at(i + 1), "any" | "unknown")
                        && matches!(f.at(i + 2), "," | ">" | "=")
                        && i >= 2
                        && f.name(i - 1)
                        && matches!(f.at(i - 2), "<" | "," | "const" | "in" | "out") =>
                {
                    let idx = self.out.len();
                    self.pair(TypeConstraint,f.t[i-1].range(),f.t[i+1].range(),format!("constraining the generic type {:?} to {:?} does nothing and is unnecessary",f.prev(i),f.at(i+1)));
                    if let Some(d) = self.out.get_mut(idx).filter(|_| self.opts.suggest) {
                        let comma = f.at(i - 2) == "<"
                            && f.at(i + 2) == ">"
                            && f.at(i + 3) == "("
                            && f.at(f.after(i + 3)) == "=>"
                            && self
                                .path
                                .extension()
                                .is_some_and(|e| matches!(e.to_str(), Some("tsx" | "mts" | "cts")));
                        d.fix = Some((
                            f.t[i - 1].end..f.t[i + 1].end,
                            if comma { "," } else { "" }.into(),
                        ))
                    }
                }
                "enum" if f.name(i + 1) && f.at(i + 2) == "{" => self.enum_members(i + 2),
                "interface" if f.name(i + 1) && self.level(EmptyInterface) > 0 => {
                    let mut open = i + 2;
                    let mut depth = 0usize;
                    let mut ext = false;
                    let mut multiple = false;
                    while open < f.t.len() {
                        match f.at(open) {
                            "{" | ";" if depth == 0 => break,
                            "<" => depth += 1,
                            ">" | ">>" | ">>>" => depth = depth.saturating_sub(f.at(open).len()),
                            "extends" if depth == 0 => ext = true,
                            "," if depth == 0 => multiple = true,
                            _ => {}
                        }
                        open = f.after(open);
                    }
                    if f.at(open) != "{" || f.at(open + 1) != "}" {
                        continue;
                    }
                    let start = i - usize::from(f.prev(i) == "declare");
                    let span = f.span(start, open + 2);
                    if !ext {
                        self.warn(EmptyInterface, span)
                    } else if !o.allow_extends && !multiple {
                        self.emit(
                            EmptyInterface,
                            span,
                            "an interface declaring no members is equivalent to its supertype",
                            None,
                        )
                    }
                }
                "??" if i >= 2 && f.prev(i) == "!" && self.level(NonNullCoalesce) > 0 => {
                    let mut j = i - 1;
                    while j > 0 && f.prev(j) == "!" {
                        j -= 1
                    }
                    if j == 0 {
                        continue;
                    }
                    let mut a = f.chain_start(j - 1);
                    while a > 0 && f.at(a) == "!" {
                        a = f.chain_start(a - 1)
                    }
                    let mut start = a;
                    let mut end = j;
                    while f.at(start) == "(" && f.after(start) == end {
                        start += 1;
                        end -= 1;
                    }
                    if start + 1 == end
                        && f.name(start)
                        && ix.definition(start, f.at(start)).is_some_and(|d| {
                            d < start
                                && !matches!(f.at(d + 1), "=" | "!")
                                && !(d + 1..start)
                                    .any(|k| f.at(k) == f.at(start) && f.at(k + 1) == "=")
                        })
                    {
                        continue;
                    }
                    let span = f.span(a, i);
                    let idx = self.out.len();
                    self.warn(NonNullCoalesce, span.clone());
                    if let Some(d) = self.out.get_mut(idx).filter(|_| self.opts.suggest) {
                        let mut text = f.src[span.clone()].to_owned();
                        let mut left = a;
                        let mut right = i;
                        while right > left {
                            if f.prev(right) == "!" {
                                right -= 1;
                                text.remove(f.t[right].start - span.start);
                            } else if f.at(left) == "(" && f.after(left) == right {
                                left += 1;
                                right -= 1
                            } else {
                                break;
                            }
                        }
                        d.fix = Some((span, text));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn import_type_effect(&mut self, i: usize) {
        let f = self.f;
        let close = f.t[i + 1].pair;
        if f.at(close + 1) != "from" || close + 2 >= f.t.len() {
            return;
        }
        let mut k = i + 2;
        let mut cut = Vec::new();
        while k < close {
            if f.at(k) != "type" || matches!(f.at(k + 1), "as" | "," | "}") {
                return;
            }
            cut.push(f.t[k].start..f.t[k + 1].start);
            k = f.until(k + 1, close, &[","]) + 1
        }
        let end = close + 3 + usize::from(f.at(close + 3) == ";");
        let span = f.span(i, end);
        let idx = self.out.len();
        self.warn(ImportTypeEffects, span.clone());
        if let Some(d) = self.out.get_mut(idx).filter(|_| self.opts.suggest) {
            let mut fix = f.src[span.clone()].to_owned();
            for r in cut.into_iter().rev() {
                if !f.src[r.clone()].trim_end().ends_with("type") {
                    return;
                }
                fix.replace_range(r.start - span.start..r.end - span.start, "")
            }
            fix.insert_str(6, " type");
            d.fix = Some((span, fix));
        }
    }
    fn enum_members(&mut self, open: usize) {
        let f = self.f;
        let close = f.t[open].pair;
        let mut start = open + 1;
        let mut n = 0;
        while start < close {
            let end = f.until(start, close, &[","]);
            let eq = f.until(start, end, &["="]);
            if eq == end && start < end {
                let name = f.at(start);
                let idx = self.out.len();
                self.emit(
                    EnumInitial,
                    f.span(start, end),
                    format!("The value of the member {name:?} should be explicitly defined."),
                    None,
                );
                if let Some(d) = self.out.get_mut(idx).filter(|_| self.opts.suggest) {
                    let pos = f.t[end - 1].end;
                    d.fix = Some((pos..pos, format!(" = {n}")));
                }
            } else if eq + 1 < end
                && !literal_member(f, eq + 1, end, self.opts.native.ts.allow_bits)
            {
                self.warn(EnumLiteral, f.span(start, end))
            }
            n += 1;
            start = end + 1
        }
    }
}
fn literal_member(f: &File<'_>, a: usize, b: usize, bits: bool) -> bool {
    let k = a + usize::from(matches!(f.at(a), "+" | "-"));
    if k + 1 == b
        && (matches!(f.t[k].kind, Kind::String | Kind::Number | Kind::Regex)
            || matches!(f.at(k), "true" | "false" | "null")
            || f.at(k).starts_with('`') && !f.at(k).contains("${"))
    {
        return true;
    }
    let literal = |i: usize| {
        matches!(f.t[i].kind, Kind::Number | Kind::String)
            || matches!(f.at(i), "true" | "false" | "null")
    };
    bits && (a + 2 == b && f.at(a) == "~" && literal(a + 1)
        || a + 3 == b
            && literal(a)
            && literal(a + 2)
            && matches!(f.at(a + 1), "|" | "&" | "^" | "<<" | ">>" | ">>>"))
}
fn type_use(f: &File<'_>, i: usize) -> bool {
    if f.property(i) || matches!(f.at(i + 1), ":" | ".") {
        return false;
    }
    let mut j = i;
    while j > 0 && matches!(f.prev(j), "readonly" | "keyof" | "(") {
        j -= 1
    }
    match f.prev(j) {
        ":" if j >= 2 && f.name(j - 2) && matches!(f.at(j.wrapping_sub(3)), "{" | ",") => {
            let p = f.t[j - 1].parent as usize;
            if f.at(p) != "{" {
                return true;
            }
            match f.prev(p) {
                "=" => p >= 3 && f.at(p - 3) == "type",
                "(" | "[" | "," | "return" | "=>" => false,
                _ => true,
            }
        }
        ":" | "as" | "satisfies" | "extends" | "implements" | "is" | "<" | "|" | "&" => true,
        "=" | "," | "=>" | "[" | "?" => (0..j)
            .rev()
            .take(128)
            .take_while(|&k| !matches!(f.at(k), ";" | "{" | "}"))
            .any(|k| {
                matches!(
                    f.at(k),
                    "type" | ":" | "<" | "as" | "extends" | "implements"
                )
            }),
        _ => false,
    }
}

// Strip balanced grouping only when it encloses the complete expression.
fn unwrap_parens(f: &File<'_>, mut a: usize, mut b: usize) -> (usize, usize) {
    while a < b && f.at(a) == "(" && f.after(a) == b {
        a += 1;
        b -= 1
    }
    (a, b)
}
fn literal_value(f: &File<'_>, i: usize) -> Option<String> {
    let s = f.at(i);
    match f.t.get(i)?.kind {
        Kind::Number => {
            let cleaned = s.replace('_', "");
            if cleaned.ends_with('n') {
                return Some(cleaned);
            }
            let n = if let Some((radix, digits)) = cleaned.get(..2).and_then(|prefix| {
                let radix = match prefix {
                    "0x" | "0X" => 16,
                    "0o" | "0O" => 8,
                    "0b" | "0B" => 2,
                    _ => return None,
                };
                Some((radix, &cleaned[2..]))
            }) {
                u64::from_str_radix(digits, radix).ok()? as f64
            } else {
                cleaned.parse::<f64>().ok()?
            };
            Some(n.to_string())
        }
        Kind::Text if !s.starts_with('`') || !s.ends_with('`') => None,
        Kind::String | Kind::Text => Some(format!(
            "'{}'",
            super::node::property_display(s.get(1..s.len().checked_sub(1)?)?)
        )),
        _ if matches!(s, "true" | "false") => Some(s.into()),
        _ => None,
    }
}
impl Checks<'_, '_> {
    pub(super) fn enum_values(&mut self, open: usize) {
        if self.level(EnumDup) == 0 {
            return;
        }
        let f = self.f;
        let mut seen = std::collections::HashMap::new();
        let mut j = open + 1;
        let close = f.t[open].pair;
        while j < close {
            let end = f.until(j, close, &[","]);
            let start = j + 2;
            j = end + 1;
            if start >= end || f.prev(start) != "=" {
                continue;
            }
            let (a, b) = unwrap_parens(f, start, end);
            if a + 1 != b || !matches!(f.t[a].kind, Kind::Number | Kind::String | Kind::Text) {
                continue;
            }
            let Some(value) = literal_value(f, a) else {
                continue;
            };
            if let Some(first) = seen.insert(value.clone(), f.t[a].range()) {
                self.pair(
                    EnumDup,
                    first,
                    f.span(start, end),
                    format!("Duplicate enum value `{value}`"),
                )
            }
        }
    }
    pub(super) fn literal_assertion(&mut self, i: usize) {
        let f = self.f;
        if self.level(AsConst) == 0 || i == 0 || i + 1 >= f.t.len() {
            return;
        }
        let op = f.at(i);
        if op == "<"
            && !matches!(
                f.prev(i),
                "=" | "(" | "[" | "," | "=>" | "return" | ":" | ";" | "{" | "?"
            )
        {
            return;
        }
        let type_start = i + 1;
        if !matches!(f.t[type_start].kind, Kind::Number | Kind::String)
            && !matches!(f.at(type_start), "true" | "false" | "(")
        {
            return;
        }
        let type_end = f.after(type_start);
        let (a, b) = unwrap_parens(f, type_start, type_end);
        if b != a + 1 {
            return;
        }
        let (start, end) = if op == "as" {
            if !matches!(
                f.at(type_end),
                "" | ";" | "}" | "," | "]" | ")" | "as" | "satisfies" | "." | "in"
            ) && !f.newline(type_end)
            {
                return;
            }
            (
                if f.prev(i) == ")" {
                    f.t[i - 1].pair
                } else {
                    i - 1
                },
                i,
            )
        } else {
            if f.at(type_end) != if op == ":" { "=" } else { ">" } || type_end + 1 >= f.t.len() {
                return;
            }
            let end = f.after(type_end + 1);
            if op == ":" && !(matches!(f.at(end), "" | ";" | "," | "}") || f.newline(end)) {
                return;
            }
            (type_end + 1, end)
        };
        let (x, y) = unwrap_parens(f, start, end);
        if y != x + 1 || f.t[x].kind == Kind::Text || op == "<" && f.at(x) != f.at(a) {
            return;
        }
        let Some(value) = literal_value(f, a) else {
            return;
        };
        if literal_value(f, x).as_ref() != Some(&value) {
            return;
        }
        let span = f.span(type_start, type_end);
        if op == ":" {
            let prefix = f.at(i.wrapping_sub(2));
            if matches!(prefix, "(" | "..." | "accessor") || f.at(f.t[i].parent as usize) == "(" {
                return;
            }
            let n = self.out.len();
            self.emit(
                AsConst,
                span,
                "Expected a `const` assertion instead of a literal type annotation.",
                None,
            );
            let decorated = (0..i)
                .rev()
                .take_while(|&k| !matches!(f.at(k), ";" | "{" | "}" | "const" | "let" | "var"))
                .any(|k| f.at(k) == "@");
            if let Some(d) = self
                .out
                .get_mut(n)
                .filter(|_| self.opts.suggest || !decorated && f.name(i - 1))
            {
                let edit = f.span(i, end);
                let tail = &f.src[f.t[type_end - 1].end..edit.end];
                d.fix = Some((edit, format!("{tail} as const")));
            }
        } else {
            let left = f.t[i].end == span.start && op == "as";
            let right = type_end < f.t.len() && f.t[type_end].start == span.end && f.name(type_end);
            let fix = match (left, right) {
                (true, true) => " const ",
                (true, false) => " const",
                (false, true) => "const ",
                _ => "const",
            };
            self.emit(
                AsConst,
                span.clone(),
                RULES[AsConst as usize].3,
                Some((span, fix)),
            );
        }
    }
    pub(super) fn postfix_assertion(&mut self, i: usize) -> bool {
        let f = self.f;
        if i == 0 || f.newline(i) || matches!(f.at(i + 1), ":" | "=") {
            return false;
        }
        let mut left = i;
        while left > 0 && f.prev(left) == "!" {
            left -= 1
        }
        if left == 0
            || matches!(
                f.prev(left),
                "throw"
                    | "case"
                    | "typeof"
                    | "return"
                    | "delete"
                    | "void"
                    | "yield"
                    | "await"
                    | "new"
            )
            || !(f.name(left - 1)
                || matches!(f.prev(left), ")" | "]" | "}")
                || matches!(f.t[left - 1].kind, Kind::String | Kind::Number))
        {
            return false;
        }
        let mut a = f.chain_start(left - 1);
        while a > 0 && f.at(a) == "!" {
            a = f.chain_start(a - 1)
        }
        if self.level(NotNull) > 0 {
            self.warn(NotNull, f.span(a, i + 1))
        }
        let mut next = i + 1;
        let mut start = a;
        while f.at(next) == ")" && f.t[next].pair + 1 == start {
            start -= 1;
            next += 1
        }
        if matches!(f.at(next), "!" | "?.") && !f.newline(next) {
            let range = f.t[i].range();
            self.emit(
                DoubleBang,
                range.clone(),
                RULES[DoubleBang as usize].3,
                Some((range, "")),
            );
        }
        if self.level(AssertChain) == 0 {
            return true;
        }
        let (inner, end) = unwrap_parens(f, a, i);
        if inner == a && matches!(f.at(i + 1), "." | "[" | "(" | "?." | "!") {
            return true;
        }
        let mut k = inner;
        let mut optional = false;
        while k < end {
            match f.at(k) {
                "?." => optional = true,
                "as" | "satisfies" | "," | "||" | "&&" | "??" | "?" => return true,
                _ => {}
            }
            k = f.after(k);
        }
        if optional {
            let idx = self.out.len();
            self.pair(
                AssertChain,
                f.span(inner, end),
                f.t[i].range(),
                RULES[AssertChain as usize].3,
            );
            if let Some(d) = self.out.get_mut(idx).filter(|_| self.opts.suggest) {
                d.fix = Some((f.t[i].range(), String::new()))
            }
        }
        true
    }
}

impl Checks<'_, '_> {
    pub(super) fn wrapper_type(&mut self, i: usize) {
        let f = self.f;
        if !type_use(f, i) {
            return;
        }
        let s = f.at(i);
        let mut heritage = false;
        for k in (0..i).rev() {
            if matches!(f.at(k), "type" | "interface" | "class" | "import")
                && f.at(k + 1) == s
                && (f.t[k].parent == u32::MAX || f.after(f.t[k].parent as usize) > i)
            {
                return;
            }
            if f.at(k) == "<"
                && f.at(k + 1) == s
                && f.name(k.wrapping_sub(1))
                && matches!(
                    f.at(k.wrapping_sub(2)),
                    "type" | "interface" | "class" | "function"
                )
                && !(k..i).any(|p| f.at(p) == ";")
            {
                return;
            }
            if matches!(f.prev(i), "extends" | "implements")
                && matches!(f.at(k), "class" | "interface")
            {
                if f.prev(i) == "extends" && f.at(k) == "class" && k + 2 == i - 1 {
                    return;
                }
                heritage = true;
                break;
            }
        }
        let primitive = match s {
            "Number" => "number",
            "String" => "string",
            "Boolean" => "boolean",
            "Symbol" => "symbol",
            "BigInt" => "bigint",
            _ => "object",
        };
        let range = f.t[i].range();
        self.emit(
            WrapperType,
            range.clone(),
            "Do not use wrapper object types.",
            (!heritage).then_some((range, primitive)),
        );
    }
}
