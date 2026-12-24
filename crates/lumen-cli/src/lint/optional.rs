//! Optional ESLint checks. Avoid this traversal for projects using defaults.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::Kind,
};
use std::collections::HashMap;
impl Checks<'_, '_> {
    pub(super) fn optional(&mut self) {
        let f = self.f;
        let mut imports = HashMap::new();
        let mut constructors = Vec::new();
        for (i, t) in f.t.iter().enumerate() {
            let s = f.at(i);
            let p = f.prev(i);
            let a = f.at(i + 1);
            let b = f.at(i + 2);
            let parent = t.parent as usize;
            if t.kind == Kind::String {
                if s.get(1..12)
                    .is_some_and(|x| x.eq_ignore_ascii_case("javascript:"))
                {
                    self.one(NoScriptUrl, i)
                }
                if p == "+"
                    && i >= 2
                    && f.t[i - 2].kind == Kind::String
                    && !f.newline(i)
                    && !f.newline(i - 1)
                {
                    self.warn(NoConcat, f.span(i - 2, i + 1))
                }
                continue;
            }
            if !matches!(t.kind, Kind::Op | Kind::Name) || matches!(p, "." | "?.") && s != "(" {
                continue;
            }
            match s {
                "continue" if a != ":" => self.one(NoContinue, i),
                "==" | "!=" if i > 0 && (p == "null" || a == "null") => {
                    self.warn(NoEqNull, f.span(i - 1, i + 2))
                }
                "new" if matches!(p, "" | ";" | "{" | "}") && f.name(i + 1) => {
                    let mut j = i + 2;
                    while f.at(j) == "." && f.name(j + 1) {
                        j += 2
                    }
                    if matches!(f.at(j), ";" | "}" | "")
                        || f.at(j) == "(" && matches!(f.at(f.after(j)), ";" | "}" | "")
                    {
                        self.warn(NoNew, f.span(i, j))
                    }
                }
                "import" if !matches!(a, "(" | ".") => {
                    let from = if f.t.get(i + 1).is_some_and(|t| t.kind == Kind::String) {
                        i + 1
                    } else {
                        f.until(i + 1, f.t.len(), &["from", ";"]) + 1
                    };
                    if f.t.get(from).is_some_and(|t| t.kind == Kind::String) {
                        let name = f.at(from).trim_matches(['\'', '"']);
                        if let Some(&first) = imports.get(name) {
                            self.pair(
                                NoDuplicateImports,
                                f.t[from].range(),
                                f.span(first, first + 1),
                                format!("'{name}' import is duplicated"),
                            )
                        } else {
                            imports.insert(name, from);
                        }
                    }
                }
                "switch" if a == "(" && f.at(f.after(i + 1)) == "{" => {
                    let open = f.after(i + 1);
                    let end = f.t[open].pair;
                    let mut j = open + 1;
                    let mut default = None;
                    let mut cases = false;
                    while j < end {
                        if f.at(j) == "default" && f.at(j + 1) == ":" {
                            default = Some(j)
                        }
                        if f.at(j) == "case" {
                            cases = true;
                            if let Some(index) = default {
                                self.one(DefaultLast, index);
                                break;
                            }
                        }
                        j = f.after(j)
                    }
                    if cases
                        && default.is_none()
                        && !f.src[f.span(open, end)]
                            .to_ascii_lowercase()
                            .contains("no default")
                    {
                        self.warn(DefaultCase, f.span(i, end + 1))
                    }
                }
                "(" if !matches!(
                    p,
                    "if" | "switch" | "catch" | "while" | "with" | "for" | "extends"
                ) =>
                {
                    let end = t.pair;
                    let arrow = f.at(end + 1) == "=>";
                    let body = end + 1 + usize::from(arrow);
                    if !arrow && f.at(body) != "{" {
                        continue;
                    }
                    if p == "constructor" && f.at(body) == "{" {
                        constructors.push(body)
                    }
                    let name = if arrow && p == "=" && i >= 2 {
                        f.at(i - 2)
                    } else if !arrow && p != "function" && i > 0 && f.name(i - 1) {
                        p
                    } else {
                        ""
                    };
                    if f.at(body) == "{"
                        && f.at(body + 1) == "}"
                        && f.src[f.t[body].end..f.t[body + 1].start].trim().is_empty()
                    {
                        let message = if name.is_empty() {
                            "Unexpected empty function".to_owned()
                        } else {
                            format!("Unexpected empty function `{name}`")
                        };
                        self.emit(NoEmptyFn, f.span(body, body + 2), message, None)
                    }
                    let mut j = i + 1;
                    let mut count = 0;
                    let mut defaults = Vec::new();
                    while j < end {
                        let stop = f.until(j, end, &[","]);
                        if f.until(j, stop, &["="]) < stop {
                            defaults.push(f.span(j, stop))
                        } else if f.at(j) != "..." {
                            for range in defaults.drain(..) {
                                self.warn(DefaultParam, range)
                            }
                        }
                        count += 1;
                        j = stop + 1;
                    }
                    let max = self.opts.native.max_params.unwrap_or(3);
                    if count > max {
                        let who = if arrow {
                            "Arrow function".to_owned()
                        } else if name.is_empty() {
                            "Function".to_owned()
                        } else {
                            format!("Function '{name}'")
                        };
                        self.emit(MaxParams,f.span(i,end+1),format!("{who} has too many parameters ({count}). Maximum allowed is {max}."),None)
                    }
                }
                "return" if a != ":" => {
                    if constructors.contains(&parent)
                        && !matches!(a, ";" | "}" | "")
                        && !f.newline(i + 1)
                    {
                        let end = f.until(i + 1, f.t[parent].pair, &[";"]);
                        self.warn(
                            ConstructorReturn,
                            f.span(i, end + usize::from(f.at(end) == ";")),
                        )
                    }
                    if matches!(a, "}" | ";")
                        && (a == "}" || b == "}")
                        && f.at(parent) == "{"
                        && matches!(f.prev(parent), ")" | "=>")
                        && !matches!(p, ")" | "else")
                    {
                        let head = if f.prev(parent) == ")" {
                            f.prev(f.t[parent - 1].pair)
                        } else {
                            ""
                        };
                        if !matches!(head, "if" | "while" | "for" | "switch" | "catch" | "with") {
                            let span = f.span(i, i + 1 + usize::from(a == ";"));
                            self.emit(
                                NoReturn,
                                span.clone(),
                                RULES[NoReturn as usize].3,
                                Some((span, "")),
                            )
                        }
                    }
                }
                "else" if p == "}" && !a.is_empty() && a != "if" => {
                    let open = f.t[i - 1].pair;
                    if f.prev(open) == ")" && f.prev(f.t[open - 1].pair) == "if" {
                        let r = f.until(open + 1, i - 1, &["return"]);
                        if r < i - 1 && matches!(f.prev(r), "{" | ";" | "}") {
                            let stop = f.until(r + 1, i - 1, &[";"]);
                            self.pair(
                                NoElse,
                                f.span(r, stop + usize::from(f.at(stop) == ";")),
                                f.t[i - 1].end..f.t[i + 1].start,
                                RULES[NoElse as usize].3,
                            )
                        }
                    }
                }
                "=" if i >= 1 => {
                    if b == "=" && f.name(i + 1) {
                        let end = f.until(i + 3, f.t.len(), &[";", ",", ")", "}", "]"]);
                        self.warn(NoMultiAssign, f.span(i + 1, end))
                    }
                    if p == a
                        && f.name(i - 1)
                        && matches!(
                            b,
                            "+" | "-"
                                | "*"
                                | "/"
                                | "%"
                                | "**"
                                | "&"
                                | "|"
                                | "^"
                                | "<<"
                                | ">>"
                                | ">>>"
                        )
                        && !matches!(f.at(i.wrapping_sub(2)), "." | "let" | "var" | "const")
                    {
                        let end = f.until(i + 3, f.t.len(), &[";", ",", ")", "}", "]"]);
                        self.emit(
                            AssignmentOp,
                            f.span(i - 1, end),
                            format!(
                                "Assignment (=) can be replaced with operator assignment ({b}=)."
                            ),
                            None,
                        )
                    }
                }
                ":" if p == a
                    && i > 0
                    && f.name(i - 1)
                    && matches!(b, "," | "}")
                    && f.at(parent) == "{"
                    && matches!(f.prev(parent), "=" | "(" | "," | "return" | "[" | ":")
                    && f.at(f.after(parent)) != "="
                    && p != "__proto__" =>
                {
                    let span = f.span(i - 1, i + 2);
                    let edit = f.t[i - 1].end..f.t[i + 1].end;
                    self.emit(
                        Shorthand,
                        span,
                        RULES[Shorthand as usize].3,
                        (!f.src[edit.clone()].contains('/')).then_some((edit, "")),
                    )
                }
                "?" if !f.ts && i > 0 => {
                    let stop = f.until(i + 1, f.t.len(), &[";", ",", ")", "}", "]"]);
                    if f.until(i + 1, stop, &["?"]) < stop {
                        self.warn(NoNested, f.span(i - 1, stop))
                    }
                    if matches!(a, "true" | "false")
                        && b == ":"
                        && matches!(f.at(i + 3), "true" | "false")
                    {
                        self.warn(NoBoolTernary, f.span(i - 1, i + 4))
                    }
                }
                "Math" if a == "." && b == "pow" && f.at(i + 3) == "(" => {
                    let end = f.t[i + 3].pair;
                    let comma = f.until(i + 4, end, &[","]);
                    if comma + 1 < end && f.until(comma + 1, end, &[","]) == end {
                        self.warn(Exponent, f.span(i, end + 1))
                    }
                }
                "parseInt"
                    if a == "("
                        && f.t[i + 1].pair > i + 2
                        && f.until(i + 2, f.t[i + 1].pair, &[","]) == f.t[i + 1].pair =>
                {
                    self.warn(Radix, f.span(i, f.after(i + 1)))
                }
                "." if i > 0
                    && matches!(
                        a,
                        "hasOwnProperty" | "isPrototypeOf" | "propertyIsEnumerable"
                    )
                    && b == "(" =>
                {
                    self.emit(
                        NoPrototypeCalls,
                        f.span(i - 1, i + 2),
                        format!("do not access Object.prototype method \"{a}\" from target object"),
                        None,
                    )
                }
                _ => {}
            }
        }
    }
}
