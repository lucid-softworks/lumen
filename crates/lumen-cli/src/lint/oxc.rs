//! Optional Oxc restrictions and suspicious expressions.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::{File, Kind},
    scope::Index,
};
use std::collections::HashSet;

fn approximate(number: &str) -> Option<&'static str> {
    use std::f64::consts::*;
    let n = number.replace('_', "").parse::<f64>().ok()?;
    if !(0.43..3.15).contains(&n) {
        return None;
    }
    let text = n.to_string();
    if text.len() < 5 {
        return None;
    }
    for (constant, name) in [
        (PI, "PI"),
        (E, "E"),
        (SQRT_2, "SQRT2"),
        (FRAC_1_SQRT_2, "SQRT1_2"),
        (LN_2, "LN2"),
        (LN_10, "LN10"),
        (LOG2_E, "LOG2E"),
        (LOG10_E, "LOG10E"),
    ] {
        if constant.to_string().starts_with(&text)
            || format!("{constant:.*}", text.len() - 2) == text
        {
            return Some(name);
        }
    }
    None
}

fn non_numeric(f: &File<'_>, mut i: usize, mut end: usize) -> bool {
    let mut wrapped = false;
    while f.at(i) == "(" && f.after(i) == end {
        wrapped = true;
        i += 1;
        end -= 1
    }
    if i >= end {
        return false;
    }
    if f.until(i, end, &["+", "-"]) < end {
        let mut part = i;
        let mut text = false;
        while part < end {
            let next = f.until(f.after(part), end, &["+", "-"]);
            let string = (next == part + 1 && f.t[part].kind == Kind::String)
                || f.at(part) == "typeof"
                || f.at(part) == "(" && f.after(part) == next && non_numeric(f, part, next);
            if part == i {
                text = string
            } else if f.prev(part) == "+" {
                text |= string
            } else {
                text = false
            }
            part = next + 1;
        }
        return text;
    }
    if f.at(i) == "typeof" || f.t[i].kind == Kind::String && end == i + 1 {
        return true;
    }
    if wrapped {
        return false;
    }
    if matches!(
        f.at(i),
        "true" | "false" | "!" | "{" | "[" | "function" | "new"
    ) {
        return true;
    }
    if f.name(i) {
        return matches!(f.at(i + 1), "." | "[" | "(" | "?." | "=>");
    }
    f.t[i].kind == Kind::Text || f.t[i].kind == Kind::Regex
}

impl Checks<'_, '_> {
    pub(super) fn oxc_checks(&mut self, ix: &Index<'_>) {
        let f = self.f;
        let mut chains = HashSet::new();
        let mut exports = HashSet::new();
        if self.level(ExportThis) > 0 {
            for i in 0..f.t.len() {
                if f.at(i) == "export" && f.at(i + 1) == "{" && f.at(f.after(i + 1)) != "from" {
                    let mut j = i + 2;
                    let end = f.t[i + 1].pair;
                    while j < end {
                        exports.insert(f.at(j));
                        j = f.until(j, end, &[","]) + 1
                    }
                }
            }
        }
        for (i, t) in f.t.iter().enumerate() {
            let s = f.at(i);
            let a = f.at(i + 1);
            let p = f.prev(i);
            if t.kind == Kind::Number && self.level(ApproxConstant) > 0 {
                if let Some(key) = approximate(s) {
                    let count = self.out.len();
                    self.emit(
                        ApproxConstant,
                        t.range(),
                        format!("Approximate value of `{key}` found."),
                        None,
                    );
                    if self.opts.suggest
                        && self.out.len() > count
                        && ix.definition(i, "Math").is_none()
                    {
                        self.out[count].fix = Some((t.range(), format!("Math.{key}")))
                    }
                }
            }
            match s {
                "async"
                    if !f.property(i)
                        && !f.newline(i + 1)
                        && (a == "function"
                            || a == "(" && f.at(f.after(i + 1)) == "=>"
                            || f.name(i + 1) && matches!(f.at(i + 2), "(" | "=>")
                            || matches!(a, "*" | "#" | "[" | "<")) =>
                {
                    self.one(NoAsync, i)
                }
                "const" if f.ts && a == "enum" => {
                    let edit = t.start..f.t[i + 1].start;
                    let clean = !f.src[edit.clone()].contains('/');
                    self.emit(
                        ConstEnum,
                        t.range(),
                        RULES[ConstEnum as usize].3,
                        clean.then_some((edit, "")),
                    )
                }
                "?." if i > 0 && self.level(NoChaining) > 0 => {
                    let start = f.chain_start(i - 1);
                    if !chains.insert(start) {
                        continue;
                    }
                    let mut end = f.chain_end(start);
                    if f.ts {
                        let angle = end + usize::from(f.at(end) == "?.");
                        if f.at(angle) == "<" {
                            let close = f.until(angle + 1, f.t.len(), &[">", ";", "}"]);
                            if f.at(close) == ">" && f.at(close + 1) == "(" {
                                end = f.after(close + 1)
                            }
                        }
                    }
                    self.warn(NoChaining, f.span(start, end))
                }
                "..." if f.at(t.parent as usize) == "{" => {
                    let parent = t.parent as usize;
                    let after = f.after(parent);
                    let rest = matches!(f.prev(parent), "let" | "var" | "const")
                        || matches!(f.at(after), "=" | "in" | "of")
                        || f.at(f.t[parent].parent as usize) == "("
                            && matches!(f.at(f.after(f.t[parent].parent as usize)), "{" | "=>");
                    let (kind, msg) = if rest {
                        ("rest", &self.opts.native.rest_message)
                    } else {
                        ("spread", &self.opts.native.spread_message)
                    };
                    let end = f.until(i + 1, f.t[parent].pair, &[","]);
                    self.emit(
                        RestProperties,
                        f.span(i, end),
                        format!("object {kind} property are not allowed. {msg}"),
                        None,
                    )
                }
                "function" if t.parent == u32::MAX && self.level(ExportThis) > 0 => {
                    let name = i + 1 + usize::from(a == "*");
                    let mut decl = i;
                    while matches!(f.prev(decl), "async" | "default") {
                        decl -= 1
                    }
                    if f.prev(decl) == "export"
                        || exports.contains(f.at(name))
                        || f.prev(decl) == "=" && exports.contains(f.at(decl.wrapping_sub(2)))
                    {
                        let params = name + usize::from(f.name(name));
                        if f.at(params) == "(" && f.at(f.after(params)) == "{" {
                            self.export_body(f.after(params))
                        }
                    }
                }
                "|" | "&" | "|=" if i > 0 && self.level(BadBitwise) > 0 => {
                    if s != "|="
                        && (!f.name(i - 1)
                            || f.property(i - 1)
                            || !matches!(
                                f.at(i.wrapping_sub(2)),
                                "" | "="
                                    | "("
                                    | "{"
                                    | ";"
                                    | "return"
                                    | ","
                                    | "=>"
                                    | "?"
                                    | ":"
                                    | "&&"
                                    | "||"
                            ))
                    {
                        continue;
                    }
                    let start = f.chain_start(i - 1);
                    let end = f.until(
                        i + 1,
                        f.t.len(),
                        &[";", ",", "}", ")", "]", "?", "&&", "||", ":", "|"],
                    );
                    let bad = if s == "&" {
                        p == a
                            && (f.member(i + 2).is_some_and(|(_, j)| j == end)
                                || f.at(i + 2) == "[" && f.after(i + 2) == end)
                    } else {
                        non_numeric(f, i + 1, end)
                    };
                    if bad {
                        let replace = match s {
                            "&" => "&&",
                            "|" => "||",
                            _ => "||=",
                        };
                        self.emit(
                            BadBitwise,
                            f.span(start, end),
                            RULES[BadBitwise as usize].3,
                            self.opts.suggest.then_some((t.range(), replace)),
                        )
                    }
                }
                _ => {}
            }
            if self.level(Misrefactored) > 0
                && i > 0
                && matches!(
                    s,
                    "+=" | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "**="
                        | "&="
                        | "|="
                        | "^="
                        | "<<="
                        | ">>="
                        | ">>>="
                )
            {
                let op = &s[..s.len() - 1];
                let start = f.chain_start(i - 1);
                let end = f.until(
                    i + 1,
                    f.t.len(),
                    &[";", ",", "}", ")", "]", "?", "&&", "||", ":"],
                );
                let left = &f.src[f.span(start, i)];
                let split = f.until(i + 1, end, &[op]);
                if split <= i + 1 || split + 1 >= end {
                    continue;
                }
                let same = |mut a, mut b| {
                    while f.at(a) == "(" && f.after(a) == b {
                        a += 1;
                        b -= 1
                    }
                    if f.ts {
                        b = f.until(a, b, &["as", "satisfies"])
                    }
                    a < b && left == &f.src[f.span(a, b)]
                };
                let same_left = same(i + 1, split);
                let same_right = matches!(op, "+" | "*" | "|" | "&" | "^") && same(split + 1, end);
                for (same, edit) in [
                    (same_left, f.t[i + 1].start..f.t[split + 1].start),
                    (same_right, f.t[split - 1].end..f.t[end - 1].end),
                ] {
                    if same {
                        let safe = self.opts.suggest
                            && (!same_left || edit.start == f.t[i + 1].start)
                            && f.name(start)
                            && start + 1 == i
                            && !f.src[edit.clone()].contains("//")
                            && !f.src[edit.clone()].contains("/*");
                        self.emit(
                            Misrefactored,
                            f.span(start, end),
                            RULES[Misrefactored as usize].3,
                            safe.then_some((edit, "")),
                        )
                    }
                }
            }
        }
    }

    fn export_body(&mut self, body: usize) {
        let f = self.f;
        let mut j = body + 1;
        while j < f.t[body].pair {
            if f.at(j) == "class" {
                let open = f.until(j + 1, f.t[body].pair, &["{", ";"]);
                if f.at(open) == "{" {
                    let mut k = open + 1;
                    while k < f.t[open].pair {
                        if f.at(k) == "[" && matches!(f.prev(k), "static" | "{" | ";" | "}") {
                            for v in k + 1..f.t[k].pair {
                                if f.at(v) == "this" && !f.property(v) {
                                    self.one(ExportThis, v)
                                }
                            }
                        }
                        k = f.after(k);
                    }
                    j = f.after(open);
                    continue;
                }
            }
            if f.at(j) == "{"
                && f.prev(j) == ")"
                && !matches!(
                    f.prev(f.t[j - 1].pair),
                    "if" | "switch" | "catch" | "while" | "for" | "with"
                )
            {
                j = f.after(j);
                continue;
            }
            if f.at(j) == "this" && !f.property(j) {
                self.one(ExportThis, j)
            }
            j += 1
        }
    }
}
