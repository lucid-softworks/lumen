//! Opt-in Promise checks. Keep argument lists and callbacks as token ranges
//! so diagnostics and edits refer to the unmodified source.
use super::{
    rules::{Checks, Rule::*},
    scan::File,
    scope::Index,
    Result,
};
use std::ops::Range;

fn static_method(key: &str) -> bool {
    matches!(
        key,
        "resolve" | "reject" | "all" | "allSettled" | "any" | "race" | "withResolvers" | "try"
    )
}

fn handler(key: &str) -> bool {
    matches!(key, "then" | "catch")
}

struct Function {
    start: usize,
    end: usize,
    params: Range<usize>,
    body: usize,
}
impl Function {
    fn parse(f: &File<'_>, start: usize, end: usize) -> Option<Self> {
        // A bound function still runs as the handler.
        if f.at(start) == "("
            && matches!(f.member(f.after(start)), Some(("bind", _)))
            && f.at(start + 1) == "function"
        {
            return Self::parse(f, start + 1, f.t[start].pair);
        }
        let mut i = start + usize::from(f.at(start) == "async" && f.at(start + 1) != "=>");
        let regular = f.at(i) == "function";
        if regular {
            i += 1;
            i += usize::from(f.at(i) == "*");
            i += usize::from(f.name(i));
        }
        let params = if f.at(i) == "(" {
            i + 1..f.t[i].pair
        } else if f.name(i) && !regular {
            i..i + 1
        } else {
            return None;
        };
        let mut body = f.after(i);
        if f.ts && f.at(body) == ":" {
            body = f.until(body + 1, end, &["=>", "{"])
        }
        if !regular {
            if f.at(body) != "=>" {
                return None;
            }
            body += 1
        }
        if body >= end {
            return None;
        }
        Some(Self {
            start,
            end,
            params,
            body,
        })
    }
}

fn arguments(f: &File<'_>, open: usize) -> Vec<Range<usize>> {
    let mut args = vec![];
    let mut i = open + 1;
    let end = f.t[open].pair;
    while i < end {
        let j = f.until(i, end, &[","]);
        args.push(i..j);
        i = j + 1;
    }
    args
}

fn member_before<'a>(f: &File<'a>, open: usize) -> Option<(&'a str, usize, usize)> {
    if open == 0 {
        return None;
    }
    let mut j = open - 1;
    if f.at(j) == "?." {
        j = j.checked_sub(1)?
    }
    if f.at(j) == "]" {
        let left = f.t[j].pair;
        return f.member(left).map(|(key, _)| (key, left, left + 1));
    }
    if f.name(j) && matches!(f.prev(j), "." | "?.") {
        Some((f.at(j), j - 1, j))
    } else {
        None
    }
}

fn non_promise(f: &File<'_>, ix: &Index<'_>, mut i: usize) -> bool {
    for _ in 0..32 {
        if matches!(f.at(i), "{" | "[" | "class" | "function") || f.at(f.after(i)) == "=>" {
            return true;
        }
        if f.at(i) == "new" {
            return f.at(i + 1) != "Promise";
        }
        if !f.name(i) || matches!(f.at(i + 1), "(" | "[") {
            break;
        }
        let Some(def) = ix.definition(i, f.at(i)) else {
            break;
        };
        if f.at(def + 1) != "=" {
            break;
        }
        i = def + 2;
    }
    false
}

fn statement_end(f: &File<'_>, i: usize, end: usize) -> usize {
    let next = f.until(i, end, &[";"]);
    next + usize::from(next < end)
}

fn returns(f: &File<'_>, mut i: usize, end: usize) -> bool {
    while i < end {
        match f.at(i) {
            "return" | "throw" => return true,
            "process" if matches!(f.member(i + 1), Some(("exit" | "abort", _))) => return true,
            "if" if f.at(i + 1) == "(" => {
                let body = f.after(i + 1);
                let next = if f.at(body) == "{" {
                    f.after(body)
                } else {
                    statement_end(f, body, end)
                };
                if f.at(next) == "else" {
                    let alt = next + 1;
                    let a = if f.at(body) == "{" {
                        returns(f, body + 1, next - 1)
                    } else {
                        matches!(f.at(body), "throw" | "return")
                    };
                    if f.at(alt) == "{" {
                        if a && returns(f, alt + 1, f.t[alt].pair) {
                            return true;
                        }
                        i = f.after(alt)
                    } else if a {
                        i = alt
                    } else {
                        i = statement_end(f, alt, end)
                    }
                } else {
                    i = next
                }
            }
            _ => i = f.after(i),
        }
    }
    false
}

impl Checks<'_, '_> {
    pub(super) fn promise_checks(&mut self, ix: &Index<'_>) -> Result<()> {
        let f = self.f;
        let cfg = &self.opts.native.promise;
        // Each entry stops applying at the exclusive end of the callback.
        let mut functions: Vec<(Function, &str)> = vec![];
        let mut timers = Vec::new();
        for (i, t) in f.t.iter().enumerate() {
            functions.retain(|(cb, _)| cb.end > i);
            timers.retain(|end| *end > i);
            let name = f.at(i);
            if name == "Promise" && !f.property(i) {
                let new = f.prev(i) == "new";
                if let Some((key, end)) = f.member(i + 1) {
                    if !static_method(key) && !cfg.allowed_methods.iter().any(|a| a == key) {
                        let member = if key.contains("\\u") {
                            format!("Promise[\"{}\"]", super::node::property_display(key))
                        } else {
                            format!("Promise.{key}")
                        };
                        self.emit(
                            SpecOnly,
                            f.span(i, end),
                            format!("Avoid using non-standard `{member}` method."),
                            None,
                        )
                    }
                    if new
                        && static_method(key)
                        && ix.global(i, name)
                        && !matches!(f.at(end), "." | "[")
                    {
                        let start = f.t[i - 1].start;
                        self.emit(
                            NewStatics,
                            start..t.start - 1,
                            format!("Do not use `new` on `Promise.{key}`"),
                            Some((start..t.start, "")),
                        )
                    }
                } else if new && !matches!(f.at(i + 1), "." | "[") {
                    let end = if f.at(i + 1) == "(" {
                        f.after(i + 1)
                    } else {
                        i + 1
                    };
                    if ix.global(i, name) {
                        self.warn(AvoidNew, f.span(i - 1, end))
                    }
                    if end > i + 1 {
                        let args = arguments(f, i + 1);
                        if let [arg] = args.as_slice() {
                            if let Some(cb) = Function::parse(f, arg.start, arg.end) {
                                self.executor(&cb, ix)?
                            }
                        }
                    }
                }
            }
            if matches!(name, "cb" | "callback")
                && (f.at(i + 1) == "=>"
                    || f.at(i + 1) == ")"
                        && matches!(f.at(i + 2), "{" | "=>")
                        && matches!(f.prev(i), "(" | ","))
            {
                self.one(AwaitCallbacks, i)
            }
            if matches!(name, "function") && f.name(i + 1) && f.at(i + 2) == "(" {
                let body = f.after(i + 2);
                if f.at(body) == "{"
                    && !(cfg.exempt_declarations
                        && matches!(f.prev(i), "" | ";" | "{" | "}" | "export"))
                {
                    if let Some(cb) = Function::parse(f, i, f.after(body)) {
                        functions.push((cb, ""))
                    }
                }
            }
            if name == "=>" && i > 0 {
                let left = if f.prev(i) == ")" {
                    f.t[i - 1].pair
                } else {
                    i - 1
                };
                if f.prev(left) == "=" {
                    let stop = if f.at(i + 1) == "{" {
                        f.after(i + 1)
                    } else {
                        f.until(i + 1, f.t.len(), &[";", ",", "}", ")"])
                    };
                    if let Some(cb) = Function::parse(f, left, stop) {
                        functions.push((cb, ""))
                    }
                }
            }
            if f.ts && name == "then" && f.property(i) && f.at(i + 1) == "<" {
                let end = f.until(i + 2, f.t.len(), &[">", ";", "}"]);
                if f.at(end) == ">" && f.at(end + 1) == "(" && arguments(f, end + 1).len() >= 2 {
                    self.one(PreferCatch, i)
                }
            }
            if name != "("
                || i == 0
                || !matches!(f.prev(i), ")" | "]" | "?.") && !f.name(i - 1)
                || matches!(
                    f.prev(i),
                    "if" | "switch"
                        | "for"
                        | "while"
                        | "catch"
                        | "function"
                        | "return"
                        | "throw"
                        | "new"
                ) && !f.property(i - 1)
                || matches!(f.at(t.pair + 1), "=>" | "{")
            {
                continue;
            }
            let member = member_before(f, i);
            let (key, dot, prop) = member.unwrap_or((f.prev(i), i - 1, i - 1));
            let mut start = f.chain_start(i - 1 - usize::from(f.prev(i) == "?." && i > 1));
            if f.prev(start) == "new" && member.is_some() {
                start -= 1
            }
            let args = arguments(f, i);
            let end = t.pair + 1;
            let callee = f.span(start, i);
            let call = f.span(start, end);
            let is_static = member.is_some()
                && f.prev(dot) == "Promise"
                && !f.property(dot - 1)
                && static_method(key);
            let is_handler = member.is_some() && handler(key);
            let method = is_handler || member.is_some() && key == "finally";
            let is_promise = is_static || method;
            let awaited = matches!(f.prev(start), "await" | "yield");
            let parent = functions.iter().rev().find(|(cb, _)| cb.body <= i);
            let in_handler = functions
                .iter()
                .rev()
                .find(|(cb, k)| cb.body <= i && handler(k));
            let is_callback = |s: &str| {
                cfg.callbacks.as_ref().map_or_else(
                    || matches!(s, "cb" | "callback" | "next" | "done"),
                    |names| names.iter().any(|n| n == s),
                ) && !cfg.exceptions.iter().any(|n| n == s)
            };
            if !cfg.timeouts
                && matches!(
                    key,
                    "setTimeout" | "setImmediate" | "nextTick" | "requestAnimationFrame"
                )
            {
                timers.push(end)
            }
            if member.is_none() && matches!(key, "cb" | "callback") {
                self.warn(AwaitCallbacks, call.clone())
            }
            let first_cb = args
                .first()
                .filter(|arg| arg.len() == 1 && is_callback(f.at(arg.start)));
            if is_handler && first_cb.is_some() {
                self.one(NoCallbackInPromise, i + 1)
            } else if in_handler.is_some()
                && timers.is_empty()
                && (member.is_none() && is_callback(key) || first_cb.is_some())
            {
                self.warn(NoCallbackInPromise, call.clone())
            }
            if is_promise && f.prev(start) != "new" {
                if (f.prev(start) != "return" || matches!(f.at(end), "." | "[" | "?."))
                    && parent.is_some_and(|(cb, kind)| {
                        !handler(kind) && matches!(f.at(cb.params.start), "err" | "error")
                    })
                {
                    self.warn(PromiseInCallback, callee.clone())
                }
                if is_static
                    && matches!(key, "resolve" | "reject")
                    && ix.global(start, "Promise")
                    && functions
                        .iter()
                        .any(|(cb, k)| cb.body <= i && !k.is_empty())
                    && matches!(f.prev(start), "return" | "=>")
                {
                    if key == "resolve" {
                        self.warn(ReturnWrap, call.clone())
                    } else if !cfg.allow_reject {
                        self.emit(
                            ReturnWrap,
                            call.clone(),
                            "Expected throw instead of Promise.reject",
                            None,
                        )
                    }
                }
                if is_handler {
                    if let Some((outer, _)) = in_handler {
                        let captures = args.first().is_some_and(|arg| {
                            arg.clone().any(|k| {
                                f.name(k)
                                    && !f.property(k)
                                    && ix
                                        .definition(k, f.at(k))
                                        .is_some_and(|id| outer.start <= id && id < start)
                            })
                        });
                        if !captures {
                            self.warn(NoNesting, callee)
                        }
                    }
                }
                if key == "then" && f.at(dot) != "[" && args.len() >= 2 {
                    let before = self.out.len();
                    self.one(PreferCatch, prop);
                    let mut first = args[0].clone();
                    while f.at(first.start) == "(" && f.after(first.start) == first.end {
                        first.start += 1;
                        first.end -= 1
                    }
                    if self.opts.suggest
                        && self.out.len() > before
                        && first.len() == 1
                        && (f.at(first.start) == "null"
                            || f.at(first.start) == "undefined"
                                && ix.global(first.start, "undefined"))
                        && !f.src[f.t[i + 1].start..f.t[args[1].start].start].contains('/')
                    {
                        let keep = &f.src[f.t[prop].end..f.t[i + 1].start];
                        self.out[before].fix = Some((
                            f.t[prop].start..f.t[args[1].start].start,
                            format!("catch{keep}"),
                        ))
                    }
                }
                if is_static || !non_promise(f, ix, start) {
                    let count = args.len();
                    let expected = match key {
                        "resolve" | "reject" if count > 1 => Some("0 or 1 arguments"),
                        "then" if !(1..=2).contains(&count) => Some("1 or 2 arguments"),
                        "all" | "race" | "allSettled" | "any" | "catch" | "finally"
                            if count != 1 =>
                        {
                            Some("1 argument")
                        }
                        _ => None,
                    };
                    if let Some(expected) = expected {
                        self.emit(
                            ValidParams,
                            call.clone(),
                            format!("`Promise.{key}()` requires {expected}, but received {count}."),
                            None,
                        )
                    }
                    if method
                        && (cfg.strict || !awaited)
                        && !(f.prev(start) == "return" && !matches!(f.at(end), "." | "[" | "?."))
                    {
                        self.one(AwaitThen, prop)
                    }
                }
            }
            if self.level(CatchOrReturn) != 0
                && member.is_some()
                && matches!(f.prev(start), "" | ";" | "{" | "}" | ")" | "else")
                && (matches!(f.at(end), ";" | "" | "}")
                    || f.newline(end) && !matches!(f.at(end), "." | "?." | "[" | "("))
            {
                let prev = if dot > 0 && f.prev(dot) == ")" {
                    member_before(f, f.t[dot - 1].pair).map(|x| x.0)
                } else {
                    None
                };
                if is_promise
                    || prev.is_some_and(|p| handler(p) || static_method(p) || p == "finally")
                {
                    let terminates = |s: &str| {
                        cfg.terminators
                            .as_ref()
                            .map_or(s == "catch", |list| list.iter().any(|n| n == s))
                    };
                    if !(terminates(key)
                        || key == "finally" && cfg.allow_finally && prev.is_some_and(terminates)
                        || key == "then"
                            && args.len() == 2
                            && (cfg.allow_then || cfg.allow_then_strict && f.at(i + 1) == "null")
                        || f.at(start) == "cy" && prev.is_some())
                    {
                        if let Some(list) = &cfg.terminators {
                            let mut methods = list
                                .iter()
                                .map(|n| format!("`{n}`"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            if list.len() > 1 {
                                methods.push(',')
                            }
                            if !list.is_empty() {
                                methods.push_str(" or ")
                            }
                            self.emit(
                                CatchOrReturn,
                                call,
                                format!("Expected {methods}`return`."),
                                None,
                            )
                        } else {
                            self.warn(CatchOrReturn, call)
                        }
                    }
                }
            }
            for (index, arg) in args.iter().enumerate() {
                let Some(cb) = Function::parse(f, arg.start, arg.end) else {
                    continue;
                };
                if index + 1 == args.len()
                    && !awaited
                    && matches!(f.at(cb.params.start), "err" | "error")
                {
                    let array = matches!(
                        key,
                        "map" | "every" | "forEach" | "some" | "find" | "filter"
                    ) && (member.is_some() && args.len() == 1
                        || args.len() == 2
                            && (member.is_none()
                                || matches!(f.at(start), "_" | "lodash" | "underscore")));
                    if !array
                        && !matches!(
                            key,
                            "on" | "once" | "addEventListener" | "removeEventListener"
                        )
                    {
                        self.warn(AwaitCallbacks, f.span(cb.start, cb.end))
                    }
                }
                if method && f.at(cb.body) == "{" {
                    let stop = f.t[cb.body].pair;
                    if key == "finally" {
                        let ret = f.until(cb.body + 1, stop, &["return"]);
                        if ret < stop {
                            self.warn(ReturnFinally, f.span(ret, statement_end(f, ret, stop)))
                        }
                    }
                    if key == "then" && index == 0 && self.level(AlwaysReturn) > 0 {
                        let mut after = end;
                        while let Some(("catch" | "finally", open)) = f.member(after) {
                            if f.at(open) != "(" {
                                break;
                            }
                            after = f.after(open);
                        }
                        let mut first = start;
                        if f.prev(first) == "," {
                            let group = f.t[first].parent as usize;
                            if f.at(group) == "(" && !f.name(group.wrapping_sub(1)) {
                                first = group
                            }
                        }
                        while matches!(f.prev(first), "await" | "(") {
                            first -= 1
                        }
                        let last = !matches!(f.at(after), "." | "?." | "[")
                            && (matches!(f.prev(first), "" | ";" | "{" | "}" | "void")
                                || f.at(after) == ",");
                        let ignore = last
                            && (cfg.ignore_last
                                || (cb.body + 1..stop).any(|k| {
                                    let name = f.at(k);
                                    cfg.ignore_assignment
                                        .as_ref()
                                        .map_or(name == "globalThis", |vars| {
                                            vars.iter().any(|s| s == name)
                                        })
                                        && f.at(f.chain_end(k)) == "="
                                }));
                        if !ignore && !returns(f, cb.body + 1, stop) {
                            self.warn(AlwaysReturn, f.span(cb.start, cb.end))
                        }
                    }
                }
                functions.push((cb, if method { key } else { "" }))
            }
        }
        Ok(())
    }

    fn executor(&mut self, cb: &Function, ix: &Index<'_>) -> Result<()> {
        let f = self.f;
        let cfg = &self.opts.native.promise;
        let mut names = vec![];
        let mut i = cb.params.start;
        for (pattern, default) in [(&cfg.resolve, "resolve"), (&cfg.reject, "reject")] {
            if i >= cb.params.end {
                break;
            }
            if f.name(i) {
                let name = f.at(i);
                let expected = pattern.clone().unwrap_or_else(|| format!("^_?{default}$"));
                let valid = if pattern.is_some() {
                    lumen_host::TextPattern::new(&expected)?.is_match(name)?
                } else {
                    name.strip_prefix('_').unwrap_or(name) == default
                };
                if !valid {
                    self.emit(
                        ParamNames,
                        f.t[i].range(),
                        format!(
                            "Promise constructor parameters must be named to match `{expected}`"
                        ),
                        None,
                    )
                }
                names.push(i);
            }
            i = f.until(i, cb.params.end, &[","]) + 1
        }
        if self.level(MultipleResolved) == 0 {
            return Ok(());
        }
        let mut previous = None;
        let mut exhaustive = false;
        for k in cb.body..cb.end {
            if f.at(k + 1) != "("
                || f.property(k)
                || !names
                    .iter()
                    .any(|id| f.at(*id) == f.at(k) && ix.definition(k, f.at(k)) == Some(*id))
            {
                continue;
            }
            if let Some(prev) = previous {
                let (reachable, conditional, other_arm) = settlement_path(f, prev, k, cb.body);
                if other_arm {
                    exhaustive = true;
                    continue;
                }
                if reachable {
                    let line = f.src.as_bytes()[..f.t[prev].start]
                        .iter()
                        .filter(|b| **b == b'\n')
                        .count()
                        + 1;
                    let status = if conditional && !exhaustive {
                        "potentially"
                    } else {
                        "already"
                    };
                    self.emit(MultipleResolved,f.span(k,f.after(k+1)),format!("Promise should not be resolved multiple times. Promise is {status} resolved on line {line}."),None)
                }
            }
            previous = Some(k);
            exhaustive = false;
        }
        Ok(())
    }
}

// Determine if execution can travel from one settlement to another.
// Crossing an if/loop joins a possible settlement with the unexecuted path.
// Entering a catch requires a potentially throwing operation *after* the
// first call, since evaluation of its arguments happens before settlement.
fn settlement_path(f: &File<'_>, prev: usize, next: usize, body: usize) -> (bool, bool, bool) {
    if f.prev(prev) == "return" {
        return (false, false, false);
    }
    let start = f.after(prev + 1);
    let mut branch = f.t[prev].parent as usize;
    let mut maybe = matches!(f.prev(prev), "?" | ")" | "&&" | "||");
    let mut condition = None;
    while branch > body && branch < f.t.len() && f.t[branch].pair < next {
        let close = f.t[branch].pair;
        if (start..close)
            .any(|j| f.t[j].parent as usize == branch && matches!(f.at(j), "return" | "throw"))
        {
            return (false, false, false);
        }
        if f.prev(branch) == "try" && f.at(close + 1) == "catch" {
            let handler = f.after(close + 2);
            if f.at(handler) == "{" && next < f.after(handler) {
                let throws = (start..close).any(|j| {
                    matches!(f.at(j), "." | "new" | "yield" | "await" | "throw")
                        || f.at(j) == "(" && f.prev(j) != "if" && f.name(j.wrapping_sub(1))
                });
                return (throws, maybe, false);
            }
        }
        if f.prev(branch) == ")" {
            let test = f.t[branch - 1].pair;
            if matches!(f.prev(test), "if" | "for" | "while") {
                if f.at(close + 1) == "else" && f.at(close + 2) == "{" {
                    let alt = f.t[close + 2].pair;
                    if next < alt {
                        return (false, false, true);
                    }
                    if !returns(f, close + 3, alt) {
                        maybe = true
                    }
                } else {
                    maybe = true
                }
                if f.prev(test) == "if" && test + 3 == branch {
                    condition = Some(f.at(test + 1))
                }
            }
        }
        branch = f.t[branch].parent as usize;
    }
    if let Some(test) = condition {
        // A subsequent guard on the same condition can terminate the
        // previously settled branch before execution rejoins.
        for j in start..next {
            if f.at(j) == test && matches!(f.at(j + 1), "=" | "++" | "--") {
                break;
            }
            if f.at(j) == "if"
                && f.at(j + 1) == "("
                && f.at(j + 2) == test
                && f.at(j + 3) == ")"
                && f.at(j + 4) == "{"
                && f.after(j + 4) <= next
                && returns(f, j + 5, f.t[j + 4].pair)
            {
                return (false, false, false);
            }
        }
        let mut scope = f.t[next].parent as usize;
        while scope < f.t.len() && scope > prev {
            if f.prev(scope) == ")" {
                let paren = f.t[scope - 1].pair;
                if f.prev(paren) == "if"
                    && f.at(paren + 1) == "!"
                    && f.at(paren + 2) == test
                    && f.at(paren + 3) == ")"
                {
                    return (false, false, false);
                }
            }
            scope = f.t[scope].parent as usize
        }
    }
    if (start..next).any(|j| {
        matches!(f.at(j), "return" | "throw")
            && !matches!(f.prev(j.wrapping_sub(1)), "else")
            && f.t[j].parent == f.t[prev].parent
    }) {
        return (false, false, false);
    }
    (true, maybe, false)
}
