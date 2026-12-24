//! Checks requiring related expressions, declaration pairs or regex structure.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::Kind,
};
use std::{collections::HashMap, ops::Range};

impl Checks<'_, '_> {
    pub(super) fn reference(&mut self, span: Range<usize>, text: &str) {
        let Some(attrs) = text.strip_prefix("<reference ") else {
            return;
        };
        let Some((key, value)) = attrs.trim_start().split_once('=') else {
            return;
        };
        let path = value
            .trim_start()
            .trim_start_matches(['\'', '"'])
            .split(['\'', '"'])
            .next()
            .unwrap_or("");
        if key.trim() == "path" && !path.is_empty() {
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

    pub(super) fn decimal_escape(&mut self, i: usize) {
        let f = self.f;
        let mut chars = f.at(i).char_indices();
        while let Some((n, ch)) = chars.next() {
            if ch != '\\' {
                continue;
            }
            if let Some((_, c @ ('8' | '9'))) = chars.next() {
                let start = f.t[i].start + n;
                self.emit(
                    DecimalEscape,
                    start..start + 2,
                    format!("Don't use '\\{c}' escape sequence."),
                    None,
                )
            }
        }
    }

    pub(super) fn label(&mut self, i: usize) {
        let f = self.f;
        let name = f.prev(i);
        if matches!(name, "case" | "default")
            || !(matches!(f.prev(i - 1), "" | ";" | "{" | "}")
                || f.prev(i - 1) == ":" && i >= 4 && f.at(i - 4) == "case")
        {
            return;
        }
        let parent = f.t[i].parent as usize;
        if parent != u32::MAX as usize
            && (f.at(parent) != "{"
                || !matches!(
                    f.prev(parent),
                    "" | ")" | "=>" | "else" | "try" | "finally" | "do" | ";" | "{" | "}"
                ))
        {
            return;
        }
        let mut j = i + 1;
        if matches!(f.at(j), "for" | "while" | "with" | "if" | "switch") && f.at(j + 1) == "(" {
            j = f.after(j + 1)
        }
        if f.at(j) == "do" {
            j += 1
        }
        if f.at(j) != "{"
            && f.at(j + 1) != "("
            && !matches!(
                f.at(i + 1),
                "for" | "do" | "while" | "if" | "switch" | "break" | "continue" | "var"
            )
        {
            return;
        }

        let end = if f.at(j) == "{" {
            f.after(j)
        } else {
            f.until(j, f.t.len(), &[";", "}"])
        };
        let allow = match f.at(i + 1) {
            "while" | "for" | "do" => self.opts.native.label_loop,
            "switch" => self.opts.native.label_switch,
            _ => false,
        };
        if !allow && self.level(NoLabels) > 0 {
            self.emit(
                NoLabels,
                f.t[i - 1].range(),
                "Labeled statement is not allowed",
                None,
            );
            for k in j..end {
                if matches!(f.at(k), "break" | "continue")
                    && f.at(k + 1) == name
                    && !f.newline(k + 1)
                {
                    self.emit(
                        NoLabels,
                        f.t[k + 1].range(),
                        format!("Label in {} statement is not allowed", f.at(k)),
                        None,
                    )
                }
            }
        }
        if !(j..end).any(|k| {
            matches!(f.at(k), "break" | "continue") && f.at(k + 1) == name && !f.newline(k + 1)
        }) {
            self.emit(
                UnusedLabel,
                f.t[i - 1].range(),
                format!("'{name}:' is defined but never used."),
                None,
            )
        }
    }

    pub(super) fn comparisons(&mut self, i: usize) {
        let f = self.f;
        let and = f.at(i) == "&&";
        let method = if and { "some" } else { "every" };
        let length = |j| {
            f.name(j)
                && f.at(j + 1) == "."
                && f.at(j + 2) == "length"
                && (if and {
                    matches!(f.at(j + 3), ">" | "!==" | "!=")
                } else {
                    matches!(f.at(j + 3), "===" | "==")
                })
                && f.at(j + 4) == "0"
        };
        if i >= 5
            && f.at(i + 2) == "."
            && f.at(i + 3) == method
            && f.at(i + 4) == "("
            && length(i - 5)
            && f.at(i - 5) == f.at(i + 1)
        {
            self.warn(UselessLength, f.span(i - 5, i))
        } else if i >= 5 && f.prev(i) == ")" && length(i + 1) {
            let j = f.t[i - 1].pair;
            if j >= 3 && f.prev(j) == method && f.at(j - 2) == "." && f.at(j - 3) == f.at(i + 1) {
                self.warn(UselessLength, f.span(i + 1, i + 6))
            }
        }
        if !and
            || i < 3
            || !f.name(i - 3)
            || f.at(i - 3) != f.at(i + 1)
            || !matches!(f.at(i + 4), "" | ";" | "}" | ")" | "&&" | "||" | "?" | ",")
        {
            return;
        }
        let left = f.at(i - 2);
        let right = f.at(i + 2);
        if ![left, right]
            .iter()
            .all(|op| matches!(*op, "<" | "<=" | ">" | ">="))
        {
            return;
        }
        let (Ok(a), Ok(b)) = (f.prev(i).parse::<f64>(), f.at(i + 3).parse::<f64>()) else {
            return;
        };
        let (x, y) = (f.span(i - 3, i), f.span(i + 1, i + 4));
        let less = left.starts_with('<');
        if less != right.starts_with('<') {
            if (if less { a < b } else { a > b }) || a == b && (left.len() == 1 || right.len() == 1)
            {
                self.pair(ConstComparisons, x, y, RULES[ConstComparisons as usize].3)
            }
        } else if a != b || left != right {
            let redundant = if a == b {
                left.len() > right.len()
            } else {
                (a > b) == less
            };
            let (primary, other, side) = if redundant {
                (y, x, "Left")
            } else {
                (x, y, "Right")
            };
            self.pair(
                ConstComparisons,
                primary,
                other,
                format!("{side}-hand side of `&&` operator has no effect."),
            )
        }
    }

    pub(super) fn declarations(&mut self) {
        let f = self.f;
        let mut types = HashMap::<_, (Vec<usize>, Vec<usize>)>::new();
        let mut exports = Vec::new();
        let mut module = false;
        for (i, t) in f.t.iter().enumerate() {
            if t.kind != Kind::Name || f.property(i) {
                continue;
            }
            let s = f.at(i);
            let name = f.at(i + 1);
            if t.parent == u32::MAX && matches!(s, "import" | "export") {
                if s == "export" && name == "{" && f.at(i + 2) == "}" && f.at(i + 3) != "from" {
                    exports.push(i)
                } else if !matches!(name, "(" | ".") {
                    module = true
                }
            }
            if !matches!(s, "class" | "interface" | "module") || !f.name(i + 1) {
                continue;
            }
            let open = f.until(i + 2, f.t.len(), &["{", ";", "}"]);
            if f.at(open) != "{" {
                continue;
            }
            if s == "module" {
                self.emit(
                    Namespace,
                    f.span(i, f.after(open)),
                    RULES[Namespace as usize].3,
                    Some((t.range(), "namespace")),
                );
                continue;
            }
            let entry = types.entry((t.parent, name)).or_default();
            if s == "class" {
                entry.0.push(i + 1)
            } else {
                entry.1.push(i + 1)
            }
            let mut j = open + 1;
            while j < f.t[open].pair {
                if matches!(f.at(j), "constructor" | "new") && f.at(j + 1) == "(" {
                    let body = f.after(j + 1);
                    let returns_self =
                        f.at(j) == "new" && f.at(body) == ":" && f.at(body + 1) == name;
                    if s == "interface" && (f.at(j) == "constructor" || returns_self) {
                        self.one(MisusedNew, j)
                    }
                    if s == "class" && returns_self && matches!(f.at(body + 2), ";" | "}") {
                        self.emit(
                            MisusedNew,
                            f.t[j].range(),
                            "Class cannot have method named `new`.",
                            None,
                        )
                    }
                    if s == "class" && f.at(j) == "constructor" && f.at(body) == "{" {
                        self.parameter_properties(j + 1, body)
                    }
                }
                j = f.after(j)
            }
        }
        for (classes, interfaces) in types.into_values() {
            if !classes.is_empty() && !interfaces.is_empty() {
                for i in classes.into_iter().chain(interfaces) {
                    self.one(Merging, i)
                }
            }
        }
        if module {
            for i in exports {
                let span = f.span(i, i + 3 + usize::from(f.at(i + 3) == ";"));
                self.emit(
                    EmptyExport,
                    span.clone(),
                    RULES[EmptyExport as usize].3,
                    Some((span, "")),
                )
            }
        }
    }
    fn parameter_properties(&mut self, params: usize, body: usize) {
        let f = self.f;
        let mut properties = Vec::new();
        let mut k = params + 1;
        while k < f.t[params].pair {
            if matches!(f.at(k), "public" | "protected" | "private" | "readonly") {
                while matches!(
                    f.at(k),
                    "public" | "protected" | "private" | "readonly" | "override"
                ) {
                    k += 1
                }
                if f.name(k) {
                    properties.push(f.at(k))
                }
            }
            k = f.until(k, f.t[params].pair, &[","]) + 1
        }
        if properties.is_empty() {
            return;
        }
        let mut j = body + 1;
        while j < f.t[body].pair {
            let key = f.at(j + 2);
            if f.at(j) == "this"
                && f.at(j + 1) == "."
                && f.at(j + 3) == "="
                && f.at(j + 4) == key
                && properties.contains(&key)
                && matches!(f.at(j + 5), ";" | "}")
            {
                self.warn(ParameterProperty, f.span(j, j + 5))
            }
            j = f.after(j)
        }
    }

    pub(super) fn regexp_constructor(&mut self, arg: usize) {
        let f = self.f;
        let literal = |i: usize| {
            let s = f.at(i);
            (f.t.get(i).is_some_and(|t| t.kind == Kind::String)
                && s.len() >= 2
                && !s.contains('\\')
                && matches!(f.at(i + 1), "," | ")"))
            .then(|| &s[1..s.len() - 1])
        };
        if f.at(arg + 1) == "," {
            if let Some(flags) = literal(arg + 2) {
                for (i, c) in flags.char_indices() {
                    let reason = if !"dgimsuvy".contains(c) {
                        "Unknown flag"
                    } else if flags[..i].contains(c) {
                        "Duplicated flag"
                    } else if c == 'v' && flags[..i].contains('u')
                        || c == 'u' && flags[..i].contains('v')
                    {
                        "`u` and `v` flags should be used alone"
                    } else {
                        continue;
                    };
                    let start = f.t[arg + 2].start + 1 + i;
                    self.emit(
                        RegExp,
                        start..start,
                        format!("Invalid regular expression: {reason}"),
                        None,
                    );
                    return;
                }
            }
        }
        let Some(pattern) = literal(arg) else { return };
        let base = f.t[arg].start + 1;
        let mut class = None;
        let mut open = Vec::new();
        for (i, c) in pattern.char_indices() {
            match c {
                ']' => class = None,
                _ if class.is_some() => {}
                '[' => class = Some(i),
                '(' => open.push(i),
                ')' if open.pop().is_none() => {
                    self.emit(
                        RegExp,
                        base + i..base + i,
                        "Invalid regular expression: Could not parse the entire pattern",
                        None,
                    );
                    return;
                }
                _ => {}
            }
        }
        if let Some(i) = class {
            self.emit(
                RegExp,
                base + i..base + i + 1,
                "Invalid regular expression: Unterminated character class",
                None,
            )
        } else if let Some(&i) = open.last() {
            self.emit(
                RegExp,
                base + i..base + i + 1,
                "Invalid regular expression: Unterminated capturing group",
                None,
            )
        }
    }

    pub(super) fn pattern(&mut self, i: usize, body: &str, flags: &str) {
        let f = self.f;
        let base = f.t[i].start + 1;
        if f.at(i + 1) == "."
            && f.at(i + 2) == "test"
            && f.at(i + 3) == "("
            && !flags.contains(['i', 'm', 'g', 'y'])
        {
            let anchor = body
                .strip_prefix('^')
                .map(|s| (s, "Prefer String#startsWith over a regex with a caret."))
                .or_else(|| {
                    body.strip_suffix('$')
                        .map(|s| (s, "Prefer String#endsWith over a regex with a dollar sign."))
                });
            if let Some((literal, msg)) = anchor {
                let mut chars = literal.chars();
                let mut plain = !literal.is_empty();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        if !chars
                            .next()
                            .is_some_and(|escaped| escaped.is_ascii_punctuation())
                        {
                            plain = false;
                            break;
                        }
                    } else if ".[]()^$?*+|{}".contains(c) {
                        plain = false;
                        break;
                    }
                }
                if plain {
                    self.emit(StartsEnds, f.span(i, i + 3), msg, None)
                }
            }
        }
        if body.is_ascii() && !body.contains('\\') {
            return;
        }
        let unicode = flags.contains(['u', 'v']);
        let mut class = false;
        let mut previous = None;
        let mut chars = body.char_indices().peekable();
        // Track the branch of every enclosing disjunction at capture and use.
        let mut path = vec![(0usize, 0usize, false)];
        let mut groups = Vec::new();
        let mut refs = Vec::new();
        let mut open = Vec::new();
        while let Some((n, c)) = chars.next() {
            if c == '\\' {
                previous = None;
                if let Some((_, '1'..='9')) = chars.next() {
                    if !class {
                        let mut end = n + 2;
                        while chars.peek().is_some_and(|(_, d)| d.is_ascii_digit()) {
                            chars.next();
                            end += 1
                        }
                        if let Ok(index) = body[n + 1..end].parse::<usize>() {
                            refs.push((n..end, index, path.clone()));
                        }
                    }
                }
            } else if class {
                if c == ']' {
                    class = false;
                    continue;
                }
                let reason = match c as u32 {
                    0x300..=0x36f if previous.is_some() => Some("combining class"),
                    0x1f3fb..=0x1f3ff if previous.is_some() => Some("emoji modifier"),
                    0x10000.. if !unicode => Some("surrogate pair"),
                    _ => None,
                };
                if let Some(reason) = reason {
                    let start = if reason == "surrogate pair" {
                        n
                    } else {
                        previous.unwrap_or(n)
                    };
                    self.emit(
                        MisleadingClass,
                        base + start..base + n + c.len_utf8(),
                        format!("Unexpected {reason} in character class."),
                        None,
                    )
                }
                previous = Some(n)
            } else if c == '[' {
                class = true;
                previous = None
            } else if c == '(' {
                if path.len() > 128 {
                    return;
                }
                let suffix = &body[n + 1..];
                let capture = !suffix.starts_with('?')
                    || suffix.starts_with("?<")
                        && !suffix.starts_with("?<=")
                        && !suffix.starts_with("?<!");
                open.push(if capture {
                    groups.push((n..body.len(), path.clone()));
                    Some(groups.len() - 1)
                } else {
                    None
                });
                path.push((
                    n + 1,
                    0,
                    suffix.starts_with("?!") || suffix.starts_with("?<!"),
                ));
            } else if c == ')' && path.len() > 1 {
                path.pop();
                if let Some(Some(id)) = open.pop() {
                    groups[id].0.end = n + 1
                }
            } else if c == '|' {
                path.last_mut().unwrap().1 += 1
            }
        }
        for (r, id, at) in refs {
            let Some((group, inside)) = groups.get(id - 1) else {
                continue;
            };
            let reason = if inside
                .iter()
                .zip(&at)
                .any(|(a, b)| a.0 == b.0 && a.1 != b.1)
            {
                "which is in another alternative"
            } else if group.contains(&r.start) {
                "from within that group"
            } else if r.start < group.start {
                "which appears later in the pattern"
            } else if inside.iter().any(|g| g.2 && !at.contains(g)) {
                "which is in a negative lookaround"
            } else {
                continue;
            };
            self.emit(
                BackReference,
                base + r.start..base + r.end,
                format!(
                    "Backreference '{}' will be ignored. It references group '{}' {reason}.",
                    &body[r],
                    &body[group.clone()]
                ),
                None,
            );
        }
    }
}
