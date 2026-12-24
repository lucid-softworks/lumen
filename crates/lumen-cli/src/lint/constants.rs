//! Classify the result of a bounded expression without evaluating user code.
use super::{
    rules::{Checks, Rule::*},
    scan::{File, Kind},
};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Fact {
    Unknown,
    Bool,
    Nullish,
    Primitive,
    Fresh,
    Object,
    NumberLike,
    Test,
}
use Fact::*;
impl Fact {
    fn fixed(self) -> bool {
        matches!(self, Bool | Nullish | Primitive | Fresh | Object)
    }
    fn non_boolean(self) -> bool {
        matches!(self, Nullish | Primitive | Fresh | Object | NumberLike)
    }
}

fn boundary(op: &str) -> bool {
    op.is_empty()
        || matches!(
            op,
            ";" | ","
                | "return"
                | "yield"
                | "throw"
                | "case"
                | ":"
                | "?"
                | "="
                | "=>"
                | "||"
                | "&&"
                | "??"
                | "("
                | ")"
                | "{"
                | "}"
                | "["
                | "]"
                | "..."
                | "of"
        )
}
fn before(f: &File<'_>, i: usize) -> usize {
    let mut start = i;
    for _ in 0..64 {
        if start == 0 {
            break;
        }
        let prev = start - 1;
        let s = f.at(prev);
        if matches!(s, ")" | "]" | "}") {
            let open = f.t[prev].pair;
            if s == "}" && !boundary(f.prev(open)) && !matches!(f.prev(open), "class" | "") {
                break;
            }
            start = open;
        } else if boundary(s) || f.newline(start) && !matches!(s, "." | "?.") {
            break;
        } else {
            start = prev
        }
    }
    start
}
fn after(f: &File<'_>, i: usize) -> usize {
    let mut end = i;
    for _ in 0..64 {
        if end >= f.t.len() {
            break;
        }
        let t = f.at(end);
        if !matches!(t, "(" | "{" | "[") && boundary(t) {
            break;
        }
        if end > i && f.newline(end) && !matches!(t, "." | "?." | "(" | "[") {
            break;
        }
        end = f.after(end)
    }
    end
}
fn classify(f: &File<'_>, mut start: usize, mut end: usize, depth: usize) -> Fact {
    if depth > 16 || start >= end {
        return Unknown;
    }
    while f.at(start) == "(" && f.after(start) == end {
        start += 1;
        end -= 1
    }
    if start >= end {
        return Unknown;
    }
    let s = f.at(start);
    if f.t[start].kind == Kind::Text {
        return Unknown;
    }
    if end == start + 1 {
        return match s {
            "true" | "false" => Bool,
            "null" | "undefined" => Nullish,
            _ => match f.t[start].kind {
                Kind::Number | Kind::String => Primitive,
                Kind::Regex => Fresh,
                _ => Unknown,
            },
        };
    }
    if matches!(s, "[" | "{") && f.after(start) == end {
        return Fresh;
    }
    if matches!(s, "class" | "function") && f.at(end - 1) == "}" {
        return Fresh;
    }
    if s == "new" && (end == start + 2 || f.at(start + 2) == "(" && f.after(start + 2) == end) {
        return if matches!(
            f.at(start + 1),
            "Object"
                | "Array"
                | "Set"
                | "Map"
                | "Number"
                | "String"
                | "Boolean"
                | "Date"
                | "RegExp"
                | "Promise"
                | "Error"
        ) {
            Fresh
        } else {
            Object
        };
    }
    if f.at(start + 1) == "(" && f.after(start + 1) == end && f.name(start) {
        return match s {
            "Boolean" => {
                let stop = f.until(start + 2, end - 1, &[","]);
                if start + 2 == stop || classify(f, start + 2, stop, depth + 1).fixed() {
                    Bool
                } else {
                    Test
                }
            }
            "String" | "Number" | "Symbol" | "BigInt" => NumberLike,
            _ => Unknown,
        };
    }
    let mut n = start;
    let mut result = Unknown;
    while n < end {
        let token = f.at(n);
        if n > start {
            match token {
                "=>" => return Fresh,
                "=" | "," => return classify(f, n + 1, end, depth + 1),
                "&&" | "||" | "??" | "?" => return Unknown,
                "==" | "===" | "!=" | "!==" | "<" | ">" | "<=" | ">=" | "instanceof" | "in" => {
                    result = Test
                }
                "+" | "-" | "*" | "/" | "%" | "**" | "|" | "&" | "^" | "<<" | ">>" | ">>>"
                | "++" | "--" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | ">>="
                | "<<=" | ">>>=" | "**="
                    if result != Test =>
                {
                    result = NumberLike
                }
                _ => {}
            }
        }
        n = f.after(n)
    }
    if result != Unknown {
        return result;
    }
    match s {
        "typeof" => Primitive,
        "void" => Nullish,
        "delete" => Test,
        "!" => {
            if classify(f, start + 1, end, depth + 1).fixed() {
                Bool
            } else {
                Test
            }
        }
        "-" | "+" | "~" => {
            if classify(f, start + 1, end, depth + 1).fixed() {
                Primitive
            } else {
                NumberLike
            }
        }
        "++" | "--" => NumberLike,
        _ => Unknown,
    }
}

impl Checks<'_, '_> {
    pub(super) fn logical_constant(&mut self, i: usize) {
        if i == 0 || self.level(ConstantBinary) == 0 {
            return;
        }
        let f = self.f;
        let op = f.at(i);
        let start = before(f, i);
        if start >= i || matches!(f.prev(start), "&&" | "||" | "??") {
            return;
        }
        let fact = classify(f, start, i, 0);
        if fact == Unknown || op != "??" && !fact.fixed() {
            return;
        }
        let end = after(f, i + 1);
        if end == i + 1 {
            return;
        }
        let property = if op == "??" {
            "nullishness"
        } else {
            "truthiness"
        };
        self.emit(
            ConstantBinary,
            f.span(start, end),
            format!(
                "Unexpected constant {property} on the left-hand side of a \"{op}\" expression"
            ),
            None,
        );
        if matches!((op, f.prev(i)), ("&&", "false") | ("||", "true"))
            && matches!(f.at(start.wrapping_sub(2)), "if" | "while")
        {
            self.warn(Condition, f.span(start, end))
        }
    }
    pub(super) fn constant_comparison(&mut self, i: usize) {
        let f = self.f;
        let op = f.at(i);
        if self.level(ConstantBinary) == 0 {
            return;
        }
        let start = before(f, i);
        let end = after(f, i + 1);
        if start == i || end == i + 1 {
            return;
        }
        let a = classify(f, start, i, 0);
        let b = classify(f, i + 1, end, 0);
        let strict = op.len() == 3;
        let msg = if matches!((a, b), (Nullish, _) | (_, Nullish)) && a != Unknown && b != Unknown
            || a == Bool && (b.fixed() || strict && b.non_boolean())
            || b == Bool && (a.fixed() || strict && a.non_boolean())
        {
            "Unexpected constant binary expression"
        } else if strict && (a == Fresh || b == Fresh) {
            "Unexpected comparison to newly constructed object"
        } else if a == Fresh && b == Fresh {
            "Unexpected comparison of two newly constructed objects"
        } else {
            return;
        };
        self.emit(ConstantBinary, f.span(start, end), msg, None)
    }

    pub(super) fn condition(&mut self, start: usize, end: usize, loop_test: bool) {
        let f = self.f;
        if !(loop_test && end == start + 1 && f.at(start) == "true")
            && classify(f, start, end, 0).fixed()
        {
            self.warn(Condition, f.span(start, end));
        }
    }
}

// End of a unary or member expression. The caller must handle binary operators.
fn unary_end(f: &File<'_>, mut i: usize) -> usize {
    while matches!(
        f.at(i),
        "!" | "+" | "-" | "~" | "typeof" | "await" | "void" | "delete" | "new" | "++" | "--"
    ) {
        i += 1
    }
    let mut end = f.after(i);
    while end < f.t.len() {
        match f.at(end) {
            "." | "?." if f.name(end + 1) => end += 2,
            "?." if matches!(f.at(end + 1), "(" | "[") => end += 1,
            "(" | "[" => end = f.after(end),
            _ => break,
        }
    }
    end
}

fn bool_context(f: &File<'_>, mut start: usize, mut end: usize, inner: bool) -> bool {
    for _ in 0..32 {
        if f.prev(start) == "!" || f.at(end) == "?" && boundary(f.prev(start)) {
            return true;
        }
        let open = f.t[start].parent as usize;
        if f.at(open) != "(" {
            return false;
        }
        let close = f.t[open].pair;
        if f.prev(open) == "for" && f.prev(start) == ";" && f.at(end) == ";" {
            return true;
        }
        if start == open + 1
            && matches!(f.at(end), "," | ")")
            && matches!(f.prev(open), "Boolean" | "?.")
            && (f.prev(open) == "Boolean" || f.at(open.wrapping_sub(2)) == "Boolean")
        {
            return true;
        }
        if start != open + 1 || end != close {
            if inner
                && matches!(f.prev(start), "(" | "&&" | "||")
                && matches!(f.at(end), ")" | "&&" | "||")
            {
                start = open + 1;
                end = close;
                continue;
            }
            return false;
        }
        if matches!(f.prev(open), "if" | "while") {
            return true;
        }
        if open > 0
            && (f.name(open - 1) && !matches!(f.prev(open), "return" | "throw" | "yield")
                || matches!(f.prev(open), ")" | "]"))
        {
            return false;
        }
        start = open;
        end = close + 1;
    }
    false
}

impl Checks<'_, '_> {
    pub(super) fn boolean_cast(&mut self, i: usize) {
        let f = self.f;
        let bang = f.at(i) == "!";
        let open = i + 1 + usize::from(f.at(i + 1) == "?.");
        let end = if bang {
            if f.at(i + 1) != "!" {
                return;
            }
            unary_end(f, i + 2)
        } else {
            if f.at(open) != "(" || f.prev(i) == "new" {
                return;
            }
            f.after(open)
        };
        if end <= i + 1 || !bool_context(f, i, end, self.opts.native.inner_bool) {
            return;
        }
        let span = f.span(i, end);
        if bang {
            let prefix = f.span(i, i + 2);
            let safe = !f.src[prefix.clone()].contains('/');
            self.emit(
                ExtraBool,
                span,
                "Redundant double negation",
                (safe && self.opts.suggest).then_some((prefix, "")),
            );
            return;
        }
        let count = self.out.len();
        self.emit(ExtraBool, span.clone(), "Redundant Boolean call", None);
        if !self.opts.fix || self.out.len() == count {
            return;
        }
        let close = end - 1;
        let mut start = open + 1;
        let negated = f.prev(i) == "!";
        let mut edit = span.clone();
        let text = if start == close {
            if negated {
                edit.start = f.t[i - 1].start;
                "true".into()
            } else {
                "false".into()
            }
        } else {
            if f.at(start) == "..." || f.until(start, close, &[","]) < close {
                return;
            }
            if f.at(start) == "!" && f.at(start + 1) == "!" && unary_end(f, start + 2) == close {
                start += 2
            }
            if start >= close {
                return;
            }
            let arg = f.span(start, close);
            if f.src[span.start..arg.start].contains('/') || f.src[arg.end..span.end].contains('/')
            {
                return;
            }
            let raw = &f.src[arg];
            if unary_end(f, start) < close
                && (negated
                    || f.at(end) == "?"
                    || matches!(f.prev(i), "&&" | "||")
                    || matches!(f.at(end), "&&" | "||"))
            {
                format!("({raw})")
            } else {
                raw.to_owned()
            }
        };
        self.out[count].fix = Some((edit, text))
    }
}
