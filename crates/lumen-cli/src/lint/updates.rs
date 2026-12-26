//! Expression bounds for update, relational and assignment checks.
use super::{
    rules::{Checks, Rule::*, RULES},
    scan::Kind,
};
impl Checks<'_, '_> {
    pub(super) fn update_operator(&mut self, i: usize) {
        let f = self.f;
        if self.opts.native.loop_update {
            let mut group = f.t[i].parent as usize;
            while f.at(group) == "(" {
                if f.prev(group) == "for" {
                    let first = f.until(group + 1, i, &[";"]);
                    let second = f.until(first + 1, i, &[";"]);
                    if second < i
                        && !(second + 1..i).any(|k| {
                            f.t[k].parent as usize == group
                                && matches!(
                                    f.at(k),
                                    "=" | "?" | ":" | "&&" | "||" | "+" | "-" | "*" | "/"
                                )
                        })
                    {
                        return;
                    }
                    break;
                }
                if group > 0 && f.name(group - 1) {
                    break;
                }
                group = f.t[group].parent as usize;
            }
        }
        let postfix = i > 0
            && !(f.prev(i) == ")"
                && matches!(f.prev(f.t[i - 1].pair), "for" | "while" | "if" | "with"))
            && !f.newline(i)
            && (f.name(i - 1)
                && !matches!(
                    f.prev(i),
                    "return" | "throw" | "void" | "typeof" | "case" | "yield" | "await"
                )
                || matches!(f.prev(i), "]" | ")"));
        let (start, end, operand) = if postfix {
            (f.chain_start(i - 1), i + 1, i - 1)
        } else if i + 1 < f.t.len() {
            (i, f.chain_end(i + 1), i + 1)
        } else {
            return;
        };
        let span = f.span(start, end);
        let idx = self.out.len();
        self.emit(
            Increment,
            span.clone(),
            format!("Unary operator '{}' used.", f.at(i)),
            None,
        );
        if self.opts.suggest
            && self.out.len() > idx
            && end - start == 2
            && f.name(operand)
            && !f.src[span.clone()].contains('/')
        {
            let op = if f.at(i) == "++" { "+=" } else { "-=" };
            let text = format!("{} {op} 1", f.at(operand));
            let parens = matches!(
                f.prev(start),
                "+" | "-"
                    | "*"
                    | "/"
                    | "!"
                    | "~"
                    | "&&"
                    | "||"
                    | "??"
                    | "<"
                    | ">"
                    | "typeof"
                    | "void"
            ) || !matches!(f.at(end), "" | ";" | "}" | "," | ")" | "]" | "?" | ":");
            self.out[idx].fix = Some((span, if parens { format!("({text})") } else { text }))
        }
    }
    pub(super) fn negated_relation(&mut self, i: usize) {
        let f = self.f;
        let mut j = i + 1;
        while f.at(j) == "!" {
            j += 1
        }
        let op = f.chain_end(j);
        let word = f.at(op);
        if !matches!(word, "in" | "instanceof")
            && !(self.opts.native.negated_order && matches!(word, "<" | ">" | "<=" | ">="))
        {
            return;
        }
        let idx = self.out.len();
        self.emit(
            UnsafeNegation,
            f.span(i, op),
            format!("Unexpected negation of the left operand of '{word}' operator."),
            None,
        );
        if self.opts.suggest && self.out.len() > idx && op + 1 < f.t.len() {
            let end = f.chain_end(op + 1);
            if matches!(
                f.at(end),
                "" | ";" | "," | ")" | "]" | "}" | "&&" | "||" | "?" | ":"
            ) {
                let range = f.t[i].end..f.t[end - 1].end;
                let text = format!("({})", f.src[range.clone()].trim_start());
                self.out[idx].fix = Some((range, text))
            }
        }
    }
    pub(super) fn empty_binding(&self, mut i: usize, object: bool) -> bool {
        let f = self.f;
        let direct = i;
        loop {
            if matches!(f.prev(i), "let" | "var" | "const") {
                return true;
            }
            let group = f.t[i].parent as usize;
            let following = f.at(f.after(i));
            if f.at(group) == "(" && f.prev(group) == "for" && matches!(following, "of" | "in") {
                return true;
            }
            if following == "="
                && !matches!(f.prev(i), "const" | "let" | "var")
                && !(object
                    && direct == i
                    && self.opts.native.empty_params
                    && f.at(group) == "("
                    && matches!(f.at(f.after(group)), "{" | "=>"))
            {
                return true;
            }
            if f.at(group) == "(" && matches!(f.prev(i), "(" | "," | "...") {
                if f.prev(group) == "catch" {
                    return true;
                }
                return (matches!(f.at(f.after(group)), "{" | "=>")
                    || matches!(f.prev(group), "function")
                    || f.at(group.wrapping_sub(2)) == "function")
                    && !(object
                        && direct == i
                        && self.opts.native.empty_params
                        && (f.at(i + 2) != "=" || f.at(i + 3) == "{" && f.at(i + 4) == "}"));
            }
            if !matches!(f.at(group), "{" | "[")
                || !matches!(f.prev(i), "{" | "[" | "," | ":" | "...")
            {
                return false;
            }
            i = group;
        }
    }
    pub(super) fn self_member(&mut self, i: usize) {
        let f = self.f;
        let start = if i >= 4 && f.at(i - 2) == "#" && f.at(i - 3) == "." {
            f.chain_start(i - 4)
        } else {
            f.chain_start(i - 1)
        };
        if (f.at(start) == "(" || f.at(i.wrapping_sub(2)) == "#") && f.at(i + 1) == f.at(start) {
            let mut j = i + 1;
            for k in start..i {
                if f.at(k) != f.at(j) {
                    return;
                }
                j += 1;
            }
            if matches!(f.at(j), ";" | "" | "," | "}" | ")")
                && !(start..i).any(|k| f.at(k) == "(" && k != start)
            {
                self.warn(SelfAssign, f.span(i + 1, j))
            }
            return;
        }
        if start + 1 >= i || !f.name(start) || f.at(start) != f.at(i + 1) {
            return;
        }
        let end = f.chain_end(i + 1);
        if !matches!(f.at(end), "" | ";" | "," | ")" | "]" | "}") && !f.newline(end) {
            return;
        }
        let (mut a, mut b) = (start + 1, i + 2);
        while a < i && b < end {
            if let (Some((l, x)), Some((r, y))) = (f.member(a), f.member(b)) {
                if l != r && super::node::property_display(l) != super::node::property_display(r) {
                    return;
                }
                a = x;
                b = y;
            } else if f.at(a) == "["
                && f.at(b) == "["
                && f.after(a) == a + 3
                && f.after(b) == b + 3
                && (f.at(a + 1) == f.at(b + 1)
                    || matches!(f.t[b + 1].kind, Kind::Regex | Kind::Number)
                        && f.t[a + 1].kind == Kind::String
                        && f.at(a + 1).trim_matches(['\'', '"']) == f.at(b + 1))
            {
                a += 3;
                b += 3
            } else {
                return;
            }
        }
        if a == i && b == end {
            self.warn(SelfAssign, f.span(i + 1, end))
        }
    }
    pub(super) fn typeof_test(&mut self, i: usize) {
        let f = self.f;
        let mut a = f.chain_start(i - 1);
        let mut b = i + 1;
        let mut left_end = i;
        while f.at(a) == "(" && f.after(a) == left_end {
            a += 1;
            left_end -= 1
        }
        while f.at(b) == "(" {
            b += 1
        }
        let lhs = f.prev(a) == "typeof" || f.at(a) == "typeof";
        if lhs == (f.at(b) == "typeof") {
            return;
        }
        let (k, end) = if lhs {
            let mut j = b;
            while matches!(f.at(j), "!" | "+" | "-" | "~" | "void") {
                j += 1
            }
            let mut end = f.chain_end(j);
            if f.at(j).starts_with('`') && f.at(j).ends_with('$') {
                while f.at(end) == "{" {
                    end = f.after(end) + 1;
                    if !f.prev(end).ends_with('$') {
                        break;
                    }
                }
            }
            (b, end)
        } else {
            (
                if matches!(f.prev(a), "!" | "void" | "~") {
                    a - 1
                } else {
                    a
                },
                left_end,
            )
        };
        if k >= end || k >= f.t.len() {
            return;
        }
        let s = f.at(k);
        let range = f.span(k, end);
        if end == k + 1
            && (f.t[k].kind == Kind::String
                || f.t[k].kind == Kind::Text && s.starts_with('`') && s.ends_with('`'))
            && s.len() >= 2
        {
            if !matches!(
                &s[1..s.len() - 1],
                "undefined"
                    | "boolean"
                    | "number"
                    | "bigint"
                    | "string"
                    | "symbol"
                    | "function"
                    | "object"
            ) {
                self.warn(Typeof, range)
            }
        } else if matches!(f.t[k].kind, Kind::Number | Kind::Regex)
            || matches!(s, "true" | "false" | "null")
        {
            self.warn(Typeof, range)
        } else if self.opts.native.typeof_string || s == "undefined" {
            let message = if self.opts.native.typeof_string {
                "`typeof` comparisons should be to string literals."
            } else {
                RULES[Typeof as usize].3
            };
            let fix = (s == "undefined" && end == k + 1 && self.opts.suggest)
                .then(|| (range.clone(), "\"undefined\""));
            self.emit(Typeof, range, message, fix)
        }
    }
}

impl Checks<'_, '_> {
    pub(super) fn getter(&mut self, start: usize, block: usize) {
        let f = self.f;
        if !Self::returns(f, block, self.opts.native.implicit_return) {
            self.warn(GetterReturn, f.span(start, f.after(block)))
        }
    }

    pub(super) fn descriptor_getter(&mut self, i: usize, ix: &super::scope::Index<'_>) {
        let f = self.f;
        let mut object = f.t[i].parent as usize;
        let mut after = i + 1;
        let mut key = i;
        if f.at(object) == "[" && f.prev(i) == "[" && f.at(i + 1) == "]" {
            key = object;
            object = f.t[key].parent as usize;
            after += 1;
        }
        if f.at(object) != "{" || !matches!(f.prev(key), "," | "{") {
            return;
        }
        let mut nested = false;
        loop {
            let outer = f.t[object].parent as usize;
            if f.at(outer) == "(" && f.after(object) == f.t[outer].pair && outer + 1 == object {
                object = outer;
                continue;
            }
            if !nested && f.at(outer) == "{" && f.prev(object) == ":" {
                nested = true;
                object = outer;
                continue;
            }
            if f.at(outer) != "(" || f.prev(object) != "," {
                return;
            }
            let method = outer.saturating_sub(1 + usize::from(f.prev(outer) == ")"));
            if method < 2 || !matches!(f.prev(method), "." | "?.") {
                return;
            }
            let global = method - 2;
            let valid = matches!(
                (f.at(global), f.at(method), nested),
                ("Object" | "Reflect", "defineProperty", false)
                    | ("Object", "defineProperties" | "create", true)
            );
            if !valid || f.property(global) || !ix.global(global, f.at(global)) {
                return;
            }
            let mut j = outer + 1;
            let mut commas = 0;
            while j < object {
                if f.at(j) == "," {
                    commas += 1
                }
                j = f.after(j)
            }
            if commas != if nested { 1 } else { 2 } {
                return;
            }
            break;
        }
        let start = match f.at(after) {
            "(" => after,
            ":" => after + 1,
            _ => return,
        };
        let mut j = start + usize::from(f.at(start) == "async");
        if f.at(j) == "function" {
            j += 1;
            if f.name(j) {
                j += 1
            }
        }
        if f.at(j) != "(" && !f.name(j) {
            return;
        }
        let mut block = f.after(j);
        if f.at(block) == "=>" {
            block += 1
        }
        if f.at(block) == "{" {
            self.getter(start, block)
        }
    }

    // Arrays match by position. Object assignments match by static key and
    // use only the last value that cannot be overwritten by a later spread.
    pub(super) fn assignment_pattern(&mut self, left: usize, right: usize) {
        let f = self.f;
        let object = f.at(left) == "{";
        let entries = |open: usize| {
            let mut entries = Vec::new();
            let mut k = open + 1;
            let close = f.t[open].pair;
            while k < close {
                let end = f.until(k, close, &[","]);
                let key = if k == end || f.at(k) == "..." {
                    None
                } else if f.at(k) == "[" {
                    if f.after(k) == k + 3
                        && matches!(f.t[k + 1].kind, Kind::String | Kind::Number | Kind::Text)
                    {
                        Some(k + 1)
                    } else {
                        None
                    }
                } else {
                    Some(k)
                };
                let value = if object && k < end && f.at(f.after(k)) == ":" {
                    f.after(k) + 1
                } else {
                    k
                };
                entries.push((
                    key.map(|j| f.at(j).trim_matches(['\'', '"', '`'])),
                    value,
                    end,
                ));
                k = end + 1;
            }
            entries
        };
        let rhs = entries(right);
        let mut lookup = std::collections::HashMap::new();
        if object {
            for &(key, k, end) in &rhs {
                if let Some(key) = key {
                    lookup.insert(key, (k, end));
                } else {
                    lookup.clear()
                }
            }
        }
        for (index, (key, a, a_end)) in entries(left).into_iter().enumerate() {
            let (mut b, b_end) = if object {
                let Some(&v) = key.and_then(|key| lookup.get(key)) else {
                    continue;
                };
                v
            } else {
                let Some(&(_, j, end)) = rhs.get(index) else {
                    break;
                };
                if f.at(j) == "..." {
                    break;
                }
                (j, end)
            };
            if f.at(b) == "..." {
                b += 1
            }
            if a >= a_end || b >= b_end || f.at(a) != f.at(b) {
                continue;
            }
            if matches!(f.at(a), "[" | "{") && f.after(a) == a_end && f.after(b) == b_end {
                self.assignment_pattern(a, b)
            } else if !self.opts.native.skip_self_props
                && a + 4 == a_end
                && b + 4 == b_end
                && f.at(a + 1) == "."
                && f.at(a + 2) == "#"
                && (0..4).all(|n| f.at(a + n) == f.at(b + n))
            {
                self.warn(SelfAssign, f.span(b, b_end))
            } else if f.name(a) && a + 1 == a_end && b + 1 == b_end {
                self.one(SelfAssign, b)
            }
        }
    }
}
