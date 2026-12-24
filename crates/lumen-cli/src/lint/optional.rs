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
                "=>" if i > 0
                    && f.name(i - 1)
                    && a == "{"
                    && b == "}"
                    && f.src[f.t[i + 1].end..f.t[i + 2].start].trim().is_empty() =>
                {
                    self.empty_function(i - 1, i + 1, true)
                }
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
                    let mut next = end + 1;
                    if f.ts && f.at(next) == ":" && (f.name(i.wrapping_sub(1)) || p == "=") {
                        next = f.until(next + 1, f.t.len(), &["{", "=>", ";", ",", "}", ")"])
                    }
                    let arrow = f.at(next) == "=>";
                    let body = next + usize::from(arrow);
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
                        self.empty_function(i, body, arrow)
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
                    if !self.opts.native.no_compound
                        && p == a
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
                "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "&=" | "|=" | "^=" | "<<=" | ">>="
                | ">>>="
                    if i > 0 && self.opts.native.no_compound =>
                {
                    let start = f.chain_start(i - 1);
                    let end = f.until(i + 1, f.t.len(), &[";", ",", ")", "}", "]"]);
                    self.emit(
                        AssignmentOp,
                        f.span(start, end),
                        format!("Unexpected operator assignment ({s}) shorthand."),
                        None,
                    )
                }
                "?" if i > 0 && !matches!(a, ":" | "," | ")") => {
                    let stop = f.until(i + 1, f.t.len(), &[";", ",", ")", "}", "]"]);
                    if f.until(i + 1, stop, &["?"]) < stop {
                        self.warn(NoNested, f.span(i - 1, stop))
                    }
                    if self.opts.native.no_default_assignment {
                        let start = super::constants::before(f, i);
                        let mut test = start;
                        let mut then = i + 1;
                        let mut left = i;
                        let mut right = f.until(then, stop, &[":"]);
                        while f.at(test) == "(" && f.after(test) == left {
                            test += 1;
                            left -= 1
                        }
                        while f.at(then) == "(" && f.after(then) == right {
                            then += 1;
                            right -= 1
                        }
                        if test + 1 == left
                            && then + 1 == right
                            && f.name(test)
                            && f.at(test) == f.at(then)
                            && !f.property(test)
                        {
                            self.emit(
                                NoBoolTernary,
                                f.span(start, stop),
                                "Unnecessary use of conditional expression for default assignment",
                                None,
                            )
                        }
                    }
                    if matches!(a, "true" | "false")
                        && b == ":"
                        && matches!(f.at(i + 3), "true" | "false")
                    {
                        let start = super::constants::before(f, i);
                        if start < i {
                            self.warn(NoBoolTernary, f.span(start, i + 4))
                        }
                    }
                }
                "Math" if a == "." && b == "pow" && f.at(i + 3) == "(" => {
                    let end = f.t[i + 3].pair;
                    let comma = f.until(i + 4, end, &[","]);
                    if comma + 1 < end && f.until(comma + 1, end, &[","]) == end {
                        self.warn(Exponent, f.span(i, end + 1))
                    }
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

impl Checks<'_, '_> {
    fn empty_function(&mut self, open: usize, body: usize, arrow: bool) {
        if self.level(NoEmptyFn) == 0 {
            return;
        }
        let f = self.f;
        let allow = |key: &str| self.opts.native.allow_empty.iter().any(|a| a == key);
        let mut start = open;
        let mut name = "";
        let mut kind = "function";
        let parent = f.t[open].parent as usize;
        let class = f.at(parent) == "{"
            && (f.prev(parent) == "class"
                || f.at(parent.wrapping_sub(2)) == "class"
                || f.at(parent.wrapping_sub(2)) == "extends");
        if !arrow && f.prev(start) != "function" && f.prev(start) != "*" && start > 0 {
            start -= 1;
            name = f.at(start).trim_matches(['\'', '"']);
            if f.at(start) == "]" {
                start = f.t[start].pair;
                name = f.at(start + 1).trim_matches(['\'', '"'])
            }
            if f.prev(start) == "#" {
                start -= 1;
                name = &f.src[f.span(start, open)]
            }
        }
        let generator = f.prev(start) == "*";
        if generator {
            start -= 1
        }
        let regular = f.prev(start) == "function";
        if regular {
            start -= 1
        }
        let asynchronous = f.prev(start) == "async";
        if asynchronous {
            start -= 1
        }
        if arrow || regular {
            if arrow && allow("arrowfunctions")
                || asynchronous && allow("asyncfunctions")
                || generator && allow("generatorfunctions")
                || regular && !generator && !asynchronous && allow("functions")
            {
                return;
            }
            if name.is_empty() {
                if f.prev(start) == "="
                    && start >= 2
                    && (class || matches!(f.at(start.wrapping_sub(3)), "let" | "var" | "const"))
                {
                    name = f.at(start - 2)
                }
            } else if asynchronous {
                kind = "async function"
            } else if generator {
                kind = "generator function"
            }
        } else {
            let modifier = f.prev(start);
            let (category, label) = match (modifier, name) {
                ("get", _) => ("getters", "getter"),
                ("set", _) => ("setters", "setter"),
                (_, "constructor") if class => ("constructors", "constructor"),
                ("static", _) => ("methods", "static method"),
                _ => ("methods", "method"),
            };
            if allow(category)
                || generator && allow("generatormethods")
                || asynchronous && allow("asyncmethods")
                || modifier == "override" && allow("overridemethods")
                || modifier == "private" && name == "constructor" && allow("privateconstructors")
                || modifier == "protected"
                    && name == "constructor"
                    && allow("protectedconstructors")
                || name == "constructor"
                    && (open + 1..f.t[open].pair)
                        .any(|i| matches!(f.at(i), "private" | "public" | "readonly" | "protected"))
                || allow("decoratedfunctions")
                    && (start.saturating_sub(6)..start)
                        .rev()
                        .take_while(|j| !matches!(f.at(*j), ";" | "}" | "{"))
                        .any(|j| f.at(j) == "@")
            {
                return;
            }
            if class {
                kind = label
            } else {
                name = ""
            }
        }
        let msg = if name.is_empty() {
            "Unexpected empty function".to_string()
        } else {
            format!("Unexpected empty {kind} `{name}`")
        };
        self.emit(
            NoEmptyFn,
            f.span(body, body + 2),
            msg,
            self.opts
                .suggest
                .then_some((f.t[body].end..f.t[body + 1].start, " /* empty */ ")),
        )
    }
}
