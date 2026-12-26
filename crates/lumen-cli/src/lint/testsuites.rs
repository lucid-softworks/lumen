//! Shared Jest and Vitest visitors. Resolve imported names, preserve
//! original property quoting and keep opt-in edits distinct from safe fixes.
use super::{
    rules::{Checks, Rule, Rule::*},
    scan::{File, Kind},
    scope::Index,
};
use std::{collections::HashMap, ops::Range};

fn canonical_matcher(key: &str) -> Option<&'static str> {
    Some(match key {
        "toBeCalled" => "toHaveBeenCalled",
        "toBeCalledTimes" => "toHaveBeenCalledTimes",
        "toBeCalledWith" => "toHaveBeenCalledWith",
        "lastCalledWith" => "toHaveBeenLastCalledWith",
        "nthCalledWith" => "toHaveBeenNthCalledWith",
        "toReturn" => "toHaveReturned",
        "toReturnTimes" => "toHaveReturnedTimes",
        "toReturnWith" => "toHaveReturnedWith",
        "lastReturnedWith" => "toHaveLastReturnedWith",
        "nthReturnedWith" => "toHaveNthReturnedWith",
        "toThrowError" => "toThrow",
        _ => return None,
    })
}

fn is_hook(name: &str) -> bool {
    matches!(name, "beforeAll" | "beforeEach" | "afterEach" | "afterAll")
}
fn test_api(name: &str) -> bool {
    matches!(
        name,
        "test"
            | "it"
            | "describe"
            | "xdescribe"
            | "fdescribe"
            | "xit"
            | "fit"
            | "xtest"
            | "ftest"
            | "suite"
            | "bench"
    )
}
fn commented(text: &str) -> bool {
    let mut rest = text;
    while !rest.is_empty() {
        let line = rest.trim_start();
        let name = line
            .split(|ch: char| !ch.is_ascii_alphabetic())
            .next()
            .unwrap_or("");
        if test_api(name) {
            let mut tail = &line[name.len()..];
            if let Some(after) = tail.strip_prefix('.') {
                tail = after.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
            } else if let Some((member, after)) =
                tail.strip_prefix('[').and_then(|v| v.split_once(']'))
            {
                if member
                    .trim_matches(['\'', '"'])
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    tail = after
                }
            }
            if tail.trim_start().starts_with('(') {
                return true;
            }
        }
        let Some((_, after)) = rest.split_once('\n') else {
            break;
        };
        rest = after
    }
    false
}

fn property(f: &File<'_>, end: usize) -> (Range<usize>, Range<usize>) {
    let idx = if f.at(end - 1) == "]" {
        end - 2
    } else {
        end - 1
    };
    let label = f.t[idx].range();
    let mut edit = label.clone();
    if f.at(end - 1) == "]" && label.len() >= 2 {
        edit = label.start + 1..label.end - 1
    }
    (label, edit)
}

fn tail_member<'a>(f: &File<'a>, start: usize, end: usize) -> Option<(&'a str, usize)> {
    if end < start + 3 {
        return None;
    }
    let dot = if f.at(end - 1) == "]" {
        f.t[end - 1].pair
    } else {
        end - 2
    };
    let (key, next) = f.member(dot)?;
    (next == end && dot > start).then_some((key, dot))
}

// Keep original bytes for expressions and strings, applying object-literal
// spacing only at adjacent token boundaries.
fn print_argument(f: &File<'_>, start: usize, end: usize) -> String {
    let mut text = String::new();
    let mut offset = f.t[start].start;
    for k in start..end {
        let token = &f.t[k];
        text.push_str(&f.src[offset..token.start]);
        if k > start
            && offset == token.start
            && (f.prev(k) == "{" && f.at(k) != "}"
                || f.at(k) == "}" && f.prev(k) != "{"
                || matches!(f.prev(k), ":" | ","))
            && !matches!(token.kind, Kind::Text)
            && f.t[k - 1].kind != Kind::Text
        {
            text.push(' ')
        }
        text.push_str(f.at(k));
        offset = token.end
    }
    text
}

impl Checks<'_, '_> {
    fn assertion(
        &mut self,
        rule: Rule,
        span: Range<usize>,
        msg: impl Into<std::borrow::Cow<'static, str>>,
        edit: Range<usize>,
        replacement: String,
        suggestion: bool,
    ) {
        let size = self.out.len();
        self.emit(rule, span, msg, None);
        if self.out.len() > size && self.opts.fix && (!suggestion || self.opts.suggest) {
            let lost_comment = self.f.comments.iter().any(|c| {
                edit.start <= c.start
                    && c.end <= edit.end
                    && !replacement.contains(&self.f.src[c.clone()])
            });
            if !lost_comment {
                self.out[size].fix = Some((edit, replacement))
            }
        }
    }

    pub(super) fn test_suites(&mut self, ix: &Index<'_>) {
        let f = self.f;
        let path = self.path.to_string_lossy();
        let test_file = path.contains(".test.")
            || path.contains(".spec.")
            || path.contains("__tests__/")
            || path.contains("__tests__\\");
        let mut imports = HashMap::new();
        let mut has_framework = [false; 2];
        for (i, t) in f.t.iter().enumerate() {
            if t.kind != Kind::String {
                continue;
            }
            if !matches!(f.prev(i), "from" | "import")
                && !(f.prev(i) == "(" && matches!(f.at(i.wrapping_sub(2)), "import" | "require"))
            {
                continue;
            }
            let module = f.at(i).trim_matches(['\'', '"']);
            if !matches!(module, "vitest" | "@jest/globals" | "vite-plus/test") {
                continue;
            }
            let vitest = module != "@jest/globals";
            has_framework[usize::from(vitest)] = true;
            if f.prev(i) == "from" && i >= 2 && f.at(i - 2) == "}" {
                let mut k = f.t[i - 2].pair + 1;
                while k < i - 2 {
                    let local = if f.at(k + 1) == "as" { k + 2 } else { k };
                    imports.insert(f.at(local), (f.at(k), vitest, local));
                    k = local + 2;
                }
            }
        }
        for vitest in [false, true] {
            let choose = |j, v| if vitest { v } else { j };
            let enabled = |r: Rule| self.level(r) > 0;
            if !test_file && !has_framework[usize::from(vitest)] {
                continue;
            }
            if !super::rules::RULES
                .iter()
                .any(|(r, k, ..)| enabled(*r) && k.starts_with(choose("jest/", "vitest/")))
            {
                continue;
            }
            let (focused, disabled) = (
                if vitest { VFocused } else { TestOnly },
                if vitest { VDisabled } else { SkipTest },
            );
            let comment = if vitest { VCommentTest } else { JCommentTest };
            if self.level(comment) > 0 {
                for span in &f.comments {
                    let is_block = f.src[span.clone()].starts_with("/*");
                    let text = span.start + 2..span.end - 2 * usize::from(is_block);
                    if text.start < text.end && commented(&f.src[text.clone()]) {
                        self.emit(
                            comment,
                            text,
                            "Some tests appear to be inside comments.",
                            None,
                        )
                    }
                }
            }
            for (i, t) in f.t.iter().enumerate() {
                if t.kind == Kind::String
                    && (matches!(f.prev(i), "import" | "from")
                        || f.prev(i) == "("
                            && matches!(f.at(i.wrapping_sub(2)), "import" | "require"))
                {
                    let module = f.at(i).trim_matches(['\'', '"']);
                    if module.split('/').any(|p| p == "__mocks__") {
                        self.emit(
                            if vitest { VMocks } else { JMocks },
                            t.range(),
                            "Mocks should not be manually imported from a `__mocks__` directory.",
                            None,
                        )
                    }
                    if vitest && module == "node:test" && matches!(f.prev(i), "import" | "from") {
                        self.emit(
                            VNodeTest,
                            t.range(),
                            "Do not import from `node:test`",
                            self.opts.suggest.then_some((t.range(), "\"vitest\"")),
                        )
                    }
                }
                if !f.name(i) || f.property(i) {
                    continue;
                }
                let name = match imports.get(f.at(i)) {
                    Some(&(name, owner, decl))
                        if (owner == vitest || vitest && !owner)
                            && ix.definition(i, f.at(i)) == Some(decl) =>
                    {
                        name
                    }
                    Some(_) => continue,
                    None if ix.global(i, f.at(i)) => f.at(i),
                    _ => continue,
                };
                if matches!(name, "expect" | "expectTypeOf") && f.at(i + 1) == "(" {
                    self.matcher(i, vitest, name == "expectTypeOf");
                    continue;
                }
                if name == "pending" && f.at(i + 1) == "(" {
                    self.emit(
                        disabled,
                        f.span(i, f.after(i + 1)),
                        "Call to pending()",
                        None,
                    )
                }
                if is_hook(name)
                    && f.at(i + 1) == "("
                    && !self.opts.native.hooks[usize::from(vitest)]
                        .iter()
                        .any(|s| s == f.at(i))
                {
                    self.emit(
                        if vitest { VHooks } else { JHooks },
                        t.range(),
                        "Do not use setup or teardown hooks.",
                        None,
                    )
                }
                if !test_api(name) || !vitest && matches!(name, "suite" | "bench") {
                    continue;
                }
                let mut open = i + 1;
                let mut only = None;
                let mut skip = false;
                let mut todo = None;
                let mut each = false;
                while let Some((key, end)) = f.member(open) {
                    match key {
                        "only" => only = Some((open, end)),
                        "skip" => skip = true,
                        "todo" => todo = Some((open, end)),
                        "each" | "for" => each = true,
                        "concurrent" | "serial" | "sequential" | "fails" | "failing" | "extend"
                        | "skipIf" | "runIf" => {}
                        _ => break,
                    }
                    open = end;
                }
                let callee = f.span(i, open);
                if each && f.at(open).starts_with('`') {
                    while f.at(open).ends_with('$') && f.at(open + 1) == "{" {
                        open = f.after(open + 1)
                    }
                    open += 1;
                }
                if f.at(open) != "(" {
                    continue;
                }
                if each && f.at(f.after(open)) == "(" {
                    open = f.after(open)
                }
                let end = f.t[open].pair;
                let suite = name.ends_with("describe") || name == "suite";
                let first = open + 1;
                let comma = f.until(first, end, &[","]);
                let single = comma + 1 >= end;
                if name.starts_with('f') {
                    self.emit(
                        focused,
                        t.range(),
                        "Unexpected focused test.",
                        self.opts.suggest.then_some((t.start..t.start + 1, "")),
                    )
                }
                if let Some((at, next)) = only {
                    self.emit(
                        focused,
                        property(f, next).0,
                        "Unexpected focused test.",
                        self.opts.suggest.then_some((f.span(at, next), "")),
                    )
                }
                if !suite && single && todo.is_none() {
                    self.emit(
                        disabled,
                        f.span(i, end + 1),
                        "Test is missing function argument",
                        None,
                    )
                } else if skip || name.starts_with('x') {
                    self.emit(
                        disabled,
                        f.span(i, open),
                        if suite {
                            "Disabled test suite"
                        } else {
                            "Disabled test"
                        },
                        None,
                    )
                }
                if name.starts_with(['f', 'x']) {
                    let modifier = if name.starts_with('f') {
                        "only"
                    } else {
                        "skip"
                    };
                    let code = format!("{}.{modifier}{}", &name[1..], &f.src[t.end..callee.end]);
                    self.assertion(
                        if vitest { VPrefix } else { JPrefix },
                        callee.clone(),
                        format!("Use `{code}` instead."),
                        callee.clone(),
                        code,
                        false,
                    )
                }
                if let Some((_, next)) = todo {
                    if vitest
                        && (has_framework[1] || !suite && f.member(i + 1) == Some(("todo", open)))
                    {
                        self.emit(
                            VWarnTodo,
                            property(f, next).0,
                            "The use of `.todo` is not recommended.",
                            None,
                        )
                    }
                }
                if !matches!(name, "it" | "test")
                    || first >= end
                    || !(open == i + 1 || skip && !each && f.member(i + 1) == Some(("skip", open)))
                    || !matches!(f.t[first].kind, Kind::String | Kind::Text)
                {
                    continue;
                }
                let second_end = if single {
                    end
                } else {
                    f.until(comma + 1, end, &[","])
                };
                let empty = !single
                    && f.at(second_end - 1) == "}"
                    && f.at(second_end - 2) == "{"
                    && matches!(f.at(second_end - 3), "=>" | ")");
                if single || empty {
                    let rule = if vitest { VTodo } else { JTodo };
                    let msg = "Suggest using `test.todo`.";
                    if second_end + 1 < end || !single && !skip {
                        self.emit(rule, callee, msg, None);
                        continue;
                    }
                    let next = if f.at(i + 1) == "[" {
                        "['todo']"
                    } else {
                        ".todo"
                    };
                    let code = if single {
                        format!("{}{next}{}", f.at(i), &f.src[f.span(open, end + 1)])
                    } else {
                        format!("{}{next}({})", f.at(i), &f.src[f.span(first, comma)])
                    };
                    self.assertion(rule, callee, msg, f.span(i, end + 1), code, false)
                }
            }
        }
    }

    fn matcher(&mut self, i: usize, vitest: bool, types: bool) {
        let f = self.f;
        let rule = |j, v| if vitest { v } else { j };
        let expect_end = f.t[i + 1].pair;
        let subject = i + 2;
        let mut access = expect_end + 1;
        let mut not = None;
        let mut prefix = String::new();
        let (key, open) = loop {
            let Some((key, next)) = f.member(access) else {
                return;
            };
            match key {
                "not" => not = Some(access),
                "resolves" | "rejects" | "soft" => prefix.push_str(&format!(".{key}")),
                _ => break (key, next),
            }
            access = next;
        };
        if f.at(open) != "(" {
            return;
        }
        let decoded;
        let key = if key.contains("\\u") {
            decoded = super::node::property_display(key);
            decoded.as_str()
        } else {
            key
        };
        let (label, edit) = property(f, open);
        let close = f.t[open].pair;
        let whole = f.span(i, close + 1);
        let tail = label.start..whole.end;
        let arg = open + 1;
        let value = f.at(arg);
        let single = arg < close && f.until(arg, close, &[","]) + 1 >= close;
        let equality = matches!(key, "toEqual" | "toStrictEqual" | "toBe");
        let neg = if not.is_some() { ".not" } else { "" };
        let arg_end = close - usize::from(f.prev(close) == ",");
        let subject_end = expect_end - usize::from(f.prev(expect_end) == ",");
        let boolean = matches!(value, "true" | "false")
            && (arg + 1 == arg_end
                || f.ts
                    && f.at(arg + 1) == "as"
                    && f.at(arg + 2) == "boolean"
                    && arg + 3 == arg_end);
        let method_edit = f.t[access].start..whole.end;
        let method_text = |name: &str| {
            if f.at(access) == "[" {
                format!("[\"{name}\"]()")
            } else {
                format!(".{name}()")
            }
        };
        let expect = f.at(i);
        if vitest {
            if types
                && (key == "toBeInstanceOf"
                    || (subject..expect_end).any(|j| f.at(j) == "instanceof"))
            {
                if key == "toBeInstanceOf" && value == "Object" && arg + 1 == close {
                    self.assertion(
                        VObjectTest,
                        label.clone(),
                        "Prefer `toBeObject()` for object assertions",
                        method_edit,
                        ".toBeObject()".into(),
                        false,
                    )
                } else if matches!(key, "toBeTruthy" | "toBeFalsy") {
                    let op = (subject..expect_end)
                        .find(|j| f.at(*j) == "instanceof" && f.at(*j + 1) == "Object");
                    if let Some(op) = op {
                        let neg = if not.is_some() ^ (key == "toBeFalsy") {
                            ".not"
                        } else {
                            ""
                        };
                        let base = f.src[f.t[subject].start..f.t[op].start].trim_end();
                        let rest = &f.src[f.t[op + 1].end..f.t[expect_end].start];
                        self.assertion(
                            VObjectTest,
                            label,
                            "Prefer `toBeObject()` for object assertions",
                            whole,
                            format!("{expect}({base}{rest}){prefix}{neg}.toBeObject()"),
                            false,
                        )
                    }
                }
                return;
            }
            match key {
                "toBeCalledTimes" | "toHaveBeenCalledTimes"
                    if arg + 1 == arg_end && value == "1" =>
                {
                    let next = key.replace("Times", "Once");
                    let mut replacement = next;
                    replacement.push_str(&f.src[edit.end..f.t[arg].start]);
                    if f.at(arg + 1) == "," {
                        replacement.push_str(&f.src[f.t[arg].end..f.t[arg + 1].start]);
                        replacement.push_str(&f.src[f.t[arg + 1].end..f.t[close].start])
                    } else {
                        replacement.push_str(&f.src[f.t[arg].end..f.t[close].start])
                    }
                    replacement.push(')');
                    self.assertion(VOnce,tail.clone(),"The use of `toBeCalledTimes(1)` and `toHaveBeenCalledTimes(1)` is discouraged.",edit.start..whole.end,replacement,false)
                }
                "toBeCalledOnce" | "toHaveBeenCalledOnce" if arg == close => {
                    let next = key.replace("Once", "Times");
                    self.assertion(VTimes,whole.clone(),"Use `toBeCalledTimes(1)` or `toHaveBeenCalledTimes(1)` instead of `toBeCalledOnce()` or `toHaveBeenCalledOnce()`",method_edit.clone(),format!(".{next}(1)"),false)
                }
                "toBeTruthy" | "toBeFalsy" if arg == close => {
                    let next = format!("toBe({})", key == "toBeTruthy");
                    self.assertion(
                        VStrictBool,
                        tail.clone(),
                        format!("Use `{next}` instead of `{key}`."),
                        method_edit.clone(),
                        if f.at(access) == "[" {
                            next.replacen("toBe", "[\"toBe\"]", 1)
                        } else {
                            format!(".{next}")
                        },
                        true,
                    )
                }
                _ if equality && boolean => {
                    let (r, next) = if value == "true" {
                        (VTruthy, "toBeTruthy")
                    } else {
                        (VFalsy, "toBeFalsy")
                    };
                    self.assertion(
                        r,
                        tail.clone(),
                        format!("Use `{next}` instead."),
                        method_edit.clone(),
                        method_text(next),
                        true,
                    )
                }
                _ => {}
            }
        }
        if let Some(canonical) = canonical_matcher(key) {
            self.emit(
                rule(JAlias, VAlias),
                label.clone(),
                format!("Unexpected alias {key:?}"),
                Some((edit.clone(), canonical)),
            )
        }
        if key == "toEqual" {
            self.emit(
                rule(JStrictEqual, VStrictEqual),
                label.clone(),
                "Suggest using `toStrictEqual()`.",
                self.opts.suggest.then_some((edit.clone(), "toStrictEqual")),
            )
        }
        if not.is_none() && matches!(key, "toBeCalled" | "toHaveBeenCalled") {
            let next = if key == "toBeCalled" {
                "toBeCalledWith"
            } else {
                "toHaveBeenCalledWith"
            };
            self.emit(
                rule(JCalledWith, VCalledWith),
                label.clone(),
                "Suggest using `toBeCalledWith()` or `toHaveBeenCalledWith()`.",
                self.opts.suggest.then_some((edit.clone(), next)),
            )
        }
        if not.is_none() && arg == close && matches!(key, "toThrow" | "toThrowError") {
            self.emit(
                rule(JThrowMessage, VThrowMessage),
                label.clone(),
                format!("Require a message for {key:?}."),
                None,
            )
        }
        if let Some((member, dot)) = tail_member(f, subject, expect_end) {
            if member == "length" && equality && f.at(dot) != "?." {
                let target = &f.src[f.span(subject, dot)];
                self.assertion(
                    rule(JLength, VLength),
                    label.clone(),
                    "Suggest using `toHaveLength()`.",
                    whole.start..f.t[open].start,
                    format!(
                        "{expect}({target}){}.toHaveLength",
                        &f.src[f.t[expect_end].end..f.t[access].start]
                    ),
                    false,
                )
            }
            if member == "calls" && key == "toHaveLength" && single {
                if let Some(("mock", base)) = tail_member(f, subject, dot) {
                    let target = &f.src[f.span(subject, base)];
                    let args = &f.src[f.span(arg, arg_end)];
                    self.assertion(rule(JMockTimes,VMockTimes),whole.clone(),"Prefer `toHaveBeenCalledTimes()` over `toHaveLength()` when asserting mock call counts",whole.clone(),format!("{expect}({target}){prefix}{neg}.toHaveBeenCalledTimes({args})"),false)
                }
            }
        }
        if equality && boolean && subject < subject_end {
            let neg = if not.is_some() ^ (value == "false") {
                ".not"
            } else {
                ""
            };
            if f.at(subject_end - 1) == ")" {
                let params = f.t[subject_end - 1].pair;
                if let Some(("includes", dot)) = tail_member(f, subject, params) {
                    let item_end = subject_end - 1 - usize::from(f.at(subject_end - 2) == ",");
                    if params + 1 < item_end
                        && f.at(params + 1) != "..."
                        && f.until(params + 1, item_end, &[","]) == item_end
                    {
                        let obj = print_argument(f, subject, dot);
                        let item = print_argument(f, params + 1, item_end);
                        self.assertion(
                            rule(JContain, VContain),
                            label.clone(),
                            "Suggest using `toContain()`.",
                            whole.clone(),
                            format!("{expect}({obj}){prefix}{neg}.toContain({item})"),
                            true,
                        )
                    }
                }
            }
            let op = f.until(subject, subject_end, &["===", "!==", "<", "<=", ">", ">="]);
            if op > subject
                && op + 1 < subject_end
                && (matches!(f.at(op), "===" | "!==")
                    || !matches!(f.t[subject].kind, Kind::String | Kind::Text)
                        && !matches!(f.t[op + 1].kind, Kind::String | Kind::Text))
            {
                let left = &f.src[f.span(subject, op)];
                let right = &f.src[f.span(op + 1, subject_end)];
                let (matcher, r, message, suggestion) = match f.at(op) {
                    "===" | "!==" => (
                        "toBe",
                        rule(JEquality, VEquality),
                        "Suggest using the built-in equality matchers.",
                        true,
                    ),
                    op => (
                        match (op, neg.is_empty()) {
                            ("<", true) | (">=", false) => "toBeLessThan",
                            (">", true) | ("<=", false) => "toBeGreaterThan",
                            ("<=", true) | (">", false) => "toBeLessThanOrEqual",
                            _ => "toBeGreaterThanOrEqual",
                        },
                        rule(JComparison, VComparison),
                        "Suggest using the built-in comparison matchers",
                        false,
                    ),
                };
                let neg = if !suggestion {
                    ""
                } else if f.at(op) == "!==" {
                    if neg.is_empty() {
                        ".not"
                    } else {
                        ""
                    }
                } else {
                    neg
                };
                self.assertion(
                    r,
                    label.clone(),
                    message,
                    whole.clone(),
                    format!("{expect}({left}){prefix}{neg}.{matcher}({right})"),
                    suggestion,
                )
            }
        }
        let special = match (key, value) {
            ("toBeDefined", _) if not.is_some() => Some(("toBeUndefined", true)),
            ("toBeUndefined", _) if not.is_some() => Some(("toBeDefined", true)),
            (_, "null") if equality && single => Some(("toBeNull", false)),
            (_, "NaN") if equality && single => Some(("toBeNaN", false)),
            (_, "undefined") if equality && single => Some((
                if not.is_some() {
                    "toBeDefined"
                } else {
                    "toBeUndefined"
                },
                true,
            )),
            _ => None,
        };
        if let Some((matcher, invert)) = special {
            let from = not.unwrap_or(access);
            let start = if f.at(from) == "["
                || invert && !prefix.is_empty() && not.is_some() && f.at(access) == "["
            {
                from
            } else {
                from + 1
            };
            let neg = if not.is_some() && !invert {
                if f.at(from) == "[" {
                    "[\"not\"]"
                } else {
                    ".not"
                }
            } else {
                ""
            };
            self.assertion(
                rule(JToBe, VToBe),
                f.t[start].start..whole.end,
                format!("Use `{matcher}` instead."),
                f.t[from].start..whole.end,
                format!("{neg}{}", method_text(matcher)),
                true,
            )
        } else if key != "toBe" && equality && single {
            let k = arg + usize::from(matches!(value, "-" | "+"));
            if (k + 1 == arg_end || f.ts && f.at(k + 1) == "as" || f.at(k).starts_with('`'))
                && (matches!(f.t[k].kind, Kind::String | Kind::Text)
                    || matches!(value, "true" | "false")
                    || f.t[k].kind == Kind::Number && !f.at(k).contains('.'))
            {
                self.emit(
                    rule(JToBe, VToBe),
                    label,
                    "Use `toBe` when expecting primitive literals.",
                    self.opts.suggest.then_some((edit, "toBe")),
                )
            }
        }
    }
}
