//! Structural checks that look past a single operator or declaration.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::Kind,
};
use std::collections::{HashMap, HashSet};

impl Checks<'_, '_> {
    pub(super) fn additional(&mut self, i: usize, s: &str, a: &str, b: &str, p: &str) {
        let f = self.f;
        let t = f.t[i];
        if i != 0 && f.t[i - 1].end < t.start {
            let gap = &f.src[f.t[i - 1].end..t.start];
            if !gap.is_ascii() && !gap.contains('/') {
                for (n, c) in gap.char_indices() {
                    if !c.is_ascii() && c.is_whitespace() {
                        let start = f.t[i - 1].end + n;
                        self.warn(Irregular, start..start + c.len_utf8())
                    }
                }
            }
        }
        if t.kind == Kind::Number && s.len() >= 16 && s.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(value) = s.parse::<u128>() {
                if value as f64 as u128 != value {
                    self.one(Precision, i)
                }
            }
        }
        if !matches!(t.kind, Kind::Op | Kind::Name) {
            return;
        }
        if f.at(t.parent as usize) != "("
            && matches!(p, ";" | "{" | "")
            && f.at(i + 3) == ";"
            && matches!(
                a,
                "." | "+" | "-" | "*" | "/" | "===" | "!==" | "==" | "!=" | "<" | ">"
            )
            && f.name(i)
            && !matches!(
                s,
                "return" | "throw" | "yield" | "case" | "typeof" | "void" | "await"
            )
            && f.t
                .get(i + 2)
                .is_some_and(|tok| matches!(tok.kind, Kind::Name | Kind::Number | Kind::String))
        {
            self.warn(UnusedExpression, f.span(i, i + 4))
        }
        if matches!(s, "&&" | "||") {
            self.comparisons(i)
        }
        match s {
            "class" if !f.property(i) => {
                let start = i + 1 + usize::from(f.name(i + 1) && a != "extends");
                let end = f.until(start, f.t.len(), &["{", ";", "}"]);
                if f.at(end) == "{" {
                    self.class_body(end, f.at(start) == "extends" && f.at(start + 1) != "null")
                }
            }
            "set" if f.name(i + 1) && b == "(" && f.at(f.after(i + 2)) == "{" => {
                let body = f.after(i + 2);
                self.abrupt(body, true)
            }
            "finally" if a == "{" => self.abrupt(i + 1, false),
            "==" | "===" | "!=" | "!==" if i > 0 => {
                if matches!(a, "{" | "[") && matches!(s, "===" | "!==") {
                    let span = f.span(i - 1, f.after(i + 1));
                    self.warn(ConstantBinary, span.clone());
                    self.emit(
                        ObjectComparison,
                        span,
                        if a == "{" {
                            "Unexpected object literal comparison."
                        } else {
                            "Unexpected array literal comparison."
                        },
                        None,
                    )
                }
                if p == ")"
                    && f.prev(f.t[i - 1].pair) == "charAt"
                    && f.t[i - 1].pair >= 3
                    && f.t.get(i + 1).is_some_and(|x| x.kind == Kind::String)
                    && a.len() > 3
                    && !a.contains('\\')
                {
                    self.pair(
                        CharAt,
                        f.span(f.t[i - 1].pair - 3, i),
                        f.t[i + 1].range(),
                        RULES[CharAt as usize].3,
                    )
                }
            }
            "&&" | "||"
                if (s == "&&" && p == "false" || s == "||" && p == "true")
                    && !a.is_empty()
                    && matches!(f.at(i.wrapping_sub(2)), "(" | ";" | "return" | "=") =>
            {
                let end = f.until(i + 1, f.t.len(), &[";", ")", ",", "}"]);
                self.emit(ConstantBinary,f.span(i-1,end),format!("Unexpected constant truthiness on the left-hand side of a \"{s}\" expression"),None);
                if matches!(f.at(i.wrapping_sub(3)), "if" | "while") {
                    self.warn(Condition, f.span(i - 1, end))
                }
            }
            "<" | "<=" | ">" | ">="
                if !f.ts
                    && i > 0
                    && matches!(b, "<" | "<=" | ">" | ">=")
                    && !f.at(i + 3).is_empty() =>
            {
                self.pair(
                    Sequence,
                    f.span(i - 1, i + 2),
                    f.t[i + 3].range(),
                    RULES[Sequence as usize].3,
                );
                if f.at(t.parent as usize) != "("
                    && f.at(i + 4) == ";"
                    && matches!(f.at(i.wrapping_sub(2)), ";" | "{" | "")
                {
                    self.warn(UnusedExpression, f.span(i - 1, i + 5))
                }
            }
            "(" if matches!(f.at(t.pair + 1), "." | "[" | "(")
                && f.at(t.pair.wrapping_sub(2)) == "?."
                && f.until(i + 1, t.pair, &["||", "??", "?", ","]) == t.pair =>
            {
                self.warn(Optional, f.span(i + 1, t.pair))
            }
            "arguments"
                if a == "."
                    && f.at(i + 3) == "("
                    && matches!(
                        b,
                        "map"
                            | "filter"
                            | "forEach"
                            | "reduce"
                            | "push"
                            | "pop"
                            | "find"
                            | "some"
                            | "every"
                            | "slice"
                            | "join"
                            | "includes"
                            | "sort"
                            | "indexOf"
                    ) =>
            {
                self.warn(ArrayArguments, f.span(i, i + 3))
            }
            "matchAll" | "replaceAll"
                if p == "."
                    && a == "("
                    && f.t.get(i + 2).is_some_and(|tok| tok.kind == Kind::Regex)
                    && !b.rsplit('/').next().unwrap().contains('g') =>
            {
                let r = if s == "matchAll" {
                    MatchAll
                } else {
                    ReplaceAll
                };
                self.pair(r,t.range(),f.t[i+2].range(),format!("Global flag (g) is missing in the regular expression supplied to the `{s}` method."))
            }
            "toString" | "toFixed" | "toExponential" | "toPrecision"
                if p == "." && i >= 2 && a == "(" =>
            {
                let close = f.t[i + 1].pair;
                if close == i + 3 || close == i + 4 {
                    let arg = &f.src[f.span(i + 2, close)];
                    if let Ok(n) = arg.parse::<i32>() {
                        let valid = match s {
                            "toString" => 2..=36,
                            "toPrecision" => 1..=100,
                            _ => 0..=100,
                        };
                        if !valid.contains(&n) {
                            self.warn(PrecisionArg, f.span(i - 2, close + 1))
                        }
                    }
                }
            }
            "Math"
                if a == "."
                    && matches!(b, "min" | "max")
                    && f.at(i + 3) == "("
                    && f.at(i + 5) == ","
                    && f.at(i + 6) == "Math"
                    && f.at(i + 7) == "."
                    && f.at(i + 9) == "("
                    && f.at(i + 11) == "," =>
            {
                if let (Ok(x), Ok(y)) = (f.at(i + 4).parse::<f64>(), f.at(i + 10).parse::<f64>()) {
                    if (b == "min" && f.at(i + 8) == "max" && x < y
                        || b == "max" && f.at(i + 8) == "min" && x > y)
                        && f.after(i + 9) == f.t[i + 3].pair
                    {
                        self.warn(MinMax, f.span(i, f.after(i + 3)))
                    }
                }
            }
            "fetch" | "Request"
                if a == "("
                    && (!f.property(i)
                        || p == "."
                            && matches!(f.at(i.wrapping_sub(2)), "window" | "globalThis")) =>
            {
                let end = f.t[i + 1].pair;
                let opts = f.until(i + 2, end, &[","]) + 1;
                if opts < end && f.at(opts) == "{" {
                    self.fetch_options(opts)
                }
            }
            "removeEventListener" if a == "(" => {
                let end = f.t[i + 1].pair;
                let start = f.until(i + 2, end, &[","]) + 1;
                if start < end && (f.at(start) == "function" || f.at(f.after(start)) == "=>") {
                    self.pair(
                        InvalidRemove,
                        t.range(),
                        f.span(start, f.until(start, end, &[","])),
                        RULES[InvalidRemove as usize].3,
                    )
                }
            }
            "await"
                if !f.property(i)
                    && matches!(b, "," | ";" | "}" | ")" | "")
                    && (matches!(a, "true" | "false" | "null")
                        || f.t
                            .get(i + 1)
                            .is_some_and(|v| matches!(v.kind, Kind::Number | Kind::String))) =>
            {
                self.one(UnnecessaryAwait, i)
            }
            "Promise"
                if a == "."
                    && matches!(b, "all" | "race" | "any" | "allSettled")
                    && f.at(i + 3) == "("
                    && f.at(i + 4) == "[" =>
            {
                let end = f.t[i + 4].pair;
                let mut k = i + 5;
                while k < end {
                    if f.at(k) == "await" && matches!(f.prev(k), "[" | ",") {
                        self.emit(
                            AwaitPromise,
                            f.t[k].range(),
                            format!("Promise in `Promise.{b}()` should not be awaited."),
                            None,
                        )
                    }
                    k = f.after(k);
                }
                if end > i + 5 && f.at(i + 5) != "..." && f.until(i + 5, end, &[","]) == end {
                    self.emit(
                        SinglePromise,
                        f.t[i + 2].range(),
                        format!(
                            "Wrapping single-element array with `Promise.{b}()` is unnecessary."
                        ),
                        None,
                    )
                }
            }
            "[" if a == "..."
                && b == "new"
                && f.at(i + 3) == "Set"
                && f.at(i + 4) == "("
                && f.after(i + 4) == t.pair
                && f.at(t.pair + 1) == "."
                && f.at(t.pair + 2) == "length" =>
            {
                self.one(SetSize, t.pair + 2)
            }
            "enum" if f.ts && b == "{" => {
                let mut values = HashMap::new();
                let end = f.t[i + 2].pair;
                let mut j = i + 3;
                while j < end {
                    if f.at(j + 1) == "="
                        && matches!(f.at(j + 3), "," | "}")
                        && f.t
                            .get(j + 2)
                            .is_some_and(|v| matches!(v.kind, Kind::String | Kind::Number))
                    {
                        let value = f.at(j + 2);
                        if let Some(prev) = values.insert(value, f.t[j + 2].range()) {
                            self.pair(
                                EnumDup,
                                prev,
                                f.t[j + 2].range(),
                                format!("Duplicate enum value `{value}`"),
                            )
                        }
                    }
                    j = f.until(j, end, &[","]) + 1
                }
            }
            "as" if f.ts
                && p == a
                && !a.is_empty()
                && (matches!(a, "true" | "false")
                    || matches!(f.t[i + 1].kind, Kind::Number | Kind::String)) =>
            {
                self.emit(
                    AsConst,
                    f.t[i + 1].range(),
                    RULES[AsConst as usize].3,
                    Some((f.t[i + 1].range(), "const")),
                )
            }
            "!" if f.ts && i >= 3 && f.at(i - 2) == "?." => self.pair(
                AssertChain,
                f.span(i - 3, i),
                t.range(),
                RULES[AssertChain as usize].3,
            ),
            _ => {}
        }
    }

    fn fetch_options(&mut self, open: usize) {
        let f = self.f;
        let mut method = "GET";
        let mut body = None;
        let mut j = open + 1;
        while j < f.t[open].pair {
            let key = f.at(j).trim_matches(['\'', '"']);
            if key == "..." {
                method = ""
            }
            if key == "method" {
                method = if f.at(j + 1) == ":" && matches!(f.at(j + 3), "," | "}") {
                    f.at(j + 2).trim_matches(['\'', '"'])
                } else {
                    ""
                }
            }
            if key == "body" && !matches!(f.at(j + 2), "null" | "undefined") {
                body = Some(j)
            }
            j = f.until(j, f.t[open].pair, &[","]) + 1
        }
        if let Some(k) = body {
            if method.eq_ignore_ascii_case("get") || method.eq_ignore_ascii_case("head") {
                self.emit(
                    InvalidFetch,
                    f.t[k].range(),
                    format!(
                        "\"body\" is not allowed when method is \"{}\"",
                        method.to_ascii_uppercase()
                    ),
                    None,
                )
            }
        }
    }
    fn abrupt(&mut self, open: usize, setter: bool) {
        let f = self.f;
        let end = f.t[open].pair;
        let mut j = open + 1;
        while j < end {
            let s = f.at(j);
            if (s == "return" || !setter && matches!(s, "throw" | "continue" | "break"))
                && (!setter || !f.newline(j + 1) && !matches!(f.at(j + 1), ";" | "}"))
            {
                let last = f.until(j + 1, end, &[";"]);
                self.warn(
                    if setter { Setter } else { Finally },
                    f.span(j, (last + 1).min(end)),
                )
            }
            if s == "{" && matches!(f.prev(j), "else" | "try" | "finally" | "{") {
                self.abrupt(j, setter)
            }
            j = f.after(j)
        }
    }
    fn class_body(&mut self, open: usize, extends: bool) {
        let f = self.f;
        let end = f.t[open].pair;
        let mut j = open + 1;
        let mut methods = HashMap::new();
        let mut used = HashSet::new();
        let mut private = Vec::new();
        for k in j..end {
            if f.at(k) == "#" && matches!(f.prev(k), "." | "?.") {
                used.insert(f.at(k + 1));
            }
        }
        while j < end {
            let start = j;
            let is_static = f.at(j) == "static" && f.at(j + 1) != "(";
            if is_static {
                j += 1
            }
            if matches!(f.at(j), "async" | "get" | "set") && f.name(j + 1) {
                j += 1
            }
            if f.at(j) == "*" {
                j += 1
            }
            let is_private = f.at(j) == "#";
            if is_private {
                private.push(j);
                j += 1
            }
            if j >= end {
                break;
            }
            let name = f.at(j);
            if f.at(j + 1) == "(" && f.at(f.after(j + 1)) == "{" {
                let body = f.after(j + 1);
                if name == "constructor" && extends {
                    let mut called = false;
                    let mut early = false;
                    let mut returns = false;
                    for k in body + 1..f.t[body].pair {
                        if f.at(k) == "super" && f.at(k + 1) == "(" {
                            called = true
                        }
                        if f.at(k) == "return" && !matches!(f.at(k + 1), ";" | "}") {
                            returns = true
                        }
                        if !called && matches!(f.at(k), "this" | "super") {
                            early = true
                        }
                    }
                    if !called && !returns {
                        self.warn(CtorSuper, f.span(start, f.after(body)))
                    }
                    if early {
                        self.warn(SuperOrder, f.span(start, f.after(body)))
                    }
                }
                let accessor = if matches!(f.prev(j), "get" | "set") {
                    f.prev(j)
                } else {
                    ""
                };
                if let Some(first) =
                    methods.insert((name, is_static, is_private, accessor), f.t[j].range())
                {
                    self.pair(
                        ClassDuplicate,
                        first,
                        f.t[j].range(),
                        format!("Duplicate class member: \"{name}\""),
                    )
                }
                j = f.after(body)
            } else {
                j = f.after(j);
                while j < end && f.at(j) != ";" && !f.newline(j) {
                    j = f.after(j)
                }
                if f.at(j) == ";" {
                    j += 1
                }
            }
        }
        for k in private {
            let name = f.at(k + 1);
            if !used.contains(name) {
                self.emit(
                    UnusedField,
                    f.span(k, k + 2),
                    format!("'{name}' is defined but never used."),
                    None,
                )
            }
        }
    }
}
