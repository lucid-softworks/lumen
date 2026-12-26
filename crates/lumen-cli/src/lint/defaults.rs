//! Checks requiring related expressions, declaration pairs or regex structure.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::Kind,
};
use std::collections::HashMap;

impl Checks<'_, '_> {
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
                } else if !matches!(name, "(" | ".")
                    && !(s == "import" && f.at(i + 2) == "=" && f.at(i + 3) != "require")
                {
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
                    f.span(i - usize::from(f.prev(i) == "declare"), f.after(open)),
                    RULES[Namespace as usize].3,
                    Some((t.range(), "namespace")),
                );
                continue;
            }
            let entry = types.entry((t.parent, name)).or_default();
            if s == "class" {
                if !matches!(f.prev(i), "=" | "(" | "," | "return" | "[") {
                    entry.0.push(i + 1)
                }
            } else {
                entry.1.push(i + 1)
            }
            let mut j = open + 1;
            while j < f.t[open].pair {
                let params = if f.at(j) == "new" && f.at(j + 1) == "<" {
                    f.until(j + 2, f.t[open].pair, &["(", ";"])
                } else {
                    j + 1
                };
                if matches!(f.at(j), "constructor" | "new") && f.at(params) == "(" {
                    let body = f.after(params);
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
        if module
            && !self
                .path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|s| [".d.ts", ".d.mts", ".d.cts"].iter().any(|e| s.ends_with(e)))
        {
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
        if self.level(ParameterProperty) == 0 {
            return;
        }
        let mut properties = HashMap::new();
        let mut k = params + 1;
        while k < f.t[params].pair {
            let begin = k;
            while matches!(
                f.at(k),
                "public" | "protected" | "private" | "readonly" | "override"
            ) {
                k += 1
            }
            if begin != k && f.name(k) {
                properties.insert(f.at(k), ParamState::default());
            }
            k = f.until(k, f.t[params].pair, &[","]) + 1;
        }
        if properties.is_empty() {
            return;
        }
        let class = f.t[params].parent as usize;
        if class >= f.t.len() {
            return;
        }
        // Initializers run before the constructor body, even if written later.
        let mut k = class + 1;
        while k < f.t[class].pair {
            if f.at(k) == "=" {
                let start = k + 1;
                let end = f.until(start, f.t[class].pair, &[";"]);
                let mut j = start;
                while j < end {
                    if let Some(after) = skip_closure(f, j, end) {
                        if !(f.at(j) == "function" && f.at(after) == ")" && f.at(after + 1) == "(")
                        {
                            j = after;
                            continue;
                        }
                    }
                    if let Some((_, key, op)) = this_property(f, j) {
                        if is_write(f.at(op)) {
                            if let Some(state) = properties.get_mut(key) {
                                state.changed = true
                            }
                        }
                    }
                    j += 1;
                }
                k = end + 1
            } else {
                k = f.after(k)
            }
        }
        let mut j = body + 1;
        let close = f.t[body].pair;
        while j < close {
            if let Some(after) = skip_closure(f, j, close) {
                j = after;
                continue;
            }
            let name = f.at(j);
            if f.name(j) && !f.property(j) {
                if let Some(state) = properties.get_mut(name) {
                    if matches!(f.prev(j), "const" | "let" | "var" | "catch") {
                        let parent = f.t[j].parent as usize;
                        state.shadow_end = f.after(parent);
                    } else if j >= state.shadow_end {
                        let mut end = j + 1;
                        while matches!(f.at(end), "]" | "}" | ")") {
                            end += 1
                        }
                        if is_write(f.at(end))
                            || matches!(f.prev(j), "++" | "--")
                            || matches!(f.at(j + 1), "in" | "of")
                        {
                            state.changed = true
                        }
                    }
                }
            }
            let Some((a, key, op)) = this_property(f, j) else {
                j += 1;
                continue;
            };
            j += 1;
            let Some(state) = properties.get_mut(key) else {
                continue;
            };
            if state.changed || !is_write(f.at(op)) {
                continue;
            }
            if !matches!(f.at(op), "=" | "&&=" | "||=" | "??=") {
                state.changed = true;
                continue;
            }
            let mut end = f.after(op + 1);
            while f.at(end) == "!" {
                end += 1
            }
            if f.at(end) == "as" {
                end = f.until(end + 1, close, &[";", ",", ")", "}", "]"])
            }
            let mut rhs = op + 1;
            while f.at(rhs) == "(" {
                rhs += 1
            }
            if rhs >= end
                || f.at(rhs) != key
                || rhs < state.shadow_end
                || !(matches!(f.at(rhs + 1), ")" | "!" | "as") || rhs + 1 == end)
                || !matches!(f.at(end), ";" | "," | ")" | "}" | "]") && !f.newline(end)
            {
                state.written = true;
                continue;
            }
            // A subexpression may supply a value. Only standalone statements
            // can be removed, and control-flow bodies need a replacement block.
            let mut control = matches!(f.prev(a), "else" | "do" | ":");
            if f.prev(a) == ")" {
                let group = f.t[a - 1].pair;
                control = matches!(f.prev(group), "if" | "while" | "for" | "with");
            }
            let standalone =
                (control || matches!(f.prev(a), "{" | ";" | "}")) && matches!(f.at(end), ";" | "}");
            let edit = if self.opts.suggest && standalone && !state.written {
                Some((
                    f.span(a, end + usize::from(f.at(end) == ";")),
                    if control { "{}" } else { "" },
                ))
            } else {
                None
            };
            self.emit(
                ParameterProperty,
                f.span(a, end),
                RULES[ParameterProperty as usize].3,
                edit,
            );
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

#[derive(Default)]
struct ParamState {
    changed: bool,
    written: bool,
    shadow_end: usize,
}
fn is_write(op: &str) -> bool {
    matches!(
        op,
        "=" | "&&="
            | "||="
            | "??="
            | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "&="
            | "|="
            | "^="
            | "**="
            | "<<="
            | ">>="
            | ">>>="
            | "++"
            | "--"
    )
}
fn skip_closure(f: &super::scan::File<'_>, k: usize, end: usize) -> Option<usize> {
    match f.at(k) {
        "class" | "function" if !f.property(k) => Some(f.after(f.until(k + 1, end, &["{", ";"]))),
        "=>" if f.at(k + 1) == "{" => {
            let after = f.after(k + 1);
            if f.at(after) == ")" && f.at(after + 1) == "(" {
                None
            } else {
                Some(after)
            }
        }
        "=>" => Some(f.until(k + 1, end, &[";", ",", ")", "]"])),
        _ => None,
    }
}
fn this_property<'a>(f: &super::scan::File<'a>, j: usize) -> Option<(usize, &'a str, usize)> {
    if f.at(j) != "this" {
        return None;
    }
    let mut start = j;
    let mut end = j + 1;
    while f.prev(start) == "(" && f.at(end) == ")" {
        start -= 1;
        end += 1
    }
    match f.at(end) {
        "." if f.name(end + 1) => Some((start, f.at(end + 1), end + 2)),
        "[" => {
            let close = f.t[end].pair;
            let mut a = end + 1;
            let mut b = close;
            while f.at(a) == "(" && f.after(a) == b {
                a += 1;
                b -= 1
            }
            if a + 1 != b || !matches!(f.t[a].kind, Kind::String | Kind::Text) {
                return None;
            }
            Some((start, f.at(a).trim_matches(['\'', '"', '`']), close + 1))
        }
        _ => None,
    }
}
